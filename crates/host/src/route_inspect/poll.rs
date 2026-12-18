//! Polling and settling admitted inspection results.

use crate::script_runtime::route_inspect::capture::add_bytes;
use crate::script_runtime::route_inspect::queue::drive_pending;
use crate::script_runtime::route_inspect::terminal::InspectTerminal;
use crate::script_runtime::route_inspect::InspectWorkFamily;
use crate::script_runtime::route_inspect::{
    inspection_work_service, InspectJobOutput, InspectMessage, InspectStored, InspectTicketRef,
};
use crate::script_runtime::NavBot;
use api::identity::Settlement;
use api::work::WorkAdmission;
use script::work_admission::cancellation::WorkCancellation;
use std::collections::HashMap;
use std::sync::{Arc, Weak};

pub(in crate::script_runtime::route_inspect) enum InspectPollAttempt {
    NotReady,
    OwnerFull,
    Finished { terminal: Option<InspectTerminal> },
    Unavailable,
}

pub(in crate::script_runtime::route_inspect) fn reserve_inspect_owner_result(
    output: &InspectJobOutput,
    ledger: &nav_planner::producer::OwnerResultLedger,
) -> Result<nav_planner::producer::OwnerResultReservation, nav_planner::producer::OwnerResultRefusal>
{
    let mut retained = match &output.reason {
        InspectMessage::Static(_) => 0,
        InspectMessage::Owned(reason) => reason.capacity(),
    };
    if let Some(route) = &output.route {
        let bytes = nav_planner::producer::compact_route_storage_bytes(route)
            .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?;
        add_bytes(&mut retained, bytes)
            .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?;
    }
    let bytes =
        nav_planner::producer::OwnerResultLedger::owner_result_bytes::<InspectStored>(retained)
            .ok_or(nav_planner::producer::OwnerResultRefusal::SizeOverflow)?;
    ledger.try_reserve_bytes(bytes)
}

pub(in crate::script_runtime::route_inspect) fn own_inspect_output(
    output: InspectJobOutput,
    ticket: InspectTicketRef,
    reservation: nav_planner::producer::OwnerResultReservation,
) -> Option<InspectTerminal> {
    let InspectJobOutput {
        request_id,
        generation,
        revision: _,
        ok,
        reason,
        bank_planned,
        ticks,
        route,
        lease,
        cache,
        obj_names,
    } = output;
    let route = match route {
        Some(route) => {
            let lease = lease.as_ref()?;
            Some(nav_planner::producer::publish_compact_route(
                lease,
                ticket.identity,
                ticket.revision,
                route,
                reservation.clone(),
            ))
        }
        None => None,
    };
    let stored = InspectStored {
        ok,
        reason,
        bank_planned,
        ticks,
        route,
        cache,
        obj_names,
    };
    Some(InspectTerminal::owned(
        request_id,
        generation,
        reservation.hold(stored),
    ))
}

pub(in crate::script_runtime::route_inspect) fn poll_admitted_inspection(
    ticket: InspectTicketRef,
    request_id: u64,
    generation: u64,
    ledger: &nav_planner::producer::OwnerResultLedger,
) -> InspectPollAttempt {
    let Ok(shared) = inspection_work_service() else {
        return InspectPollAttempt::Unavailable;
    };
    let mut service = shared.lock();
    let exact_ticket = ticket.ticket();
    let (reservation, route_too_large) =
        match reserve_completed_result(&service, &exact_ticket, ledger) {
            Ok(reserved) => reserved,
            Err(attempt) => return attempt,
        };
    let settlement = match service.consume(&exact_ticket) {
        Ok(settlement) => settlement,
        Err(_) => return InspectPollAttempt::Unavailable,
    };
    drop(service);
    finish_settlement(
        ticket,
        request_id,
        generation,
        settlement,
        reservation,
        route_too_large,
    )
}

/// Reserves the owner slot of a completed result before its ticket is consumed.
/// The flag records a result too large for the owner ring.
fn reserve_completed_result(
    service: &script::work_admission::WorkService,
    ticket: &api::work::WorkTicket<InspectWorkFamily>,
    ledger: &nav_planner::producer::OwnerResultLedger,
) -> Result<(Option<nav_planner::producer::OwnerResultReservation>, bool), InspectPollAttempt> {
    let mut route_too_large = false;
    let reservation = match service.borrow_terminal(ticket) {
        Ok(Some(Settlement::Completed(output))) => {
            match reserve_inspect_owner_result(output, ledger) {
                Ok(reservation) => Some(reservation),
                Err(nav_planner::producer::OwnerResultRefusal::Full { .. }) => {
                    return Err(InspectPollAttempt::OwnerFull);
                }
                Err(nav_planner::producer::OwnerResultRefusal::TooLarge { .. }) => {
                    route_too_large = true;
                    None
                }
                Err(_) => None,
            }
        }
        Ok(Some(_)) => None,
        Ok(None) => return Err(InspectPollAttempt::NotReady),
        Err(_) => return Err(InspectPollAttempt::Unavailable),
    };
    Ok((reservation, route_too_large))
}

/// Turns a consumed settlement into the poll attempt, releasing the owner
/// reservation only for a fresh completed result.
fn finish_settlement(
    ticket: InspectTicketRef,
    request_id: u64,
    generation: u64,
    settlement: api::work::JobSettlement<InspectWorkFamily>,
    reservation: Option<nav_planner::producer::OwnerResultReservation>,
    route_too_large: bool,
) -> InspectPollAttempt {
    match settlement {
        Settlement::Completed(output) => {
            if output.request_id != request_id
                || output.generation != generation
                || output.revision != ticket.revision
            {
                return InspectPollAttempt::Finished {
                    terminal: Some(InspectTerminal::refusal(request_id, generation, "stale")),
                };
            }
            if route_too_large {
                drop(output);
                return InspectPollAttempt::Finished {
                    terminal: Some(InspectTerminal::refusal(
                        request_id,
                        generation,
                        "route-too-large",
                    )),
                };
            }
            let Some(reservation) = reservation else {
                return InspectPollAttempt::Finished {
                    terminal: Some(InspectTerminal::refusal(
                        request_id,
                        generation,
                        "spawn-failed",
                    )),
                };
            };
            let terminal = own_inspect_output(output, ticket, reservation);
            InspectPollAttempt::Finished {
                terminal: terminal.or_else(|| {
                    Some(InspectTerminal::refusal(
                        request_id,
                        generation,
                        "spawn-failed",
                    ))
                }),
            }
        }
        Settlement::Failed(_) => InspectPollAttempt::Finished {
            terminal: Some(InspectTerminal::refusal(
                request_id,
                generation,
                "spawn-failed",
            )),
        },
        Settlement::Cancelled(_) => InspectPollAttempt::Finished { terminal: None },
    }
}

pub(in crate::script_runtime) fn poll_inspection(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
) {
    poll_inspection_with_ledger(
        navs,
        name,
        nav_planner::producer::OwnerResultLedger::shared(),
    );
}

pub(in crate::script_runtime::route_inspect) fn poll_inspection_with_ledger(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    ledger: &nav_planner::producer::OwnerResultLedger,
) {
    let Some((ticket, generation, request_id, active_world)) = claim_poll(navs, name) else {
        return;
    };
    let attempt = poll_admitted_inspection(ticket, request_id, generation, ledger);
    let (cancellation, discarded, drive) = settle_poll(
        navs,
        name,
        (ticket, generation, request_id),
        active_world,
        attempt,
    );
    drop((cancellation, discarded));
    if drive {
        drive_pending(navs, name);
    }
}

/// Marks the bot as polling and returns the identity of its active job, or
/// `None` when there is nothing to poll.
fn claim_poll(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
) -> Option<(
    InspectTicketRef,
    u64,
    u64,
    Option<Weak<nav_planner::world::NavWorld>>,
)> {
    let mut all = navs
        .lock()
        .expect("inspection navigation state mutex poisoned");
    let bot = all.get_mut(name)?;
    if bot.aux.inspect.polling {
        return None;
    }
    let Some(ticket) = bot.aux.inspect.active_ticket else {
        drop(all);
        drive_pending(navs, name);
        return None;
    };
    let generation = bot.aux.inspect.active_generation?;
    let request_id = bot.aux.inspect.running_id;
    bot.aux.inspect.polling = true;
    Some((
        ticket,
        generation,
        request_id,
        bot.aux.inspect.active_world.clone(),
    ))
}

fn settle_poll(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    (ticket, generation, request_id): (InspectTicketRef, u64, u64),
    active_world: Option<Weak<nav_planner::world::NavWorld>>,
    attempt: InspectPollAttempt,
) -> (
    Option<WorkCancellation<InspectWorkFamily>>,
    Option<InspectTerminal>,
    bool,
) {
    let mut cancellation = None;
    let mut discarded = None;
    let mut drive = false;
    {
        let mut all = navs
            .lock()
            .expect("inspection navigation state mutex poisoned");
        if let Some(bot) = all.get_mut(name) {
            let active_matches = bot.aux.inspect.active_ticket == Some(ticket)
                && bot.aux.inspect.active_generation == Some(generation)
                && bot.aux.inspect.running_id == request_id;
            if active_matches {
                bot.aux.inspect.polling = false;
                match attempt {
                    InspectPollAttempt::NotReady | InspectPollAttempt::OwnerFull => {}
                    InspectPollAttempt::Unavailable => {
                        cancellation = clear_active_slot(bot);
                        if bot.aux.inspect.generation == generation {
                            bot.aux.inspect.publish(InspectTerminal::refusal(
                                request_id,
                                generation,
                                "spawn-failed",
                            ));
                        }
                        drive = true;
                    }
                    InspectPollAttempt::Finished { terminal } => {
                        let world_matches = active_world
                            .as_ref()
                            .and_then(Weak::upgrade)
                            .zip(bot.aux.inspect.live_world.as_ref())
                            .is_some_and(|(active, live)| Arc::ptr_eq(&active, live));
                        cancellation = clear_active_slot(bot);
                        discarded = publish_finished(
                            bot,
                            (request_id, generation),
                            world_matches,
                            terminal,
                        );
                        drive = true;
                    }
                }
            } else if let InspectPollAttempt::Finished { terminal } = attempt {
                discarded = terminal;
            }
        } else if let InspectPollAttempt::Finished { terminal } = attempt {
            discarded = terminal;
        }
    }
    (cancellation, discarded, drive)
}

/// Clears the bot's active job slot and returns the cancellation it held.
fn clear_active_slot(bot: &mut NavBot) -> Option<WorkCancellation<InspectWorkFamily>> {
    bot.aux.inspect.active_ticket = None;
    bot.aux.inspect.active_world = None;
    bot.aux.inspect.active_generation = None;
    bot.aux.inspect.running_id = 0;
    bot.aux.inspect.executing = bot.aux.inspect.submitting;
    bot.aux.inspect.cancellation.take()
}

/// Publishes a finished attempt for the current generation, or returns the
/// terminal that must be discarded.
fn publish_finished(
    bot: &mut NavBot,
    (request_id, generation): (u64, u64),
    world_matches: bool,
    mut terminal: Option<InspectTerminal>,
) -> Option<InspectTerminal> {
    if bot.aux.inspect.generation != generation {
        return terminal;
    }
    let mut discarded = None;
    if !world_matches {
        discarded = terminal.take();
        terminal = Some(InspectTerminal::refusal(request_id, generation, "stale"));
    } else if terminal.is_none() {
        terminal = Some(InspectTerminal::refusal(request_id, generation, "stale"));
    }
    if let Some(terminal) = terminal.take() {
        bot.aux.inspect.publish(terminal);
    }
    discarded
}

pub(super) fn refuse_locked(bot: &mut NavBot, request_id: u64, reason: &'static str) {
    if request_id != 0 {
        bot.aux.inspect.accepted_id = request_id;
    }
    bot.aux.inspect.publish(InspectTerminal::refusal(
        request_id,
        bot.aux.inspect.generation,
        reason,
    ));
}

pub(in crate::script_runtime) fn reset_inspect(bot: &mut NavBot) {
    let submitting = bot.aux.inspect.submitting;
    let cancellation = bot.aux.inspect.cancellation.take();
    bot.aux.inspect.generation = bot.aux.inspect.generation.saturating_add(1);
    bot.aux.inspect.pending = None;
    bot.aux.inspect.pending_id = 0;
    bot.aux.inspect.active_ticket = None;
    bot.aux.inspect.active_world = None;
    bot.aux.inspect.live_world = None;
    bot.aux.inspect.active_generation = None;
    bot.aux.inspect.polling = false;
    bot.aux.inspect.running_id = 0;
    bot.aux.inspect.clear_published();
    bot.aux.inspect.submitting = submitting;
    if !submitting {
        bot.aux.inspect.submitting_id = 0;
    }
    bot.aux.inspect.executing = submitting;
    drop(cancellation);
}
