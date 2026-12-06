use super::super::{
    log_walk_arm_bot, open_bank_at_here, BankFetchFlight, FlightTarget, NavBot, PendingBankFetch,
};
use super::*;
use api::interact::{ActionSpec, Driver, Interactions, OpTarget, SendResult};
use api::snapshot::{GameSnapshot, WorldTile};
use nav_planner::bank_fetch::BankStep;
use nav_planner::router::{find_with_avoid, FindOptions, RouteError};
use nav_planner::world::NavWorld;
use nav_planner::WorldState;
use std::sync::Arc;

/// Advance one BankBudget session step on a [`NavBot`]. Walk completes
/// on a standable access tile (never the stand's interact tile) or once
/// a sub-route to that tile is armed for follow; Open is a no-op while
/// the bank is already open+loaded and honors packed booth or NPC access
/// (falling back to another access of the same bank); Withdraw / Withdraw-X /
/// Wear / Close dispatch through [`api::interact::Interactions`] and pop
/// only after the snapshot shows the step landed. Each non-Walk step has a
/// pump budget and does not re-send while the snapshot is unchanged; both
/// live on the session ([`PendingBankFetch::progress`]), so a caller that
/// re-wraps the session every pump (the panel/TUI `WalkArm`) keeps them.
/// Drains completed no-send steps up to the finite queue length plus one
/// rewrite, stopping at the first true wait or emitted effect. Clears the
/// pending session when steps are exhausted, or on a truthful, logged failure.
/// Returns whether the driver was written.
pub(crate) fn step_bank_fetch_on_bot<D: Driver>(
    driver: &mut D,
    snapshot: &GameSnapshot,
    bot: &mut NavBot,
    world: Option<&NavWorld>,
    here: Option<(i32, i32, i32)>,
    map_members: bool,
) -> bool {
    let Some(pending) = bot.bank_fetch.as_ref() else {
        return false;
    };
    let Some(_) = pending.steps.front() else {
        bot.bank_fetch = None;
        return false;
    };
    // Each landed step consumes one queued step; Withdraw -> Withdraw-X is
    // the only no-send expansion and needs one extra admission opportunity.
    let drain_limit = pending.steps.len().saturating_add(1);
    for _ in 0..drain_limit {
        let Some(step) = bot
            .bank_fetch
            .as_ref()
            .and_then(|pending| pending.steps.front())
            .cloned()
        else {
            break;
        };
        let (wrote, end) = match step {
            BankStep::Walk { x, z, level } => step_walk(
                snapshot,
                bot,
                world,
                here,
                map_members,
                WorldTile { x, z, level },
            ),
            _ => {
                let pending = bot
                    .bank_fetch
                    .as_mut()
                    .expect("the session holds the front step");
                step_bank_action(driver, snapshot, pending, &step, here, world)
            }
        };
        match end {
            StepEnd::Waiting => return wrote,
            StepEnd::Abort(why) => {
                abort_bank_fetch(bot, why);
                return wrote;
            }
            StepEnd::Landed(how) => {
                log_walk_arm_bot(|| format!("bank_fetch phase done {step:?} {how}"));
                if let Some(pending) = bot.bank_fetch.as_mut() {
                    pending.pop_step();
                }
            }
            StepEnd::Rewritten => {}
        }
    }
    clear_finished_session(snapshot, bot, world, here, map_members);
    false
}

/// Ends a session whose steps are all done: the post-session route resumes,
/// and the admission is re-assessed under the live facts.
fn clear_finished_session(
    snapshot: &GameSnapshot,
    bot: &mut NavBot,
    world: Option<&NavWorld>,
    here: Option<(i32, i32, i32)>,
    map_members: bool,
) {
    let Some(pending) = bot.bank_fetch.take_if(|pending| pending.steps.is_empty()) else {
        return;
    };
    let session_dest = pending.dest;
    log_walk_arm_bot(|| {
        format!("bank_fetch session cleared complete session_dest={session_dest:?}")
    });
    // S2b: the follow resumes the armed post-session route; S5 then finds
    // it again from where the trip left the player when it no longer
    // starts here. Whatever route results is assessed under the live
    // post-session facts and published, as the armed route was.
    bot.install_route_path(pending.final_route.clone());
    resume_final_route(snapshot, bot, world, here, map_members, &pending);
    if let (Some(world), Some(route), Some(mut admission)) = (
        world,
        bot.route_path_for_follow(),
        bot.admission.as_deref().copied(),
    ) {
        admission.input = crate::admission::capture_excluding(
            snapshot,
            crate::admission::CaptureFlags {
                map_members,
                off_debt: bot.walk_guard_off.is_some(),
            },
            bot.condition.current(),
            Some(world),
            bot.walk_protected_items.as_deref().unwrap_or(&[]),
        );
        *bot.admission.as_deref_mut().expect("active admission") = admission;
        bot.assessment = Some(crate::admission::assess_route_path(
            &route, world, &admission,
        ));
        bot.admission_pending = true;
        crate::admission::publish(bot, world, snapshot, map_members, None);
    }
}

/// The post-session route was found at arm time from where the player stood
/// then. A bank trip leaves the player at the bank, which the memory-fed
/// planner may have picked well away from that origin (the bank need not be
/// open, design-bank-snapshot §4 F6), so a route that does not start where
/// the player now stands is found again from here under the live,
/// post-session state. With none, the walk ends truthfully.
pub(super) fn resume_final_route(
    snapshot: &GameSnapshot,
    bot: &mut NavBot,
    world: Option<&NavWorld>,
    here: Option<(i32, i32, i32)>,
    map_members: bool,
    pending: &PendingBankFetch,
) {
    let (Some((x, z, level)), Some(world)) = (here, world) else {
        return;
    };
    let from = WorldTile { x, z, level };
    let start = bot
        .route_path_for_follow()
        .and_then(|route| route.first_tile());
    if start == Some(from) {
        return;
    }
    let mut state = world.attach_loc_state(
        WorldState::from_snapshot(snapshot).with_map_members(map_members),
        snapshot,
    );
    // Replan with the exact quest evidence pinned by the admitted route.
    state.quest_evidence = bot
        .route_basis
        .as_ref()
        .and_then(|basis| basis.quest_evidence.clone());
    let opts = FindOptions {
        allow_bank_fetch: false,
        ..pending.opts
    };
    match find_with_avoid(
        nav_planner::router::SearchEnv {
            collision: &world.collision,
            graph: &world.graph,
            state: &state,
            avoid: &pending.avoid,
        },
        from,
        pending.dest,
        opts,
    ) {
        Ok(route) => {
            log_walk_arm_bot(|| {
                format!(
                    "bank_fetch final route re-found from={from:?} dest={:?}",
                    pending.dest
                )
            });
            bot.route = Some(Arc::new(route));
            bot.compact_route = None;
        }
        Err(_) => {
            log_walk_arm_bot(|| {
                format!(
                    "bank_fetch abort front=None why=no route from the bank to the destination session_dest={:?}",
                    pending.dest
                )
            });
            bot.clear_route();
        }
    }
    bot.map_route_generation = crate::walk_map::next_map_route_generation();
}

/// End the BankBudget session truthfully: log the step it stopped at and
/// why, then clear the session and the route it armed.
pub(super) fn abort_bank_fetch(bot: &mut NavBot, why: &str) {
    if let Some(pending) = bot.bank_fetch.take() {
        log_walk_arm_bot(|| {
            format!(
                "bank_fetch abort front={:?} why={why} session_dest={:?} remaining={}",
                pending.steps.front(),
                pending.dest,
                pending.steps.len()
            )
        });
    }
    bot.clear_route();
}

/// The Walk step: arrived on an access tile of the planned bank, or a
/// sub-route to it armed for follow, or a fallback to the nearest routable
/// access tile of that bank (the step's dest is rewritten to it).
pub(super) fn step_walk(
    snapshot: &GameSnapshot,
    bot: &mut NavBot,
    world: Option<&NavWorld>,
    here: Option<(i32, i32, i32)>,
    map_members: bool,
    dest: WorldTile,
) -> (bool, StepEnd) {
    if walk_arrived(here, dest, world) {
        return land_on_access(bot);
    }
    if bot.route_destination() == Some(dest) {
        return (false, StepEnd::Waiting);
    }
    match plan_access_walk(snapshot, bot, world, here, map_members, dest) {
        Ok((w, route)) => arm_access_route(bot, snapshot, map_members, w, route),
        Err(end) => (false, end),
    }
}

/// The Walk step's arrival: the access tile is reached, so the stand's stale
/// run is dropped and the session's post-session route is restored.
fn land_on_access(bot: &mut NavBot) -> (bool, StepEnd) {
    // A stand follow may have left a stale Traveller run armed against the
    // private route. The next poll belongs to the restored post-session
    // route, so drop that run first.
    bot.traveller.clear();
    let final_route = bot
        .bank_fetch
        .as_ref()
        .map(|pending| pending.final_route.clone());
    if let Some(final_route) = final_route {
        bot.install_route_path(final_route);
    }
    bot.map_route_generation = crate::walk_map::next_map_route_generation();
    (false, StepEnd::Landed("on-access"))
}

/// Searches the access route of a Walk step and admits it. `Err` carries the
/// step end a refusal, an incomplete search or a missing route leaves behind.
fn plan_access_walk<'a>(
    snapshot: &GameSnapshot,
    bot: &mut NavBot,
    world: Option<&'a NavWorld>,
    here: Option<(i32, i32, i32)>,
    map_members: bool,
    dest: WorldTile,
) -> Result<(&'a NavWorld, nav_planner::router::Route), StepEnd> {
    let Some(w) = world else {
        return Err(StepEnd::Abort("no nav world to route the walk"));
    };
    let (Some((x, z, level)), Some(pending)) = (here, bot.bank_fetch.as_ref()) else {
        return Err(StepEnd::Waiting);
    };
    let from = WorldTile { x, z, level };
    let mut state = w.attach_loc_state(
        WorldState::from_snapshot(snapshot).with_map_members(map_members),
        snapshot,
    );
    state.quest_evidence = bot
        .route_basis
        .as_ref()
        .and_then(|basis| basis.quest_evidence.clone());
    let opts = FindOptions {
        allow_bank_fetch: false,
        ..pending.opts
    };
    let outcome = search_bank_access(w, from, dest, opts, &state, pending);
    let refusal = assess_access_route(bot, snapshot, map_members, w, &outcome);
    if let crate::RouteOutcome::IncompleteSearch { search_result } = &outcome {
        return Err(refuse_incomplete_access(bot, w, dest, search_result).1);
    }
    if let Some(refusal) = refusal {
        crate::admission::refuse(bot, Some(w), dest, refusal);
        return Err(StepEnd::Abort("bank access route risk refused"));
    }
    let crate::RouteOutcome::Routed(route) = outcome else {
        return Err(StepEnd::Abort("no route to a bank access tile"));
    };
    Ok((w, route))
}

/// The access search: the planned route, or the nearest routable access tile
/// of the bank when the planned one is unreachable.
fn search_bank_access(
    w: &NavWorld,
    from: WorldTile,
    dest: WorldTile,
    opts: FindOptions,
    state: &WorldState,
    pending: &PendingBankFetch,
) -> crate::RouteOutcome {
    let fallback = || arm_access_fallback(w, from, dest, opts, state, &pending.avoid);
    match find_with_avoid(
        nav_planner::router::SearchEnv {
            collision: &w.collision,
            graph: &w.graph,
            state,
            avoid: &pending.avoid,
        },
        from,
        dest,
        opts,
    ) {
        Ok(route) => crate::RouteOutcome::Routed(route),
        Err(RouteError::BudgetExhausted) => match fallback() {
            Ok(route) => crate::RouteOutcome::Routed(route),
            Err(_) => crate::RouteOutcome::IncompleteSearch {
                search_result: crate::walk_plan::RouteSearchResultKind::BudgetExhausted {
                    settled: None,
                },
            },
        },
        Err(RouteError::NoPath) => match fallback() {
            Ok(route) => crate::RouteOutcome::Routed(route),
            Err(_) => crate::RouteOutcome::NoPath,
        },
    }
}

/// Captures the bot's admission for an access route and assesses it. Returns
/// the refusal the route's verdict gives, and records the assessment on the bot.
fn assess_access_route(
    bot: &mut NavBot,
    snapshot: &GameSnapshot,
    map_members: bool,
    w: &NavWorld,
    outcome: &crate::RouteOutcome,
) -> Option<script::native::WalkRefusal> {
    let Some(mut admission) = bot.admission.as_deref().copied() else {
        bot.assessment = None;
        return None;
    };
    admission.input = crate::admission::capture_excluding(
        snapshot,
        crate::admission::CaptureFlags {
            map_members,
            off_debt: bot.walk_guard_off.is_some(),
        },
        bot.condition.current(),
        Some(w),
        bot.walk_protected_items.as_deref().unwrap_or(&[]),
    );
    *bot.admission.as_deref_mut().expect("active admission") = admission;
    let route = match outcome {
        crate::RouteOutcome::Routed(route) => Some(route),
        crate::RouteOutcome::BankSession { .. } => {
            unreachable!("bank access search cannot start another session")
        }
        crate::RouteOutcome::IncompleteSearch { .. } | crate::RouteOutcome::NoPath => None,
    };
    let assessment = route.map(|route| crate::admission::assess(route, w, &admission));
    let refusal = assessment
        .as_ref()
        .zip(route)
        .filter(|(assessment, route)| !crate::admission::permits(route, w, &admission, assessment))
        .map(|(assessment, _)| crate::admission::verdict_refusal(assessment.verdict));
    bot.assessment = assessment;
    refusal
}

/// Refuses an access search that ran out of budget or was incomplete.
fn refuse_incomplete_access(
    bot: &mut NavBot,
    w: &NavWorld,
    dest: WorldTile,
    search_result: &crate::walk_plan::RouteSearchResultKind,
) -> (bool, StepEnd) {
    let refusal = script::native::WalkRefusal::SearchIncomplete {
        nodes_settled: match search_result {
            crate::walk_plan::RouteSearchResultKind::BudgetExhausted { settled } => *settled,
            _ => None,
        },
    };
    log_walk_arm_bot(|| {
        format!("bank access route search_result={search_result} destination={dest:?}")
    });
    crate::admission::refuse(bot, Some(w), dest, refusal);
    (false, StepEnd::Abort("bank access route search incomplete"))
}

/// Arms an admitted access route as the session's sub-route: the Walk step's
/// destination is rewritten to the route's reached tile.
fn arm_access_route(
    bot: &mut NavBot,
    snapshot: &GameSnapshot,
    map_members: bool,
    w: &NavWorld,
    route: nav_planner::router::Route,
) -> (bool, StepEnd) {
    let reached = route.dest;
    if let Some(BankStep::Walk { x, z, level }) =
        bot.bank_fetch.as_mut().and_then(|p| p.steps.front_mut())
    {
        *x = reached.x;
        *z = reached.z;
        *level = reached.level;
    }
    log_walk_arm_bot(|| format!("bank_fetch Walk armed sub-route dest={reached:?}"));
    bot.route = Some(Arc::new(route));
    bot.compact_route = None;
    bot.map_route_generation = crate::walk_map::next_map_route_generation();
    bot.admission_pending = bot.assessment.is_some();
    crate::admission::publish(bot, w, snapshot, map_members, None);
    (false, StepEnd::Waiting)
}

/// One pump of a non-Walk step on the session: landed on snapshot
/// evidence, else (unless a send is still in flight) send it, within the
/// step's pump budget.
pub(super) fn step_bank_action<D: Driver>(
    driver: &mut D,
    snapshot: &GameSnapshot,
    pending: &mut PendingBankFetch,
    step: &BankStep,
    here: Option<(i32, i32, i32)>,
    world: Option<&NavWorld>,
) -> (bool, StepEnd) {
    let bank_open = snapshot.bank_component_id() >= 0;
    if let Some(how) = bank_step_landed(snapshot, pending, step, bank_open) {
        return (false, StepEnd::Landed(how));
    }
    // A Withdraw / Wear moves its source before the server's next update
    // shows it arrive, so these refusals hold only until the first send.
    let sent = pending.progress.flight.is_some();
    if let Some(why) = bank_step_refusal(snapshot, step, sent) {
        return (false, StepEnd::Abort(why));
    }
    if rewrite_withdraw_for_dialog(snapshot, pending, step, sent) {
        return (false, StepEnd::Rewritten);
    }
    // Open waits while a bank component is up but not yet loaded.
    // A withdrawal stays latched until its bank debit and pack credit arrive.
    // Wear's own bank close is not progress: keep it latched until its obj
    // state changes or the bounded step wait expires.
    let in_flight = bank_step_in_flight(snapshot, pending, step, sent);
    let wrote = !in_flight && send_bank_step(driver, snapshot, here, world, step, pending);
    pending.progress.attempts = pending.progress.attempts.saturating_add(1);
    if pending.progress.attempts >= BANK_STEP_ATTEMPTS {
        return (
            wrote,
            StepEnd::Abort("the step did not land within its pump budget"),
        );
    }
    (wrote, StepEnd::Waiting)
}

/// The reason a step's observed effect already holds, if the snapshot shows it.
fn bank_step_landed(
    snapshot: &GameSnapshot,
    pending: &PendingBankFetch,
    step: &BankStep,
    bank_open: bool,
) -> Option<&'static str> {
    match step {
        BankStep::Open => snapshot.bank_loaded().then_some("loaded"),
        BankStep::Withdraw { id, count } | BankStep::WithdrawXAmount { id, count } => pending
            .progress
            .flight
            .as_ref()
            .is_some_and(|flight| bank_withdrawal_landed(snapshot, flight, *id, *count))
            .then_some("observed bank debit and requested inventory increase"),
        BankStep::WithdrawX { .. } => (pending.progress.flight.is_some()
            && snapshot.count_dialog_open())
        .then_some("amount dialog opened"),
        BankStep::Wear { id } => wearing(snapshot, *id).then_some("observed worn"),
        BankStep::Close => (!bank_open).then_some("observed closed"),
        BankStep::Walk { .. } => unreachable!("Walk steps in step_walk"),
    }
}

/// Why a step cannot run now: a closed bank, a missing dialog or a missing
/// obj. Withdraw and Wear hold these refusals only until their first send.
fn bank_step_refusal(snapshot: &GameSnapshot, step: &BankStep, sent: bool) -> Option<&'static str> {
    let bank_open = snapshot.bank_component_id() >= 0;
    match step {
        BankStep::Withdraw { .. }
        | BankStep::WithdrawX { .. }
        | BankStep::WithdrawXAmount { .. }
            if !bank_open =>
        {
            Some("the bank is closed")
        }
        BankStep::WithdrawX { .. } if !sent && snapshot.count_dialog_open() => {
            Some("a count dialog was already open before Withdraw-X")
        }
        BankStep::WithdrawXAmount { .. } if !sent && !snapshot.count_dialog_open() => {
            Some("the Withdraw-X amount dialog is not open")
        }
        BankStep::Withdraw { id, .. }
        | BankStep::WithdrawX { id }
        | BankStep::WithdrawXAmount { id, .. }
            if !sent && !bank_holds(snapshot, *id) =>
        {
            Some("the open bank does not hold the obj")
        }
        BankStep::Wear { id } if !sent && backpack_count(snapshot, *id) < 1 => {
            Some("the obj is not in the backpack")
        }
        _ => None,
    }
}

/// A Withdraw planned as the whole stack is settled by the live stack
/// (design-bank-snapshot D3): when the open bank holds another count
/// than the planner's rows (a `Hint` overlay, another client), only the
/// Withdraw-X amount dialog takes exactly `count`, so the step becomes
/// that pair before anything is sent. Returns whether the step was rewritten.
fn rewrite_withdraw_for_dialog(
    snapshot: &GameSnapshot,
    pending: &mut PendingBankFetch,
    step: &BankStep,
    sent: bool,
) -> bool {
    let BankStep::Withdraw { id, count } = *step else {
        return false;
    };
    if sent || !withdraw_needs_amount_dialog(snapshot, id, count) {
        return false;
    }
    pending.steps.pop_front();
    pending
        .steps
        .push_front(BankStep::WithdrawXAmount { id, count });
    pending.steps.push_front(BankStep::WithdrawX { id });
    log_walk_arm_bot(|| {
        format!("bank_fetch Withdraw id={id} count={count} settles through Withdraw-X")
    });
    true
}

/// Whether a sent step is still latched: its flight has not matched the
/// snapshot, a bank is up but not loaded for Open, or a Withdraw-X amount is
/// waiting on its dialog to close.
fn bank_step_in_flight(
    snapshot: &GameSnapshot,
    pending: &PendingBankFetch,
    step: &BankStep,
    sent: bool,
) -> bool {
    pending
        .progress
        .flight
        .as_ref()
        .is_some_and(|flight| flight.matches(snapshot))
        || (matches!(step, BankStep::Open) && snapshot.bank_component_id() != -1)
        || (matches!(step, BankStep::WithdrawXAmount { .. })
            && sent
            && !snapshot.count_dialog_open())
}

/// Sends one bank step's operation and records its flight when it was sent.
fn send_bank_step<D: Driver>(
    driver: &mut D,
    snapshot: &GameSnapshot,
    here: Option<(i32, i32, i32)>,
    world: Option<&NavWorld>,
    step: &BankStep,
    pending: &mut PendingBankFetch,
) -> bool {
    let wrote = match step {
        BankStep::Open => open_bank_at_here(driver, snapshot, here, world),
        BankStep::Withdraw { id, count } => withdraw_fixed_count(driver, snapshot, *id, *count),
        BankStep::WithdrawX { id } => open_withdraw_x(driver, snapshot, *id),
        BankStep::WithdrawXAmount { count, .. } => matches!(
            Interactions::new(snapshot, driver).answer_count(*count),
            SendResult::Sent { .. }
        ),
        BankStep::Wear { id } => {
            let mut ix = Interactions::new(snapshot, driver);
            matches!(ix.wear(*id), SendResult::Sent { .. })
        }
        BankStep::Close => {
            let mut ix = Interactions::new(snapshot, driver);
            matches!(ix.close_modal(), SendResult::Sent { .. })
        }
        BankStep::Walk { .. } => unreachable!("Walk steps in step_walk"),
    };
    if wrote {
        pending.progress.flight = Some(Box::new(BankFetchFlight::of(snapshot, step)));
    }
    log_walk_arm_bot(|| format!("bank_fetch {step:?} sent={wrote}"));
    wrote
}

pub(super) fn bank_withdrawal_landed(
    snapshot: &GameSnapshot,
    flight: &BankFetchFlight,
    id: i32,
    count: i32,
) -> bool {
    let FlightTarget::Obj {
        id: target_id,
        carried,
        banked,
        bank_packet_generation: Some(sent_bank_packet),
    } = &flight.target
    else {
        return false;
    };
    *target_id == id
        && snapshot.bank_loaded()
        && flight.bank_gen == snapshot.bank_session_generation()
        && flight.bank_com == snapshot.bank_component_id()
        && snapshot
            .bank_snapshot_generation()
            .is_some_and(|generation| generation > *sent_bank_packet)
        && bank_count(snapshot, id) < *banked
        && backpack_count(snapshot, id) >= (*carried).saturating_add(count)
}

/// Whether the open bank's `id` stack gives exactly `count` only through the
/// Withdraw-X amount dialog: no `Withdraw {count}` op and not the whole
/// stack (the kernel's host fill policy, `ops::fill_click_in`).
pub(super) fn withdraw_needs_amount_dialog(snapshot: &GameSnapshot, id: i32, count: i32) -> bool {
    snapshot
        .bank()
        .iter()
        .find(|item| item.def.id == id)
        .and_then(|item| script::bank::ops::fill_click_in(&item.actions, count, item.count))
        .is_some_and(|(_, needs_amount_dialog)| needs_amount_dialog)
}

pub(super) fn withdraw_fixed_count<D: Driver>(
    driver: &mut D,
    snapshot: &GameSnapshot,
    id: i32,
    count: i32,
) -> bool {
    let Some(item) = snapshot.bank().iter().find(|item| item.def.id == id) else {
        return false;
    };
    let Some((op, needs_amount_dialog)) =
        script::bank::ops::fill_click_in(&item.actions, count, item.count)
    else {
        return false;
    };
    if needs_amount_dialog {
        return false;
    }
    matches!(
        Interactions::new(snapshot, driver)
            .interact(OpTarget::Item(item), ActionSpec::Operation(op),),
        SendResult::Sent { .. }
    )
}

pub(super) fn open_withdraw_x<D: Driver>(driver: &mut D, snapshot: &GameSnapshot, id: i32) -> bool {
    let Some(item) = snapshot.bank().iter().find(|item| item.def.id == id) else {
        return false;
    };
    let Some(op) = script::bank::ops::action_op_in(&item.actions, "Withdraw X") else {
        return false;
    };
    matches!(
        Interactions::new(snapshot, driver)
            .interact(OpTarget::Item(item), ActionSpec::Operation(op),),
        SendResult::Sent { .. }
    )
}
