/// Map layer toggles exposed to a frontend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkMapLayers {
    terrain: bool,
    banks: bool,
    transports: bool,
    teleports: bool,
    labels: bool,
    other_pois: bool,
    doors: bool,
    dots: bool,
    collision: bool,
    reach: bool,
}

impl WalkMapLayers {
    pub(super) fn from_host(layers: host_play::walk_map::Layers) -> Self {
        Self {
            terrain: layers.terrain,
            banks: layers.banks,
            transports: layers.transports,
            teleports: layers.teleports,
            labels: layers.labels,
            other_pois: layers.other_pois,
            doors: layers.doors,
            dots: layers.dots,
            collision: layers.collision,
            reach: layers.reach,
        }
    }

    pub(super) fn to_host(self) -> host_play::walk_map::Layers {
        host_play::walk_map::Layers {
            terrain: self.terrain,
            banks: self.banks,
            transports: self.transports,
            teleports: self.teleports,
            labels: self.labels,
            other_pois: self.other_pois,
            doors: self.doors,
            dots: self.dots,
            collision: self.collision,
            reach: self.reach,
        }
    }

    pub fn terrain(self) -> bool {
        self.terrain
    }
    pub fn banks(self) -> bool {
        self.banks
    }
    pub fn transports(self) -> bool {
        self.transports
    }
    pub fn teleports(self) -> bool {
        self.teleports
    }
    pub fn labels(self) -> bool {
        self.labels
    }
    pub fn other_pois(self) -> bool {
        self.other_pois
    }
    pub fn doors(self) -> bool {
        self.doors
    }
    pub fn dots(self) -> bool {
        self.dots
    }
    pub fn collision(self) -> bool {
        self.collision
    }
    pub fn reach(self) -> bool {
        self.reach
    }

    pub fn with_terrain(mut self, enabled: bool) -> Self {
        self.terrain = enabled;
        self
    }
    pub fn with_banks(mut self, enabled: bool) -> Self {
        self.banks = enabled;
        self
    }
    pub fn with_transports(mut self, enabled: bool) -> Self {
        self.transports = enabled;
        self
    }
    pub fn with_teleports(mut self, enabled: bool) -> Self {
        self.teleports = enabled;
        self
    }
    pub fn with_labels(mut self, enabled: bool) -> Self {
        self.labels = enabled;
        self
    }
    pub fn with_other_pois(mut self, enabled: bool) -> Self {
        self.other_pois = enabled;
        self
    }
    pub fn with_doors(mut self, enabled: bool) -> Self {
        self.doors = enabled;
        self
    }
    pub fn with_dots(mut self, enabled: bool) -> Self {
        self.dots = enabled;
        self
    }
    pub fn with_collision(mut self, enabled: bool) -> Self {
        self.collision = enabled;
        self
    }
    pub fn with_reach(mut self, enabled: bool) -> Self {
        self.reach = enabled;
        self
    }
}
