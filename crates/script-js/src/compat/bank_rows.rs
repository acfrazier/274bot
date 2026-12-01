use crate::scene::observed::{EntityRow, ItemRow, SceneRow};
use api::snapshot::WorldTile;
use script::bank::ops::{op_index, BankRow, LocRow, OpLabels};

/// The host posts a native action hole as an empty label in its slot, so
/// the 1-based positions match the native row.
impl BankRow for ItemRow {
    fn id(&self) -> i32 {
        self.id
    }

    fn count(&self) -> i32 {
        self.count
    }

    fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    fn slot(&self) -> Option<i32> {
        self.slot
    }

    fn component_id(&self) -> Option<i32> {
        self.component_id
    }

    fn op_len(&self) -> i32 {
        i32::try_from(self.ops.len()).unwrap_or(i32::MAX)
    }

    fn op_label(&self, one_based: i32) -> Option<&str> {
        self.ops
            .get(op_index(one_based)?)
            .map(|label| &**label)
            .filter(|label| !label.is_empty())
    }
}

impl OpLabels for SceneRow {
    fn op_len(&self) -> i32 {
        i32::try_from(self.actions.len()).unwrap_or(i32::MAX)
    }

    fn op_label(&self, one_based: i32) -> Option<&str> {
        self.actions.get(op_index(one_based)?).map(|label| &**label)
    }
}

impl LocRow for SceneRow {
    fn id(&self) -> i32 {
        self.id
    }

    fn tile(&self) -> WorldTile {
        WorldTile {
            x: self.x,
            z: self.z,
            level: self.level,
        }
    }

    fn distance(&self) -> i32 {
        self.distance
    }

    fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }
}

impl OpLabels for EntityRow {
    fn op_len(&self) -> i32 {
        i32::try_from(self.actions.len()).unwrap_or(i32::MAX)
    }

    fn op_label(&self, one_based: i32) -> Option<&str> {
        self.actions.get(op_index(one_based)?).map(|label| &**label)
    }
}
