//! Talk target resolution and approach goals.

use super::*;

pub(in crate::quester::families) struct TalkTarget<'a> {
    pub(super) npc: &'a api::snapshot::NpcView,
    pub(super) index: i32,
    pub(super) action: &'a str,
    pub(super) tile: api::WorldTile,
    pub(super) distance: i32,
}

/// Number of non-home tiles in an NPC's configured wander square.
pub(crate) fn npc_approach_replan_budget(cx: &ActionContext<'_>, npc_id: i32) -> u16 {
    let Ok(data) = api::game_data::for_revision(cx.revision()) else {
        return 0;
    };
    let Some(npc) = data.npc_name(npc_id) else {
        return 0;
    };
    let range = u64::try_from(npc.wanderrange.max(0)).unwrap_or(u64::MAX);
    let side = range.saturating_mul(2).saturating_add(1);
    u16::try_from(side.saturating_mul(side).saturating_sub(1)).unwrap_or(u16::MAX)
}

/// Why an approach route ended without the bot in reach of the NPC.
#[derive(Debug)]
pub(in crate::quester::families) enum WalkFailure {
    /// The router found no route within its configured bounds.
    NoRoute(Arc<str>),
    /// The walk's own receipt ended the route.
    Ended(Arc<str>),
    /// The route's observed-tick budget ran out.
    Late,
    /// The router did not answer a route assessment in time.
    NoAnswer,
    /// Every replan was spent on a moving NPC.
    NpcKeepsMoving,
}

/// What one approach decision reads from the NPC and the live reach flood.
#[derive(Clone, Copy)]
pub(in crate::quester::families) struct ApproachGoal {
    /// The NPC's tile; a route replans when the NPC leaves it.
    pub(super) npc: api::WorldTile,
    /// The walk's target and radius ([`Target::walk`]).
    pub(super) tile: api::WorldTile,
    pub(super) radius: u16,
    /// Route depth from the live flood, when it reaches the walk's target.
    pub(super) route_steps: Option<u32>,
    /// Ready under the reach rule, or explicitly delegated to the server.
    pub(super) close: bool,
}

impl ApproachGoal {
    /// The goal of a walk the reach capability asks for ([`Target::walk`]).
    pub(super) fn walk(npc: api::WorldTile, approach: Approach) -> Self {
        Self {
            npc,
            tile: approach.request.target,
            radius: approach.request.radius,
            route_steps: approach.steps,
            close: false,
        }
    }
}

/// The approach goal while the NPC is missing: its last seen tile, or that tile at radius one when
/// already beside it.
pub(in crate::quester::families) fn held_goal(
    cx: &ActionContext<'_>,
    tile: api::WorldTile,
) -> ApproachGoal {
    let target = Target::npc_at(tile, 1);
    let serve = Serve::Stand {
        reachable: target.reachable(cx.snapshot()).unwrap_or(true),
    };
    let (walk, radius) = target
        .walk(cx.snapshot(), serve, cx.evidence())
        .map_or((tile, 1), |approach| {
            (approach.request.target, approach.request.radius)
        });
    ApproachGoal {
        npc: tile,
        tile: walk,
        radius,
        route_steps: None,
        close: false,
    }
}

/// The approach mode of the Talk-to operation of this NPC type, from the selected
/// content's `[apnpc…]` scripts.
pub(in crate::quester::families) fn talk_approach_mode(
    cx: &ActionContext<'_>,
    target: &TalkTarget<'_>,
) -> reach::ApproachMode {
    let Some(npc_type) = target.npc.r#type.and_then(|id| i32::try_from(id).ok()) else {
        return reach::ApproachMode::Never;
    };
    let Ok(data) = api::game_data::for_revision(cx.revision()) else {
        return reach::ApproachMode::Never;
    };
    data.npc_name(npc_type)
        .map_or(reach::ApproachMode::Never, |row| {
            row.approach_op(target.action)
        })
}

/// For an NPC whose Talk-to has an approach script (Charlie, Wormbrain), the engine runs it from
/// inside the approach range with line of sight, so the click goes out from there; otherwise the
/// ordinary goal applies.
pub(in crate::quester::families) fn approach_trigger_goal(
    cx: &ActionContext<'_>,
    target: &TalkTarget<'_>,
    reachable: bool,
) -> Option<ApproachGoal> {
    let mode = talk_approach_mode(cx, target);
    let serve = Serve::of(mode, reachable);
    if !matches!(serve, Serve::Range(_)) {
        return None;
    }
    match Target::npc(target.npc).walk(cx.snapshot(), serve, cx.evidence()) {
        None => Some(ApproachGoal {
            npc: target.tile,
            tile: target.tile,
            radius: 0,
            route_steps: Some(0),
            close: true,
        }),
        Some(approach) if approach.request.radius == 0 => {
            Some(ApproachGoal::walk(target.tile, approach))
        }
        Some(_) => None,
    }
}

pub(in crate::quester::families) fn approach_goal(
    cx: &ActionContext<'_>,
    target: &TalkTarget<'_>,
    local_approach: bool,
) -> ApproachGoal {
    let reachable = Target::npc(target.npc)
        .reachable(cx.snapshot())
        .unwrap_or(true);
    if let Some(goal) = approach_trigger_goal(cx, target, reachable) {
        return goal;
    }
    // Operate: click once the NPC is operable from where the player stands, and until then walk
    // to the stand beside it; the engine gives no safe early-click distance.
    let npc = Target::npc(target.npc);
    // Keep the runner's explicit server-owned approach policy; the shared capability decides
    // geometry.
    if local_approach && npc.reachable(cx.snapshot()) == Some(true) {
        return ApproachGoal {
            npc: target.tile,
            tile: target.tile,
            radius: 1,
            route_steps: npc.steps(cx.snapshot()),
            close: true,
        };
    }
    match npc.walk(cx.snapshot(), Serve::Stand { reachable }, cx.evidence()) {
        Some(approach) => ApproachGoal::walk(target.tile, approach),
        None => ApproachGoal {
            npc: target.tile,
            tile: target.tile,
            radius: 1,
            route_steps: npc.steps(cx.snapshot()),
            close: true,
        },
    }
}

pub(in crate::quester::families) const DIALOGUE_REFUSAL: &str =
    "server refused Talk-to: I can't reach that!";

pub(in crate::quester::families) fn dialogue_refusal_error() -> ActionError {
    static REASON: std::sync::LazyLock<Arc<str>> =
        std::sync::LazyLock::new(|| Arc::from(DIALOGUE_REFUSAL));
    ActionError::Failed(Arc::clone(&REASON))
}

/// The named failure of a Talk-to whose approach ended without the engine
/// operating the NPC ([`crate::native::ApproachEnd`]).
pub(in crate::quester::families) fn approach_end_error(
    end: crate::native::ApproachEnd,
) -> ActionError {
    use crate::native::ApproachEnd;
    let text = match end {
        ApproachEnd::Unreachable => {
            "Talk-to approach ended: no route reaches the NPC and no approach script can serve it"
                .to_owned()
        }
        ApproachEnd::Stalled { ticks } => format!(
            "Talk-to approach ended: the player did not move for {ticks} observed server ticks"
        ),
    };
    ActionError::Failed(Arc::from(text))
}

// Talk anchors constrain the player's initial approach only; same-type NPC
// instances remain fungible, as in the subsequent Dialogue target lookup.
pub(in crate::quester::families) fn locally_reachable(cx: &ActionContext<'_>, wanted: i32) -> bool {
    nearest_talk(cx, wanted)
        .is_some_and(|target| Target::npc(target.npc).steps(cx.snapshot()).is_some())
}

pub(in crate::quester::families) fn nearest_talk<'a>(
    cx: &'a ActionContext<'_>,
    wanted: i32,
) -> Option<TalkTarget<'a>> {
    let npcs = cx.snapshot().npcs()?.value;
    npcs.iter()
        .filter_map(|npc| talk_target(cx, npc, wanted))
        .min_by_key(|target| target.distance)
}

fn talk_target<'a>(
    cx: &ActionContext<'_>,
    npc: &'a api::snapshot::NpcView,
    wanted: i32,
) -> Option<TalkTarget<'a>> {
    if npc.r#type != Some(wanted as usize) {
        return None;
    }
    let action = npc
        .actions
        .iter()
        .flatten()
        .find(|action| action.len() >= 4 && action[..4].eq_ignore_ascii_case("talk"))?;
    Some(TalkTarget {
        npc,
        index: npc.index as i32,
        action,
        tile: npc.network,
        distance: reach::npc_distance(cx, npc),
    })
}
