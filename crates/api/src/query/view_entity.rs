use super::chebyshev_to;
use crate::snapshot::{GroundItemView, ItemView, LocView, NpcView, PlayerView, WorldTile};

pub(crate) trait EntityQueryView {
    fn view_name(&self) -> Option<&str>;
    fn view_actions(&self) -> &[Option<String>];
    fn view_id(&self) -> Option<i32>;
    fn view_index(&self) -> Option<usize>;
}

pub(crate) trait WorldQueryView: EntityQueryView {
    fn view_tile(&self) -> WorldTile;
    fn view_distance(&self, origin: Option<WorldTile>) -> Option<i32>;
}
impl EntityQueryView for NpcView {
    fn view_name(&self) -> Option<&str> {
        self.name.as_deref()
    }
    fn view_actions(&self) -> &[Option<String>] {
        &self.actions
    }
    fn view_id(&self) -> Option<i32> {
        self.r#type.map(|t| t as i32)
    }
    fn view_index(&self) -> Option<usize> {
        Some(self.index)
    }
}

impl WorldQueryView for NpcView {
    fn view_tile(&self) -> WorldTile {
        self.network
    }
    fn view_distance(&self, origin: Option<WorldTile>) -> Option<i32> {
        origin.map(|origin| chebyshev_to(self.network, origin))
    }
}
impl EntityQueryView for PlayerView {
    fn view_name(&self) -> Option<&str> {
        self.actor.name.as_deref()
    }
    fn view_actions(&self) -> &[Option<String>] {
        &self.actor.actions
    }
    fn view_id(&self) -> Option<i32> {
        None
    }
    fn view_index(&self) -> Option<usize> {
        Some(self.index)
    }
}

impl WorldQueryView for PlayerView {
    fn view_tile(&self) -> WorldTile {
        self.network
    }
    fn view_distance(&self, origin: Option<WorldTile>) -> Option<i32> {
        origin.map(|origin| chebyshev_to(self.network, origin))
    }
}
impl EntityQueryView for LocView {
    fn view_name(&self) -> Option<&str> {
        self.name.as_deref()
    }
    fn view_actions(&self) -> &[Option<String>] {
        &self.actions
    }
    fn view_id(&self) -> Option<i32> {
        Some(self.id)
    }
    fn view_index(&self) -> Option<usize> {
        None
    }
}

impl WorldQueryView for LocView {
    fn view_tile(&self) -> WorldTile {
        self.tile
    }
    fn view_distance(&self, origin: Option<WorldTile>) -> Option<i32> {
        origin.map(|o| self.tile.chebyshev_xz(o))
    }
}
impl EntityQueryView for GroundItemView {
    fn view_name(&self) -> Option<&str> {
        self.def.name.as_deref()
    }
    fn view_actions(&self) -> &[Option<String>] {
        &self.actions
    }
    fn view_id(&self) -> Option<i32> {
        Some(self.def.id)
    }
    fn view_index(&self) -> Option<usize> {
        None
    }
}

impl WorldQueryView for GroundItemView {
    fn view_tile(&self) -> WorldTile {
        self.tile
    }
    fn view_distance(&self, _origin: Option<WorldTile>) -> Option<i32> {
        Some(self.distance)
    }
}
impl EntityQueryView for ItemView {
    fn view_name(&self) -> Option<&str> {
        self.def.name.as_deref()
    }
    fn view_actions(&self) -> &[Option<String>] {
        &self.actions
    }
    fn view_id(&self) -> Option<i32> {
        Some(self.def.id)
    }
    fn view_index(&self) -> Option<usize> {
        None
    }
}
