//! The scenario harness's file-walk trace of one follow: the walk send the
//! follow records, and whether its continuation was supported. Compiled out
//! to a no-op unless the scenario harness is enabled.
use super::super::NavBot;
use super::*;
use api::interact::Driver;

#[cfg(all(
    feature = "scenario-luau",
    any(feature = "live-harness", feature = "test-support")
))]
pub(super) struct FollowTrace {
    /// The traced request and the driver's packet commit count before the follow.
    tracked: Option<(u64, Option<u64>)>,
    /// The send the follow's walk attempt or door crossing recorded.
    file_send: Option<crate::scenario_luau::WalkSend>,
}

#[cfg(all(
    feature = "scenario-luau",
    any(feature = "live-harness", feature = "test-support")
))]
impl FollowTrace {
    /// Starts tracing the bot's walk when its file-walk trace names this request.
    pub(super) fn begin<D: Driver>(driver: &D, bot: &NavBot) -> Self {
        let tracked = bot
            .file_walk
            .as_ref()
            .filter(|trace| trace.request == bot.route_request_id)
            .map(|trace| (trace.request, driver.packet_commit_count()));
        Self {
            tracked,
            file_send: None,
        }
    }

    /// The travel event recorder of a traced follow, `None` when untraced.
    pub(super) fn on_event<'a>(
        &'a mut self,
        cx: &NavStepContext<'_>,
    ) -> Option<Box<dyn FnMut(nav_executor::TravelEvent) + 'a>> {
        let (request, _) = self.tracked?;
        let raw_player_info = cx.snapshot.gens().player_info;
        let here = cx.here.map(|(x, z, level)| WorldTile { x, z, level });
        let file_send = &mut self.file_send;
        Some(Box::new(move |event| {
            match &event {
                nav_executor::TravelEvent::WalkAttempt {
                    aim,
                    at,
                    refusal: None,
                    ..
                } => {
                    *file_send = Some(crate::scenario_luau::WalkSend {
                        nav_request: request,
                        aim: *aim,
                        sent_from: *at,
                        raw_player_info,
                        commit: 0,
                        door: None,
                    });
                }
                // Only a contracted door crossing records a send; any
                // other transport leaves `file_send` empty, so its
                // commit marks the continuation unsupported below.
                nav_executor::TravelEvent::TransportAttempt {
                    kind: nav_planner::transport::TransportKind::Door,
                    actual_id,
                    target,
                    option,
                    refusal: None,
                    ..
                } if crate::scenario_luau::walk_door(*actual_id, *target, *option) => {
                    if let Some(from) = here {
                        *file_send = Some(crate::scenario_luau::WalkSend {
                            nav_request: request,
                            aim: *target,
                            sent_from: from,
                            raw_player_info,
                            commit: 0,
                            door: Some(*actual_id),
                        });
                    }
                }
                _ => {}
            }
        }))
    }

    /// Settles the traced send against the driver's commit count once the
    /// follow has run: a ground walk is one MOVE_GAMECLICK, and a contracted
    /// door open is the client's paired MOVE_OPCLICK + OPLOC1.
    pub(super) fn finish<D: Driver>(self, driver: &D, bot: &mut NavBot) {
        let Some((_, before)) = self.tracked else {
            return;
        };
        let commit = driver.packet_commit_count();
        let trace = bot.file_walk.as_mut().expect("tracked trace");
        match self.file_send {
            // A ground walk is one MOVE_GAMECLICK. A contracted door open
            // is the client's paired MOVE_OPCLICK + OPLOC1 (client
            // interact_with_loc; engine MoveClickHandler.ts:26-29).
            Some(mut send)
                if before.and_then(|before| {
                    before.checked_add(if send.door.is_some() { 2 } else { 1 })
                }) == commit
                    && commit.is_some() =>
            {
                send.commit = commit.expect("verified physical commit");
                trace.send = Some(send);
            }
            None if before.is_some() && before == commit => {}
            _ => trace.unsupported_continuation = true,
        }
    }
}

#[cfg(not(all(
    feature = "scenario-luau",
    any(feature = "live-harness", feature = "test-support")
)))]
pub(super) struct FollowTrace;

#[cfg(not(all(
    feature = "scenario-luau",
    any(feature = "live-harness", feature = "test-support")
)))]
impl FollowTrace {
    pub(super) fn begin<D: Driver>(_driver: &D, _bot: &NavBot) -> Self {
        Self
    }

    pub(super) fn on_event(
        &mut self,
        _cx: &NavStepContext<'_>,
    ) -> Option<Box<dyn FnMut(nav_executor::TravelEvent)>> {
        None
    }

    pub(super) fn finish<D: Driver>(self, _driver: &D, _bot: &mut NavBot) {}
}

/// Marks the file-walk trace's continuation unsupported when the walk leaves
/// the audited ground or the state this trace can record. Returns whether it
/// did, so the pre-follow guards stop there.
#[cfg(all(
    feature = "scenario-luau",
    any(feature = "live-harness", feature = "test-support")
))]
pub(super) fn mark_unsupported_continuation(bot: &mut NavBot, cx: &NavStepContext<'_>) -> bool {
    let Some(trace) = bot.file_walk.as_ref() else {
        return false;
    };
    let unsupported = trace.unsupported_continuation
        || bot.bank_fetch.is_some()
        || bot.walk_guard_off.is_some()
        || bot.combat_prayer_off.is_some()
        || !cx.here.is_some_and(|(x, z, level)| {
            crate::scenario_luau::in_walk_ground(WorldTile { x, z, level })
        })
        || bot
            .route_path_for_follow()
            .is_some_and(|route| route_off_walk_ground(&route));
    if !unsupported {
        return false;
    }
    bot.file_walk
        .as_mut()
        .expect("observed trace")
        .unsupported_continuation = true;
    true
}

/// Whether a route leaves the audited walk ground: a legacy route's legs, or
/// a planned route's legs, must each be ground walking or a contracted door.
#[cfg(all(
    feature = "scenario-luau",
    any(feature = "live-harness", feature = "test-support")
))]
fn route_off_walk_ground(route: &crate::walk_plan::RoutePath) -> bool {
    // Ground legs inside the audited walk ground, or one of the
    // contracted closed doors (plan::WALK_CITATIONS).
    match route.legacy_route() {
        Some(legacy) => legacy_legs_off_walk_ground(legacy),
        None => planned_legs_off_walk_ground(route),
    }
}

#[cfg(all(
    feature = "scenario-luau",
    any(feature = "live-harness", feature = "test-support")
))]
fn legacy_legs_off_walk_ground(legacy: &nav_planner::router::Route) -> bool {
    use crate::scenario_luau::{in_walk_ground, walk_door};
    use nav_planner::router::Leg;
    use nav_planner::transport::TransportKind;
    legacy.legs.iter().any(|leg| match leg {
        Leg::Walk { tiles } => !tiles.iter().copied().all(in_walk_ground),
        Leg::Transport { edge } => {
            edge.kind != TransportKind::Door
                || !walk_door(edge.loc_id, edge.at, edge.option)
                || !in_walk_ground(edge.to)
        }
        Leg::Operate { .. } => true,
    })
}

#[cfg(all(
    feature = "scenario-luau",
    any(feature = "live-harness", feature = "test-support")
))]
fn planned_legs_off_walk_ground(route: &crate::walk_plan::RoutePath) -> bool {
    use crate::scenario_luau::{in_walk_ground, walk_door};
    use nav_planner::transport::TransportKind;
    let Some(view) = route.view() else {
        return true;
    };
    for leg in view.legs() {
        let on_ground = match leg.walk_tiles() {
            Some(tiles) => tiles.iter().copied().all(in_walk_ground),
            None => leg.transport().is_some_and(|hop| {
                hop.kind() == TransportKind::Door
                    && walk_door(hop.loc_id(), hop.anchor(), hop.option())
                    && in_walk_ground(hop.landing())
            }),
        };
        if !on_ground {
            return true;
        }
    }
    false
}

#[cfg(not(all(
    feature = "scenario-luau",
    any(feature = "live-harness", feature = "test-support")
)))]
pub(super) fn mark_unsupported_continuation(_bot: &mut NavBot, _cx: &NavStepContext<'_>) -> bool {
    false
}
