use super::ext_entity::WorldQueryExt;
use super::view_actor::LocalQueryView;
use super::Query;
use crate::snapshot::LocLayer;

/// Loc filters (the m8aq `LocalQuery`).
pub trait LocalQueryExt<'a, T>: WorldQueryExt<'a, T> {
    fn with_layer(&mut self, layers: &[LocLayer]) -> &mut Self;
    fn with_shape(&mut self, shapes: &[i32]) -> &mut Self;
    fn with_angle(&mut self, angles: &[i32]) -> &mut Self;
    fn with_footprint(&mut self, width: i32, length: i32) -> &mut Self;
    fn blocking_walk(&mut self) -> &mut Self;
    fn not_blocking_walk(&mut self) -> &mut Self;
    fn blocking_range(&mut self) -> &mut Self;
    fn not_blocking_range(&mut self) -> &mut Self;
    fn active(&mut self) -> &mut Self;
    fn inactive(&mut self) -> &mut Self;
    fn animated(&mut self) -> &mut Self;
    fn static_(&mut self) -> &mut Self;
    fn with_animation(&mut self, animations: &[i32]) -> &mut Self;
}

impl<'a, T: LocalQueryView> LocalQueryExt<'a, T> for Query<'a, T> {
    fn with_layer(&mut self, layers: &[LocLayer]) -> &mut Self {
        let layers: Vec<LocLayer> = layers.to_vec();
        self.where_(move |v: &T| layers.contains(&v.view_layer()))
    }

    fn with_shape(&mut self, shapes: &[i32]) -> &mut Self {
        let shapes: Vec<i32> = shapes.to_vec();
        self.where_(move |v: &T| shapes.contains(&v.view_shape()))
    }

    fn with_angle(&mut self, angles: &[i32]) -> &mut Self {
        let angles: Vec<i32> = angles.to_vec();
        self.where_(move |v: &T| angles.contains(&v.view_angle()))
    }

    fn with_footprint(&mut self, width: i32, length: i32) -> &mut Self {
        self.where_(move |v: &T| {
            v.view_footprint_width() == width && v.view_footprint_length() == length
        })
    }

    fn blocking_walk(&mut self) -> &mut Self {
        self.where_(|v: &T| v.view_block_walk())
    }

    fn not_blocking_walk(&mut self) -> &mut Self {
        self.where_(|v: &T| !v.view_block_walk())
    }

    fn blocking_range(&mut self) -> &mut Self {
        self.where_(|v: &T| v.view_block_range())
    }

    fn not_blocking_range(&mut self) -> &mut Self {
        self.where_(|v: &T| !v.view_block_range())
    }

    fn active(&mut self) -> &mut Self {
        self.where_(|v: &T| v.view_active())
    }

    fn inactive(&mut self) -> &mut Self {
        self.where_(|v: &T| !v.view_active())
    }

    fn animated(&mut self) -> &mut Self {
        self.where_(|v: &T| v.view_animation() != -1)
    }

    fn static_(&mut self) -> &mut Self {
        self.where_(|v: &T| v.view_animation() == -1)
    }

    fn with_animation(&mut self, animations: &[i32]) -> &mut Self {
        let animations: Vec<i32> = animations.to_vec();
        self.where_(move |v: &T| animations.contains(&v.view_animation()))
    }
}
