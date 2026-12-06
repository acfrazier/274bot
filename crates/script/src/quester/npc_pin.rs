//! The Quester's sticky NPC target: which NPC the last `interact` or `use_on`
//! click chose, and how long that choice stays valid.
//!
//! A Prod moves its sheep one tile (`diseased_sheep.rs2:88`) and three sheep
//! of a kind stand together (`m40_52.jm2:7334-7345`), so the nearest match
//! changes from one operation to the next. The pin keeps the repeated clicks
//! of one loop on one NPC. The snapshot gives an NPC no instance token (no
//! spawn tick: `api::snapshot::NpcView` has its slot index, type, tiles and
//! level), and the engine reuses a freed slot index for a later NPC
//! (`EntityList.ts:21-30, 78-87`). So an NPC counts as the pinned one only
//! while it keeps the pinned slot index, type and level and its `network`
//! tile (the packet-time position; the rendered `tile` can lag it) is within
//! [`FOLLOW_RADIUS`] tiles of where it was last seen.
//! The ambiguity that remains is between the last two usable sightings: a new
//! NPC of the same type that took the freed slot index within
//! [`FOLLOW_RADIUS`] of the last sighting counts as the pinned one. The
//! Quester follows the pin on every tick it runs, but a frame without an NPC
//! list keeps the last sighting and a paused runner does not update it, so
//! those two sightings can be more than one tick apart. The pin is a soft
//! preference: the chooser still checks the operation, area and reachability.
//!
//! The pin belongs to one exact scope ([`NpcScope`]): the Quester starts a
//! new scope, and clears the pin, at every change of its active sequence or
//! prelude, at a relog and at the start of a queued Path. A pin is admitted
//! only in the scope it was set in. It is also cleared when its NPC is gone or
//! no longer the same instance.

use api::snapshot::NpcView;
use std::num::NonZeroU16;

/// Most tiles (either axis) an NPC may move between two sightings and still
/// count as the same instance. An NPC walks one tile and runs two in a tick,
/// so a followed NPC never leaves this radius between two ticks.
pub(crate) const FOLLOW_RADIUS: i32 = 4;

const AXIS_BITS: u32 = 14;
const AXIS_MASK: u32 = (1 << AXIS_BITS) - 1;
const LEVEL_SHIFT: u32 = 2 * AXIS_BITS;

/// What one sighting of an NPC records: enough to tell the same instance on
/// the next tick and to reject a different NPC that reused its slot index.
/// 8 bytes, with a niche.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NpcSighting {
    index: u16,
    /// The type id plus one: nonzero, so `Option<NpcSighting>` stays 8 bytes.
    npc_type: NonZeroU16,
    /// Level (2 bits), z (14 bits) and x (14 bits) of the last sighting.
    tile: u32,
}

impl NpcSighting {
    /// The sighting of `npc`, or `None` when its index, type or tile does not
    /// fit the compact record (the engine holds at most 16383 NPCs,
    /// `Environment.ts:7`; the world is 16384 tiles wide, on 4 levels).
    pub(crate) fn of(npc: &NpcView) -> Option<Self> {
        Some(Self {
            index: u16::try_from(npc.index).ok()?,
            npc_type: NonZeroU16::new(u16::try_from(npc.r#type?.checked_add(1)?).ok()?)?,
            tile: pack(npc.network)?,
        })
    }

    /// The slot index of the sighted NPC.
    pub(crate) fn index(&self) -> usize {
        usize::from(self.index)
    }

    /// Whether `npc` is the sighted instance: the same slot index, type and
    /// level, standing within [`FOLLOW_RADIUS`] of the last sighting.
    pub(crate) fn admits(&self, npc: &NpcView) -> bool {
        let Some(now) = Self::of(npc) else {
            return false;
        };
        now.index == self.index
            && now.npc_type == self.npc_type
            && (now.tile >> LEVEL_SHIFT) == (self.tile >> LEVEL_SHIFT)
            && axis_gap(now.tile, self.tile, 0) <= FOLLOW_RADIUS
            && axis_gap(now.tile, self.tile, AXIS_BITS) <= FOLLOW_RADIUS
    }

    /// Moves the sighting to where `npc` stands now. Call it for an `npc`
    /// that [`Self::admits`] returned true for.
    pub(crate) fn follow(&mut self, npc: &NpcView) {
        if let Some(tile) = pack(npc.network) {
            self.tile = tile;
        }
    }
}

fn pack(tile: api::WorldTile) -> Option<u32> {
    let level = u32::try_from(tile.level).ok().filter(|level| *level < 4)?;
    Some(axis_field(tile.x)? | axis_field(tile.z)? << AXIS_BITS | level << LEVEL_SHIFT)
}

/// One packed axis: a non-negative coordinate that fits the axis mask.
fn axis_field(value: i32) -> Option<u32> {
    u32::try_from(value).ok().filter(|v| *v <= AXIS_MASK)
}

fn axis_gap(a: u32, b: u32, shift: u32) -> i32 {
    let (a, b) = ((a >> shift) & AXIS_MASK, (b >> shift) & AXIS_MASK);
    // Both are below 2^14, so the difference fits an i32.
    a.abs_diff(b) as i32
}

/// One scope of the Quester's NPC pin: a generation number that the Quester
/// increments at every change of its active sequence or prelude, at a relog
/// and at the start of a queued Path. The default (0) is the scope of a frame
/// outside any Quester tick.
///
/// A u32 cannot wrap within one Quester run: that needs 2^32 scope changes,
/// and a change happens at most a few times a tick (more than 20 years of
/// 600 ms ticks). The Quester also clears the pin at every change, so a pin
/// of an older generation is gone before a new step can read it, and a new
/// Path's Quester (whose count starts again) clears the pin when it starts.
/// Equality is the second guard, not the only one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NpcScope(u32);

impl NpcScope {
    /// The scope after this one.
    pub(crate) fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }
}

/// The Quester's pinned NPC and the scope it was set in. 12 bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NpcPin {
    /// The scope the sighting was set in.
    scope: NpcScope,
    sighting: Option<NpcSighting>,
}

impl NpcPin {
    /// The pinned NPC, if it was pinned in `scope`. A pin of another scope is
    /// never admitted.
    pub(crate) fn sighting(&self, scope: NpcScope) -> Option<NpcSighting> {
        self.sighting.filter(|_| self.scope == scope)
    }

    /// A click in `scope` chose the NPC of `sighting` (or chose none this pin
    /// can describe, which clears it).
    pub(crate) fn set(&mut self, scope: NpcScope, sighting: Option<NpcSighting>) {
        *self = Self { scope, sighting };
    }

    /// Clears the pin: the Quester's scope changed.
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// A Quester tick in `scope` saw `npcs`. The pin follows its NPC to where
    /// it stands, and is cleared when the NPC is gone or no longer the same
    /// instance, or when the pin belongs to another scope. `npcs` is `None`
    /// while the frame shows no NPC list, which proves nothing either way.
    pub(crate) fn follow(&mut self, scope: NpcScope, npcs: Option<&[NpcView]>) {
        if self.scope != scope {
            self.clear();
            return;
        }
        let (Some(held), Some(npcs)) = (self.sighting.as_mut(), npcs) else {
            return;
        };
        match npcs
            .iter()
            .find(|npc| npc.index == held.index())
            .filter(|npc| held.admits(npc))
        {
            Some(npc) => held.follow(npc),
            None => self.clear(),
        }
    }
}
