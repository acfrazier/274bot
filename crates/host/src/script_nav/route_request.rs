use super::*;
use api::bank_memory::Origin;
use nav_planner::contract::AvoidRect;

pub(crate) struct ScriptRouteRequest {
    pub(crate) generation: u64,
    pub(crate) request_id: u64,
    pub(crate) world: Arc<NavWorld>,
    pub(crate) from: WorldTile,
    pub(crate) to: WorldTile,
    pub(crate) candidate_goals: Option<script::native::WalkGoals>,
    pub(crate) radius: i32,
    pub(crate) loc_id: Option<i32>,
    pub(crate) arrival: ArrivalKind,
    pub(crate) opts: FindOptions,
    pub(crate) state: Option<Arc<WorldState>>,
    pub(crate) admission: crate::admission::Admission,
    pub(crate) prereq_catalog: Option<Arc<api::prereq_steps::PrereqCatalog>>,
    /// The arm's bank memory ([`ScriptWalkArm::bank`]), its origin beside
    /// its rows so the byte packs into this request's own padding.
    pub(crate) bank_origin: Origin,
    pub(crate) bank: Vec<(i32, i32)>,
    /// Explicit live-loc footprint input; stands are built after admission.
    pub(crate) live_geometry: Option<LocGeometryCapture>,
    /// Frozen request exclusions: every search keeps out of rects and carries
    /// the original wire entries across a resume for arm-time re-resolution.
    pub(crate) exclusions: Option<Arc<ScriptRouteExclusions>>,
    /// A compat tile walk prefers its requested walkable tile, then falls back
    /// to the ordinary in-radius endpoints if that route is unavailable.
    pub(crate) compat_tile_intent: bool,
    pub(crate) bypass_quest: Option<api::selected::QuestBypass>,
    pub(crate) completion: RouteCompletion,
}

impl ScriptRouteRequest {
    pub(super) fn avoid(&self) -> &[AvoidRect] {
        self.exclusions
            .as_deref()
            .map_or(&[][..], |exclusions| exclusions.avoid.as_slice())
    }
}
