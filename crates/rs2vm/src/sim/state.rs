//! Concrete player state (varps, skills, inventories, position, queues) for `rs2vm::sim`.

use std::collections::{BTreeMap, VecDeque};

use crate::program::{Packs, Program};
use crate::{Coord, ScriptId, VarpId};

/// One concrete inventory container (`inv`, `worn`, `bank`, etc.).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SimInv {
    /// Fixed slot vector; `None` means empty slot, `Some((obj_id, count))`.
    pub slots: Vec<Option<(i32, i32)>>,
    /// Whether every item stacks in this inventory (`inv.dat` code 3).
    pub stackall: bool,
}

impl SimInv {
    /// Allocate an empty inventory with `size` slots.
    pub fn new(size: usize, stackall: bool) -> Self {
        Self {
            slots: vec![None; size],
            stackall,
        }
    }

    /// Count empty slots.
    pub fn free_space(&self) -> i32 {
        self.slots.iter().filter(|s| s.is_none()).count() as i32
    }

    /// Count occupied slots.
    pub fn used_slots(&self) -> usize {
        self.slots.iter().filter(|s| s.is_some()).count()
    }

    /// Total count of `obj_id`.
    pub fn total(&self, obj_id: i32) -> i32 {
        self.slots
            .iter()
            .flatten()
            .filter(|(id, _)| *id == obj_id)
            .map(|(_, c)| *c)
            .fold(0i32, i32::saturating_add)
    }

    /// Total count of all objects belonging to server category `cat`.
    pub fn total_cat(&self, packs: &Packs, cat: i32) -> i32 {
        let mut sum = 0i32;
        for (id, count) in self.slots.iter().flatten() {
            if packs.obj_meta.get(id).and_then(|m| m.category) == Some(cat) {
                sum = sum.saturating_add(*count);
            }
        }
        sum
    }

    /// Object ids currently in this inventory that belong to category `cat`.
    pub fn items_in_cat(&self, packs: &Packs, cat: i32) -> Vec<i32> {
        let mut out = Vec::new();
        for (id, _) in self.slots.iter().flatten() {
            if packs.obj_meta.get(id).and_then(|m| m.category) == Some(cat) && !out.contains(id) {
                out.push(*id);
            }
        }
        out
    }

    /// First slot holding `obj_id`.
    pub fn find_slot(&self, obj_id: i32) -> Option<usize> {
        self.slots
            .iter()
            .position(|s| matches!(s, Some((id, _)) if *id == obj_id))
    }

    /// Add `count` of `obj_id`, returning how many were actually inserted.
    pub fn add(&mut self, obj_id: i32, count: i32, stackable: bool) -> i32 {
        if obj_id < 0 || count <= 0 {
            return 0;
        }
        if self.stackall || stackable {
            return self.add_stack(obj_id, count);
        }
        let mut added = 0;
        for slot in &mut self.slots {
            if added >= count {
                break;
            }
            if slot.is_none() {
                *slot = Some((obj_id, 1));
                added += 1;
            }
        }
        added
    }

    fn add_stack(&mut self, obj_id: i32, count: i32) -> i32 {
        if let Some(Some((_, cur))) = self
            .slots
            .iter_mut()
            .find(|s| matches!(s, Some((id, _)) if *id == obj_id))
        {
            *cur = cur.saturating_add(count);
            return count;
        }
        if let Some(slot) = self.slots.iter_mut().find(|s| s.is_none()) {
            *slot = Some((obj_id, count));
            return count;
        }
        0
    }

    /// Remove up to `count` of `obj_id`, returning how many were removed.
    pub fn del(&mut self, obj_id: i32, count: i32) -> i32 {
        if obj_id < 0 || count <= 0 {
            return 0;
        }
        let mut remaining = count;
        for slot in &mut self.slots {
            if remaining <= 0 {
                break;
            }
            let Some((id, cur)) = slot else { continue };
            if *id != obj_id {
                continue;
            }
            if *cur <= remaining {
                remaining -= *cur;
                *slot = None;
            } else {
                *cur -= remaining;
                remaining = 0;
            }
        }
        count - remaining
    }

    /// Compute how many items of `(obj_id, count)` would overflow `limit` slots.
    pub fn item_space_overflow(&self, obj_id: i32, count: i32, size: i32, stackable: bool) -> i32 {
        let cap = (size.max(0) as usize).min(self.slots.len());
        if self.stackall || stackable {
            let has_slot = self.slots[..cap]
                .iter()
                .any(|s| matches!(s, Some((id, _)) if *id == obj_id));
            let has_free = self.slots[..cap].iter().any(Option::is_none);
            return if has_slot || has_free { 0 } else { count };
        }
        let free = self.slots[..cap].iter().filter(|s| s.is_none()).count() as i32;
        (count - free).max(0)
    }
}

/// Full concrete player state carried across quest steps.
#[derive(Clone, Debug)]
pub struct SimState {
    /// Player integer variables.
    pub varps: BTreeMap<VarpId, i32>,
    /// Player string variables.
    pub string_varps: BTreeMap<VarpId, String>,
    /// NPC variables (transient per-step).
    pub varns: BTreeMap<u16, i32>,
    /// Shared variables.
    pub varss: BTreeMap<u16, i32>,
    /// Base skill levels (`0..21`).
    pub stats_base: [i32; 21],
    /// Current (boosted/drained) skill levels (`0..21`).
    pub stats_cur: [i32; 21],
    /// Inventories keyed by server inv id (`inv`, `worn`, `bank`, etc.).
    pub invs: BTreeMap<i32, SimInv>,
    /// Cached server id of `"inv"`.
    pub inv_id: i32,
    /// Cached server id of `"worn"`.
    pub worn_id: i32,
    /// Player tile.
    pub player_pos: Coord,
    /// Whether the simulated world is members.
    pub members: bool,
    /// Monotonic game clock tick counter.
    pub clock: i32,
    /// Queued scripts scheduled by `queue`/`strongqueue`/`weakqueue` `(script_id, ints, strings)`.
    pub queued: VecDeque<(ScriptId, Vec<i32>, Vec<String>)>,
    /// Active timers `(timer_script_id -> remaining)`.
    pub timers: BTreeMap<i32, i32>,
    /// Peak occupied slots seen in `"inv"` across the run.
    pub peak_inv_slots: usize,
}

impl SimState {
    /// Initialize a clean player state using inventory sizes from `program`.
    pub fn from_program(program: &Program, spawn: Coord, members: bool) -> Self {
        let mut invs = BTreeMap::new();
        let mut inv_id = 93;
        let mut worn_id = 94;
        for (&id, name) in &program.packs.invs {
            let meta = program.packs.inv_meta.get(&id).copied().unwrap_or_default();
            let size = if meta.size > 0 {
                usize::from(meta.size)
            } else {
                28
            };
            invs.insert(id, SimInv::new(size, meta.stackall));
            if name.eq_ignore_ascii_case("inv") {
                inv_id = id;
            } else if name.eq_ignore_ascii_case("worn") {
                worn_id = id;
            }
        }
        let mut stats_base = [1; 21];
        stats_base[3] = 10;
        let stats_cur = stats_base;
        Self {
            varps: BTreeMap::new(),
            string_varps: BTreeMap::new(),
            varns: BTreeMap::new(),
            varss: BTreeMap::new(),
            stats_base,
            stats_cur,
            invs,
            inv_id,
            worn_id,
            player_pos: spawn,
            members,
            clock: 100,
            queued: VecDeque::new(),
            timers: BTreeMap::new(),
            peak_inv_slots: 0,
        }
    }

    /// Read a varp (defaults 0).
    pub fn varp(&self, id: VarpId) -> i32 {
        self.varps.get(&id).copied().unwrap_or(0)
    }

    /// Write a varp, returning its previous value.
    pub fn set_varp(&mut self, id: VarpId, val: i32) -> i32 {
        self.varps.insert(id, val).unwrap_or(0)
    }

    /// Read a varbit from its backing varp.
    pub fn varbit(&self, program: &Program, varbit_id: u16) -> i32 {
        let Some(vb) = program.packs.varbits.get(&varbit_id) else {
            return 0;
        };
        let raw = self.varp(vb.base) as u32;
        let mask = bit_mask(vb.lo, vb.hi);
        ((raw >> vb.lo) & mask) as i32
    }

    /// Write a varbit into its backing varp, returning `(base_varp, old_val, new_val)`.
    pub fn set_varbit(
        &mut self,
        program: &Program,
        varbit_id: u16,
        val: i32,
    ) -> Option<(VarpId, i32, i32)> {
        let vb = program.packs.varbits.get(&varbit_id)?;
        let old = self.varp(vb.base);
        let mask = bit_mask(vb.lo, vb.hi);
        let cleared = (old as u32) & !(mask << vb.lo);
        let updated = (cleared | (((val as u32) & mask) << vb.lo)) as i32;
        self.varps.insert(vb.base, updated);
        Some((vb.base, old, updated))
    }

    /// Set a skill's base and current level.
    pub fn set_stat(&mut self, skill_id: usize, level: i32) {
        if skill_id < 21 {
            self.stats_base[skill_id] = level;
            self.stats_cur[skill_id] = level;
        }
    }

    /// Mutable access to an inventory container (creates a 28-slot default if absent).
    pub fn inv_mut(&mut self, inv_id: i32) -> &mut SimInv {
        self.invs
            .entry(inv_id)
            .or_insert_with(|| SimInv::new(28, false))
    }

    /// Immutable access to an inventory container.
    pub fn inv(&self, inv_id: i32) -> Option<&SimInv> {
        self.invs.get(&inv_id)
    }

    /// Refresh `peak_inv_slots` from the player backpack.
    pub fn track_peak_inv(&mut self) {
        if let Some(inv) = self.invs.get(&self.inv_id) {
            self.peak_inv_slots = self.peak_inv_slots.max(inv.used_slots());
        }
    }
}

pub(crate) fn bit_mask(lo: u8, hi: u8) -> u32 {
    let width = u32::from(hi.saturating_sub(lo)) + 1;
    if width >= 32 {
        u32::MAX
    } else {
        (1u32 << width) - 1
    }
}
