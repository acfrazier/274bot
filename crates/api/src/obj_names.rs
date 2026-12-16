//! Item/loc definition views the snapshot reads, plus the thin obj-id →
//! name table compiled scripts resolve inventory ids against. The full
//! `ObjType`/`LocType` decode carries model/sprite/op data a script never
//! reads; these keep only the definition surface, indexed by id, built
//! once per `Play` and shared by every slot.

use serde::Serialize;

/// Owned view of one obj definition, mapped to the surface the snapshot
/// and queries read.
///
/// `noted` is a best-effort 2004 approximation: the 2004 cache has no
/// explicit `noted` flag (OSRS does), so an obj is treated as a bank
/// note/certificate of another iff `certlink != -1`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ItemDefView {
    pub id: i32,
    pub name: Option<String>,
    pub stackable: bool,
    pub members: bool,
    pub base_value: i32,
    pub noted: bool,
    pub certificate_link: i32,
    pub certificate_template: i32,
}

/// Owned view of one loc definition, mapped to the surface the snapshot
/// and queries read.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LocDefView {
    pub name: Option<String>,
    pub ops: Vec<String>,
    pub width: i32,
    pub length: i32,
    pub block_walk: bool,
    pub block_range: bool,
    pub active: bool,
    pub force_approach: i32,
}

/// Obj-id → item definition view, `items[id]` for `0 <= id < items.len()`;
/// ids outside that range (negative or not-yet-loaded) read as `None`.
#[derive(Default)]
pub struct ObjNames {
    items: Vec<Option<ItemDefView>>,
}

impl ObjNames {
    /// Construct from a pre-indexed table of item definition views.
    pub fn from_views(items: Vec<Option<ItemDefView>>) -> Self {
        Self { items }
    }

    /// The item definition view for obj `id`, `None` when the id is
    /// unknown or out of range.
    pub fn item(&self, id: i32) -> Option<&ItemDefView> {
        if id < 0 {
            return None;
        }
        self.items.get(id as usize).and_then(|i| i.as_ref())
    }

    /// The name for obj `id`, `None` when the id is unknown or the type's
    /// name is empty (the compat shim the script crate resolves
    /// `has_item` against).
    pub fn name(&self, id: i32) -> Option<&str> {
        self.item(id).and_then(|i| i.name.as_deref())
    }

    /// The obj id whose name is exactly `name`, `None` when no loaded obj
    /// matches (the inverse of [`ObjNames::name`], for `has_item("Bones")`
    /// style lookups). Scans the id table on each call; callers resolve
    /// once and keep the id.
    pub fn by_name(&self, name: &str) -> Option<i32> {
        self.items
            .iter()
            .position(|i| entry_is_name(i, name))
            .map(|id| id as i32)
    }
}

/// Whether `entry`'s name is exactly `name`.
fn entry_is_name(entry: &Option<ItemDefView>, name: &str) -> bool {
    entry.as_ref().and_then(|v| v.name.as_deref()) == Some(name)
}

/// Loc-id → loc definition view, `locs[id]` for `0 <= id < locs.len()`;
/// ids outside that range (negative or not-yet-loaded) read as `None`.
#[derive(Default)]
pub struct LocDefs {
    locs: Vec<Option<LocDefView>>,
    op_slot_offsets: Vec<usize>,
    op_slot_lengths: Vec<usize>,
    op_slots: Vec<usize>,
}

impl LocDefs {
    /// Construct from pre-indexed loc definition views and option slot maps.
    pub fn from_parts(
        locs: Vec<Option<LocDefView>>,
        op_slot_offsets: Vec<usize>,
        op_slot_lengths: Vec<usize>,
        op_slots: Vec<usize>,
    ) -> Self {
        Self {
            locs,
            op_slot_offsets,
            op_slot_lengths,
            op_slots,
        }
    }

    /// The loc definition view for loc `id`, `None` when the id is
    /// unknown or out of range.
    pub fn loc(&self, id: i32) -> Option<&LocDefView> {
        if id < 0 {
            return None;
        }
        self.locs.get(id as usize).and_then(|l| l.as_ref())
    }

    /// The operation at 1-based cache option `option`, preserving empty slots.
    pub fn op_at(&self, id: i32, option: i32) -> Option<&str> {
        let id = usize::try_from(id).ok()?;
        let option = usize::try_from(option.checked_sub(1)?).ok()?;
        let loc = self.locs.get(id)?.as_ref()?;
        if option >= *self.op_slot_lengths.get(id)? {
            return None;
        }
        let start = *self.op_slot_offsets.get(id)?;
        let op_index = *self.op_slots.get(start.checked_add(option)?)?;
        loc.ops.get(op_index).map(String::as_str)
    }
}
