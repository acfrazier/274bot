use nav_planner::router::FindOptions;
use nav_planner::tile::Tile;
use nav_planner::world::NavWorld;

use super::action::{WalkActionError, WalkActionKind};
use super::catalogue::WalkCatalogue;
use super::context::WalkMapContext;
use super::layers::WalkMapLayers;
use super::selection::WalkSelection;

/// The user-visible map model. Host model state is retained privately.
pub struct WalkMap(host_play::walk_map::MapModel);

impl Default for WalkMap {
    fn default() -> Self {
        Self::new()
    }
}

impl WalkMap {
    pub fn new() -> Self {
        Self(host_play::walk_map::MapModel::default())
    }

    pub fn center(&self) -> [f64; 2] {
        self.0.center
    }
    pub fn set_center(&mut self, center: [f64; 2]) {
        self.0.center = center;
    }
    pub fn scale(&self) -> f64 {
        self.0.scale
    }
    pub fn set_scale(&mut self, scale: f64) {
        self.0.scale = scale;
    }
    pub fn plane(&self) -> u8 {
        self.0.plane
    }
    pub fn layers(&self) -> WalkMapLayers {
        WalkMapLayers::from_host(self.0.layers)
    }
    pub fn set_layers(&mut self, layers: WalkMapLayers) {
        self.0.layers = layers.to_host();
    }

    pub fn bind(&mut self, context: WalkMapContext) -> bool {
        self.0.bind(context.to_host())
    }

    pub fn context(&self) -> Option<WalkMapContext> {
        self.0.context().map(WalkMapContext::from_host)
    }

    pub fn pending(&self) -> Option<WalkSelection> {
        self.0.pending().copied().map(WalkSelection::from_host)
    }

    pub fn clear_selection(&mut self) {
        self.0.clear_selection();
    }
    pub fn close(&mut self) {
        self.0.close();
    }
    pub fn set_plane(&mut self, plane: u8) -> bool {
        self.0.set_plane(plane)
    }
    pub fn recenter(&mut self, observed: Option<Tile>) {
        self.0.recenter(observed);
    }

    pub fn select_tile(&mut self, world: &NavWorld, requested: Tile) -> Option<Tile> {
        self.0.select_tile(world, requested)
    }

    pub fn parse_coordinates(input: &str) -> Result<Tile, WalkActionError> {
        host_play::walk_map::MapModel::parse_coordinates(input).map_err(WalkActionError::from_host)
    }

    pub fn select_poi(
        &mut self,
        catalogue: &WalkCatalogue,
        index: usize,
    ) -> Result<(), WalkActionError> {
        self.0
            .select_poi(&catalogue.0, index)
            .map_err(WalkActionError::from_host)
    }

    pub fn availability(
        &self,
        kind: WalkActionKind,
        current: WalkMapContext,
        origin: Option<Tile>,
    ) -> Result<Tile, WalkActionError> {
        self.0
            .availability(kind.to_host(), &current.to_host(), origin)
            .map_err(WalkActionError::from_host)
    }

    pub(crate) fn confirm(
        &mut self,
        kind: WalkActionKind,
        current: WalkMapContext,
        origin: Option<Tile>,
        options: FindOptions,
    ) -> Result<host_play::walk_map::MapCommand, WalkActionError> {
        self.0
            .confirm(kind.to_host(), &current.to_host(), origin, options)
            .map_err(WalkActionError::from_host)
    }

    pub(crate) fn confirm_walk_plan(
        &mut self,
        current: WalkMapContext,
        options: FindOptions,
    ) -> Result<host_play::walk_map::MapWalkPlan, WalkActionError> {
        self.0
            .confirm_walk_plan(&current.to_host(), options)
            .map_err(WalkActionError::from_host)
    }
}
