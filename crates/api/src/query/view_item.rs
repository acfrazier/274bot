use super::view_entity::EntityQueryView;
use crate::snapshot::{GroundItemView, ItemView, StatView, VarpView};

pub(crate) trait StackQueryView {
    fn view_count(&self) -> i32;
    fn view_stackable(&self) -> bool;
    fn view_noted(&self) -> bool;
    fn view_members(&self) -> bool;
    fn view_base_value(&self) -> i32;
}

pub(crate) trait ItemQueryView: EntityQueryView + StackQueryView {
    fn view_slot(&self) -> i32;
}

pub(crate) trait StatQueryView {
    fn view_index(&self) -> i32;
    fn view_name(&self) -> &str;
    fn view_effective(&self) -> i32;
    fn view_base(&self) -> i32;
    fn view_xp(&self) -> i32;
    fn view_used(&self) -> bool;
}

pub(crate) trait VarpQueryView {
    fn view_index(&self) -> i32;
    fn view_value(&self) -> i32;
}
impl StackQueryView for GroundItemView {
    fn view_count(&self) -> i32 {
        self.count
    }
    fn view_stackable(&self) -> bool {
        self.def.stackable
    }
    fn view_noted(&self) -> bool {
        self.def.noted
    }
    fn view_members(&self) -> bool {
        self.def.members
    }
    fn view_base_value(&self) -> i32 {
        self.def.base_value
    }
}
impl StackQueryView for ItemView {
    fn view_count(&self) -> i32 {
        self.count
    }
    fn view_stackable(&self) -> bool {
        self.def.stackable
    }
    fn view_noted(&self) -> bool {
        self.def.noted
    }
    fn view_members(&self) -> bool {
        self.def.members
    }
    fn view_base_value(&self) -> i32 {
        self.def.base_value
    }
}

impl ItemQueryView for ItemView {
    fn view_slot(&self) -> i32 {
        self.slot
    }
}

impl StatQueryView for StatView {
    fn view_index(&self) -> i32 {
        self.index
    }
    fn view_name(&self) -> &str {
        &self.name
    }
    fn view_effective(&self) -> i32 {
        self.effective
    }
    fn view_base(&self) -> i32 {
        self.base
    }
    fn view_xp(&self) -> i32 {
        self.xp
    }
    fn view_used(&self) -> bool {
        self.used
    }
}

impl VarpQueryView for VarpView {
    fn view_index(&self) -> i32 {
        self.index
    }
    fn view_value(&self) -> i32 {
        self.value
    }
}
