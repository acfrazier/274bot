use super::*;
use crate::walk_permissions::DangerDecision;

/// One route request as the arm queues it. [`RouteAsk::new`] holds the plain
/// reach-walk defaults; callers override the fields their walk sets.
pub(crate) struct RouteAsk {
    pub(crate) x: i32,
    pub(crate) z: i32,
    pub(crate) level: i32,
    pub(crate) opts: FindOptions,
    pub(crate) radius: i32,
    pub(crate) retarget: bool,
    pub(crate) request_id: u64,
    pub(crate) exclusions: ScriptRouteExclusions,
    pub(crate) authority: Option<script::native::HostAuthority>,
    pub(crate) loc_id: Option<i32>,
    pub(crate) arrival: ArrivalKind,
    pub(crate) danger: DangerDecision,
    pub(crate) request_admission: Option<crate::admission::Admission>,
    pub(crate) compat_tile_intent: bool,
    pub(crate) candidate_goals: Option<script::native::WalkGoals>,
    pub(crate) bypass_quest: Option<api::selected::QuestBypass>,
}

impl RouteAsk {
    pub(crate) fn new(
        x: i32,
        z: i32,
        level: i32,
        opts: FindOptions,
        request_id: u64,
        danger: DangerDecision,
    ) -> Self {
        Self {
            x,
            z,
            level,
            opts,
            radius: 0,
            retarget: false,
            request_id,
            exclusions: ScriptRouteExclusions::default(),
            authority: None,
            loc_id: None,
            arrival: ArrivalKind::Reach,
            danger,
            request_admission: None,
            compat_tile_intent: false,
            candidate_goals: None,
            bypass_quest: None,
        }
    }
}

/// What admission checks against the bot's in-flight route: the request's
/// wire identity.
pub(super) struct RouteGate<'a> {
    pub(crate) to: WorldTile,
    pub(crate) radius: i32,
    pub(crate) key: (WorldTile, i32, bool, bool, bool, ZoneExempt),
    pub(crate) exclusions: &'a Option<Arc<ScriptRouteExclusions>>,
    pub(crate) retarget: bool,
    pub(crate) request_id: u64,
    pub(crate) native: Option<&'a script::native::HostAuthority>,
    pub(crate) loc_id: Option<i32>,
    pub(crate) arrival: ArrivalKind,
    pub(crate) compat_tile_intent: bool,
}
