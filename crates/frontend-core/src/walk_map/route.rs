use api::snapshot::WorldTile;
use nav_planner::router::Route;

/// Owner precedence for the route shown by a map or game-frame projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalkRouteSource {
    Manual,
    Script,
    Live,
}

impl WalkRouteSource {
    pub(super) fn from_host(source: host_play::walk_map::RouteSource) -> Self {
        match source {
            host_play::walk_map::RouteSource::Manual => Self::Manual,
            host_play::walk_map::RouteSource::Script => Self::Script,
            host_play::walk_map::RouteSource::Live => Self::Live,
        }
    }

    pub(super) fn to_host(self) -> host_play::walk_map::RouteSource {
        match self {
            Self::Manual => host_play::walk_map::RouteSource::Manual,
            Self::Script => host_play::walk_map::RouteSource::Script,
            Self::Live => host_play::walk_map::RouteSource::Live,
        }
    }
}

/// Route identity for paint-cache invalidation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkRouteStamp {
    source: WalkRouteSource,
    generation: u64,
    destination_x: i32,
    destination_z: i32,
    destination_level: i32,
}

impl WalkRouteStamp {
    fn from_host(stamp: host_play::walk_map::RouteStamp) -> Self {
        let destination = stamp.destination;
        Self {
            source: WalkRouteSource::from_host(stamp.source),
            generation: stamp.generation,
            destination_x: destination.x,
            destination_z: destination.z,
            destination_level: destination.level,
        }
    }
    pub fn source(self) -> WalkRouteSource {
        self.source
    }
    pub fn generation(self) -> u64 {
        self.generation
    }
    pub fn destination(self) -> WorldTile {
        WorldTile {
            x: self.destination_x,
            z: self.destination_z,
            level: self.destination_level,
        }
    }
}

/// Borrowed path storage; compact script routes stay compact.
#[derive(Clone, Copy)]
pub enum WalkRoutePath<'a> {
    Legacy(&'a Route),
    Compact(nav_planner::contract::RouteView<'a>),
}

impl WalkRoutePath<'_> {
    pub fn destination(self) -> WorldTile {
        match self {
            Self::Legacy(route) => route.dest,
            Self::Compact(view) => view.destination(),
        }
    }
}

/// Route projection borrowed only for the duration of a frame callback.
#[derive(Clone, Copy)]
pub struct RouteProjectionView<'a> {
    stamp: WalkRouteStamp,
    route: WalkRoutePath<'a>,
    aim: Option<(i32, i32, i32)>,
}

impl<'a> RouteProjectionView<'a> {
    pub(crate) fn from_host(projection: host_play::walk_map::RouteProjection<'a>) -> Self {
        Self {
            stamp: WalkRouteStamp::from_host(projection.stamp),
            route: match projection.route {
                host_play::walk_map::RouteProjectionPath::Legacy(route) => {
                    WalkRoutePath::Legacy(route)
                }
                host_play::walk_map::RouteProjectionPath::Compact(view) => {
                    WalkRoutePath::Compact(view)
                }
            },
            aim: projection.aim.map(|tile| (tile.x, tile.z, tile.level)),
        }
    }
    pub(crate) fn to_host(self) -> host_play::walk_map::RouteProjection<'a> {
        host_play::walk_map::RouteProjection {
            stamp: host_play::walk_map::RouteStamp {
                source: self.stamp.source.to_host(),
                generation: self.stamp.generation,
                destination: self.stamp.destination(),
            },
            route: match self.route {
                WalkRoutePath::Legacy(route) => {
                    host_play::walk_map::RouteProjectionPath::Legacy(route)
                }
                WalkRoutePath::Compact(view) => {
                    host_play::walk_map::RouteProjectionPath::Compact(view)
                }
            },
            aim: self.aim(),
        }
    }
    fn new(
        route: WalkRoutePath<'a>,
        source: WalkRouteSource,
        generation: u64,
        aim: Option<WorldTile>,
    ) -> Self {
        let destination = route.destination();
        Self {
            stamp: WalkRouteStamp {
                source,
                generation,
                destination_x: destination.x,
                destination_z: destination.z,
                destination_level: destination.level,
            },
            route,
            aim: aim.map(|tile| (tile.x, tile.z, tile.level)),
        }
    }
    pub fn stamp(self) -> WalkRouteStamp {
        self.stamp
    }
    pub fn route(self) -> WalkRoutePath<'a> {
        self.route
    }
    pub fn aim(self) -> Option<WorldTile> {
        self.aim.map(|(x, z, level)| WorldTile { x, z, level })
    }
    /// Borrow a compact route under the supplied owner stamp.
    #[cfg(any(test, feature = "test-support"))]
    pub fn compact(
        view: nav_planner::contract::RouteView<'a>,
        source: WalkRouteSource,
        generation: u64,
        aim: Option<WorldTile>,
    ) -> RouteProjectionView<'a> {
        Self::new(WalkRoutePath::Compact(view), source, generation, aim)
    }
    /// Borrow a legacy route under the supplied owner stamp.
    pub fn legacy(
        route: &'a Route,
        source: WalkRouteSource,
        generation: u64,
        aim: Option<WorldTile>,
    ) -> Self {
        Self::new(WalkRoutePath::Legacy(route), source, generation, aim)
    }
}

/// Whether Debug Teleport is authorized for a local loopback launch.
pub fn walk_teleport_authorized(class: crate::launch::ProfileClass, host: &str) -> bool {
    crate::launch::debug_teleport_authorized(class, host)
}
