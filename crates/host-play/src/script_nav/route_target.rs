use super::*;
use api::snapshot::GameSnapshot;

/// Captured loc footprint input. The same scalar geometry/window are scanned
/// by selection without copying this scene-clipped collision-flag array.
#[derive(Debug)]
pub(crate) struct LocGeometryCapture {
    geometry: crate::walk_permissions::LocAccessGeometry,
    window: crate::walk_permissions::LocAccessWindow,
    pub(super) flags: Vec<i32>,
}

/// Capture only the footprint's operable window, clipped to the live scene.
/// `None` distinguishes an unmodeled/off-scene loc from a modeled loc with no
/// legal stands.
pub(super) fn capture_loc_geometry(
    snapshot: &GameSnapshot,
    to: WorldTile,
    radius: i32,
    loc_id: i32,
) -> Option<LocGeometryCapture> {
    let (geometry, window, scene) =
        crate::walk_permissions::route_loc_access_geometry(snapshot, to, loc_id, radius)?;
    let mut flags = Vec::new();
    flags.try_reserve_exact(window.len()).ok()?;
    for index in 0..window.len() {
        let flags_at = window
            .collision_index(index, scene.height)
            .and_then(|index| scene.collision_flags.get(index).copied())
            .unwrap_or(client::dash3d::CollisionFlag::SQ_BLOCKED);
        flags.push(flags_at);
    }
    Some(LocGeometryCapture {
        geometry,
        window,
        flags,
    })
}

impl LocGeometryCapture {
    fn candidate_at(&self, index: usize) -> Option<WorldTile> {
        let tile = self.window.tile_at(index)?;
        let flags = *self.flags.get(index)?;
        self.geometry.candidate_at(tile, flags)
    }
}
/// Bounded target construction for one admitted route job. It retains only
/// the candidate array; target ordering is an in-place cooperative heapsort.
pub(super) struct RouteTargetCursor {
    mode: RouteTargetMode,
    index: usize,
    radius: Option<crate::walk_permissions::RouteRadiusGeometry>,
    pub(super) targets: Vec<WorldTile>,
    sort: Option<RouteTargetSort>,
}

#[derive(Clone, Copy)]
enum RouteTargetMode {
    Exact,
    Geometry,
    Radius,
    Candidates,
}

impl RouteTargetCursor {
    fn shape(
        request: &ScriptRouteRequest,
    ) -> Result<
        (
            RouteTargetMode,
            usize,
            Option<crate::walk_permissions::RouteRadiusGeometry>,
        ),
        RouteJobError,
    > {
        if let Some(goals) = &request.candidate_goals {
            return Ok((RouteTargetMode::Candidates, goals.as_slice().len(), None));
        }
        if request.radius <= 0 {
            return Ok((RouteTargetMode::Exact, 1, None));
        }
        if let Some(geometry) = request.live_geometry.as_ref() {
            return Ok((RouteTargetMode::Geometry, geometry.flags.len(), None));
        }
        let radius = crate::walk_permissions::RouteRadiusGeometry::new(request.to, request.radius)
            .ok_or(RouteJobError::Budget)?;
        let capacity = radius
            .len()
            .checked_add(usize::from(
                request.compat_tile_intent
                    && request.loc_id.is_none()
                    && request.arrival != ArrivalKind::Area,
            ))
            .ok_or(RouteJobError::Budget)?;
        Ok((RouteTargetMode::Radius, capacity, Some(radius)))
    }

    pub(super) fn capacity(request: &ScriptRouteRequest) -> Result<usize, RouteJobError> {
        Self::shape(request).map(|(_, capacity, _)| capacity)
    }

    pub(super) fn new(request: &ScriptRouteRequest) -> Result<Self, RouteJobError> {
        let (mode, capacity, radius) = Self::shape(request)?;
        let mut targets = Vec::new();
        targets
            .try_reserve_exact(capacity)
            .map_err(|_| RouteJobError::Allocation)?;
        Ok(Self {
            mode,
            index: 0,
            radius,
            targets,
            sort: None,
        })
    }

    /// Advance one candidate or ordering unit. `true` means all candidates
    /// are ready for the optional arrival filter.
    pub(super) fn advance(&mut self, request: &ScriptRouteRequest) -> bool {
        if let Some(sort) = self.sort.as_mut() {
            if sort.advance(&mut self.targets, request.from, request.to) {
                self.sort = None;
                return true;
            }
            return false;
        }
        match self.mode {
            RouteTargetMode::Candidates => self.advance_candidates(request),
            RouteTargetMode::Exact => {
                if self.index == 0 {
                    self.targets.push(request.to);
                    self.index = 1;
                }
                true
            }
            RouteTargetMode::Geometry => self.advance_geometry(request),
            RouteTargetMode::Radius => self.advance_radius(request),
        }
    }

    fn advance_candidates(&mut self, request: &ScriptRouteRequest) -> bool {
        let goals = request
            .candidate_goals
            .as_ref()
            .expect("candidate mode")
            .as_slice();
        if let Some(&tile) = goals.get(self.index) {
            if request.world.collision.standable(tile) {
                self.targets.push(tile);
            }
        }
        self.index += 1;
        self.index >= goals.len()
    }

    fn advance_geometry(&mut self, request: &ScriptRouteRequest) -> bool {
        let Some(geometry) = request.live_geometry.as_ref() else {
            return true;
        };
        if let Some(tile) = geometry.candidate_at(self.index) {
            self.targets.push(tile);
        }
        self.index += 1;
        self.index >= geometry.flags.len()
    }

    fn advance_radius(&mut self, request: &ScriptRouteRequest) -> bool {
        let Some(radius) = self.radius else {
            return true;
        };
        if self.index >= radius.len() {
            return true;
        }
        if let Some(tile) = radius.candidate_at(self.index) {
            if request.world.collision.standable(tile) {
                self.targets.push(tile);
            }
        }
        self.index += 1;
        false
    }

    pub(super) fn start_sort(&mut self) {
        if matches!(self.mode, RouteTargetMode::Radius) {
            self.sort = Some(RouteTargetSort::new(self.targets.len()));
        }
    }
}

/// Cooperative in-place max-heapsort. The route target key includes x/z, so
/// distinct grid candidates have a total order even though heapsort is not
/// stable.
struct RouteTargetSort {
    build_parent: usize,
    end: usize,
    sift: Option<(usize, usize)>,
    extracting: bool,
}

impl RouteTargetSort {
    fn new(len: usize) -> Self {
        Self {
            build_parent: len / 2,
            end: len,
            sift: None,
            extracting: false,
        }
    }

    fn advance(&mut self, targets: &mut [WorldTile], from: WorldTile, to: WorldTile) -> bool {
        let key = |tile: WorldTile| {
            (
                tile.x.abs_diff(from.x).max(tile.z.abs_diff(from.z)),
                tile.x.abs_diff(to.x).max(tile.z.abs_diff(to.z)),
                tile.x,
                tile.z,
            )
        };
        if targets.len() < 2 {
            return true;
        }
        if let Some((root, limit)) = self.sift {
            let left = root.saturating_mul(2).saturating_add(1);
            if left >= limit {
                self.sift = None;
                return false;
            }
            let right = left + 1;
            let largest = if right < limit && key(targets[right]) > key(targets[left]) {
                right
            } else {
                left
            };
            if key(targets[root]) < key(targets[largest]) {
                targets.swap(root, largest);
                self.sift = Some((largest, limit));
            } else {
                self.sift = None;
            }
            return false;
        }
        if !self.extracting {
            if self.build_parent != 0 {
                self.build_parent -= 1;
                self.sift = Some((self.build_parent, self.end));
                return false;
            }
            self.extracting = true;
        }
        if self.end <= 1 {
            return true;
        }
        self.end -= 1;
        targets.swap(0, self.end);
        self.sift = Some((0, self.end));
        false
    }
}

/// The compat target is a stable first goal, even when its normal radius key
/// would sort later. Both the search and the shift are cooperative.
pub(super) struct RouteTargetPriority {
    target: WorldTile,
    scan: usize,
    found: Option<usize>,
    shift: Option<usize>,
    phase: RouteTargetPriorityPhase,
}

#[derive(Clone, Copy)]
enum RouteTargetPriorityPhase {
    Scan,
    ShiftExisting,
    ShiftInserted,
    Done,
}

impl RouteTargetPriority {
    pub(super) fn new(request: &ScriptRouteRequest) -> Option<Self> {
        (request.compat_tile_intent
            && request.loc_id.is_none()
            && request.arrival != ArrivalKind::Area
            && request.radius > 0
            && request.world.collision.walkable(request.to)
            && request.world.collision.standable(request.to))
        .then_some(Self {
            target: request.to,
            scan: 0,
            found: None,
            shift: None,
            phase: RouteTargetPriorityPhase::Scan,
        })
    }

    pub(super) fn advance(&mut self, targets: &mut Vec<WorldTile>) -> bool {
        match self.phase {
            RouteTargetPriorityPhase::Scan => {
                if let Some(&tile) = targets.get(self.scan) {
                    if tile == self.target {
                        self.found = Some(self.scan);
                        self.shift = Some(self.scan);
                        self.phase = RouteTargetPriorityPhase::ShiftExisting;
                    } else {
                        self.scan += 1;
                    }
                } else {
                    targets.push(self.target);
                    self.shift = Some(targets.len() - 1);
                    self.phase = RouteTargetPriorityPhase::ShiftInserted;
                }
                false
            }
            RouteTargetPriorityPhase::ShiftExisting => {
                let shift = self.shift.unwrap_or_default();
                if shift == 0 {
                    targets[0] = self.target;
                    self.phase = RouteTargetPriorityPhase::Done;
                    true
                } else {
                    targets[shift] = targets[shift - 1];
                    self.shift = Some(shift - 1);
                    false
                }
            }
            RouteTargetPriorityPhase::ShiftInserted => {
                let shift = self.shift.unwrap_or_default();
                if shift == 0 {
                    targets[0] = self.target;
                    self.phase = RouteTargetPriorityPhase::Done;
                    true
                } else {
                    targets[shift] = targets[shift - 1];
                    self.shift = Some(shift - 1);
                    false
                }
            }
            RouteTargetPriorityPhase::Done => true,
        }
    }
}

pub(super) fn advisory_refusal(
    authority: &script::native::HostAuthority,
    evidence: api::quest_progress::EvidenceStamp,
    detail: &str,
) -> script::native::AssessReceipt {
    script::native::AssessReceipt {
        request_id: authority.request_id().get(),
        evidence,
        assessment: None,
        refusal: Some(script::native::WalkRefusal::NoRouteWithinBounds {
            tried: 0,
            last: None,
        }),
        detail: Some(Arc::from(format!(
            "{detail}; food exposure: walking hunt-range fallback"
        ))),
        route_ticks: 0,
        food_route: None,
    }
}
