use super::ext_entity::{EntityQueryExt, WorldQueryExt};
use super::view_entity::WorldQueryView;
use super::view_item::{ItemQueryView, StackQueryView};
use super::Query;

/// Ground-item filters (the m8aq `GroundItemQuery`).
pub trait GroundItemQueryExt<'a, T>: WorldQueryExt<'a, T> {
    fn with_count(&mut self, count: i32) -> &mut Self;
    fn count_at_least(&mut self, count: i32) -> &mut Self;
    fn count_at_most(&mut self, count: i32) -> &mut Self;
    fn stackable(&mut self) -> &mut Self;
    fn unstackable(&mut self) -> &mut Self;
    fn noted(&mut self) -> &mut Self;
    fn unnoted(&mut self) -> &mut Self;
    fn members(&mut self) -> &mut Self;
    fn free_to_play(&mut self) -> &mut Self;
    fn value_at_least(&mut self, value: i32) -> &mut Self;
    fn value_at_most(&mut self, value: i32) -> &mut Self;
}

impl<'a, T: WorldQueryView + StackQueryView> GroundItemQueryExt<'a, T> for Query<'a, T> {
    fn with_count(&mut self, count: i32) -> &mut Self {
        self.where_(move |v: &T| v.view_count() == count)
    }

    fn count_at_least(&mut self, count: i32) -> &mut Self {
        self.where_(move |v: &T| v.view_count() >= count)
    }

    fn count_at_most(&mut self, count: i32) -> &mut Self {
        self.where_(move |v: &T| v.view_count() <= count)
    }

    fn stackable(&mut self) -> &mut Self {
        self.where_(|v: &T| v.view_stackable())
    }

    fn unstackable(&mut self) -> &mut Self {
        self.where_(|v: &T| !v.view_stackable())
    }

    fn noted(&mut self) -> &mut Self {
        self.where_(|v: &T| v.view_noted())
    }

    fn unnoted(&mut self) -> &mut Self {
        self.where_(|v: &T| !v.view_noted())
    }

    fn members(&mut self) -> &mut Self {
        self.where_(|v: &T| v.view_members())
    }

    fn free_to_play(&mut self) -> &mut Self {
        self.where_(|v: &T| !v.view_members())
    }

    fn value_at_least(&mut self, value: i32) -> &mut Self {
        self.where_(move |v: &T| v.view_base_value() >= value)
    }

    fn value_at_most(&mut self, value: i32) -> &mut Self {
        self.where_(move |v: &T| v.view_base_value() <= value)
    }
}

/// Item filters plus the count-summing `total` terminal (the m8aq
/// `ItemQuery`).
pub trait ItemQueryExt<'a, T>: EntityQueryExt<'a, T> {
    fn with_slot(&mut self, slots: &[i32]) -> &mut Self;
    fn with_count(&mut self, count: i32) -> &mut Self;
    fn count_at_least(&mut self, count: i32) -> &mut Self;
    fn count_at_most(&mut self, count: i32) -> &mut Self;
    fn stackable(&mut self) -> &mut Self;
    fn unstackable(&mut self) -> &mut Self;
    fn noted(&mut self) -> &mut Self;
    fn unnoted(&mut self) -> &mut Self;
    fn members(&mut self) -> &mut Self;
    fn free_to_play(&mut self) -> &mut Self;
    fn value_at_least(&mut self, value: i32) -> &mut Self;
    fn value_at_most(&mut self, value: i32) -> &mut Self;
    fn total(&self) -> i32;
}

impl<'a, T: ItemQueryView> ItemQueryExt<'a, T> for Query<'a, T> {
    fn with_slot(&mut self, slots: &[i32]) -> &mut Self {
        let slots: Vec<i32> = slots.to_vec();
        self.where_(move |v: &T| slots.contains(&v.view_slot()))
    }

    fn with_count(&mut self, count: i32) -> &mut Self {
        self.where_(move |v: &T| v.view_count() == count)
    }

    fn count_at_least(&mut self, count: i32) -> &mut Self {
        self.where_(move |v: &T| v.view_count() >= count)
    }

    fn count_at_most(&mut self, count: i32) -> &mut Self {
        self.where_(move |v: &T| v.view_count() <= count)
    }

    fn stackable(&mut self) -> &mut Self {
        self.where_(|v: &T| v.view_stackable())
    }

    fn unstackable(&mut self) -> &mut Self {
        self.where_(|v: &T| !v.view_stackable())
    }

    fn noted(&mut self) -> &mut Self {
        self.where_(|v: &T| v.view_noted())
    }

    fn unnoted(&mut self) -> &mut Self {
        self.where_(|v: &T| !v.view_noted())
    }

    fn members(&mut self) -> &mut Self {
        self.where_(|v: &T| v.view_members())
    }

    fn free_to_play(&mut self) -> &mut Self {
        self.where_(|v: &T| !v.view_members())
    }

    fn value_at_least(&mut self, value: i32) -> &mut Self {
        self.where_(move |v: &T| v.view_base_value() >= value)
    }

    fn value_at_most(&mut self, value: i32) -> &mut Self {
        self.where_(move |v: &T| v.view_base_value() <= value)
    }

    fn total(&self) -> i32 {
        self.results().into_iter().map(|v| v.view_count()).sum()
    }
}
