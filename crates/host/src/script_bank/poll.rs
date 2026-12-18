//! Polling for bank picks: drain cancellations, expire deadlines, submit
//! pending work and consume terminal results.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use api::work::WorkTicket;
use nav_planner::producer::OwnerResultLedger;
use script::work_admission::WorkService;

use super::queue_submission::{
    drain_bank_pick_cancellation, drain_bank_pick_retired_owner,
    submit_pending_bank_pick_with_service,
};
use super::settlement::{
    consume_completed_bank_pick, consume_failed_bank_pick, expire_bank_pick_deadline,
    publish_pending_inline, retire_active_bank_pick, BankPickTerminal, CompletedPick, PickIdentity,
};
use super::spec::{BankPickSpec, BankPickTicketRef};
use super::state::BankPickJob;
use script::native::snapshot_source::BankSelectionInput;

pub(crate) fn poll_bank_pick(
    navs: &Arc<crate::SharedMutex<HashMap<String, crate::NavBot>>>,
    name: &str,
    now: Instant,
) -> BankSelectionInput {
    let shared = WorkService::shared().ok();
    poll_bank_pick_inner(navs, name, now, shared.as_ref())
}

fn poll_bank_pick_inner(
    navs: &Arc<crate::SharedMutex<HashMap<String, crate::NavBot>>>,
    name: &str,
    now: Instant,
    shared: Option<&Arc<parking_lot::Mutex<WorkService>>>,
) -> BankSelectionInput {
    drain_bank_pick_cancellation(navs, name);
    drain_bank_pick_retired_owner(navs, name);
    expire_bank_pick_deadline(navs, name, now);
    drain_bank_pick_cancellation(navs, name);
    let scope = navs
        .lock()
        .expect("navigation state mutex is not poisoned")
        .get(name)
        .and_then(|bot| bot.aux.bank_pick.current.as_ref())
        .map(|active| active.scope);
    if let (Some(scope), Some(shared)) = (scope, shared) {
        let _ = submit_pending_bank_pick_with_service(navs, name, scope, false, shared);
    }
    drain_bank_pick_cancellation(navs, name);
    publish_pending_inline(navs, name);
    let active = navs
        .lock()
        .expect("navigation state mutex is not poisoned")
        .get(name)
        .and_then(|bot| bot.aux.bank_pick.current.as_ref())
        .map(|active| {
            (
                active.scope,
                active.job.clone(),
                active.ticket.map(BankPickTicketRef::ticket),
            )
        });
    if let (Some((scope, job, Some(ticket))), Some(shared)) = (active, shared) {
        consume_terminal(navs, name, scope, job, ticket, shared);
    }
    navs.lock()
        .expect("navigation state mutex is not poisoned")
        .get(name)
        .map_or_else(BankSelectionInput::default, |bot| bot.aux.bank_pick.posted)
}

fn consume_terminal(
    navs: &Arc<crate::SharedMutex<HashMap<String, crate::NavBot>>>,
    name: &str,
    scope: api::identity::Scope,
    job: BankPickJob,
    ticket: WorkTicket<BankPickSpec>,
    shared: &Arc<parking_lot::Mutex<WorkService>>,
) {
    let identity = PickIdentity {
        scope,
        generation: job.generation,
        request_id: job.request.request_id,
        ticket,
    };
    match super::settlement::bank_pick_terminal(ticket, shared) {
        Some(BankPickTerminal::Pending) | None => {}
        Some(BankPickTerminal::Completed(bytes)) => {
            consume_completed_bank_pick(
                navs,
                name,
                scope,
                CompletedPick { job, ticket, bytes },
                shared,
                OwnerResultLedger::shared(),
            );
        }
        Some(BankPickTerminal::Failed | BankPickTerminal::Cancelled) => {
            consume_failed_bank_pick(
                navs,
                name,
                identity,
                job,
                shared,
                OwnerResultLedger::shared(),
            );
        }
        Some(BankPickTerminal::InvalidResultSize) => {
            if retire_active_bank_pick(navs, name, &identity) {
                api::host_log!(
                    api::hostlog::Category::NavEvent,
                    api::hostlog::Level::Error,
                    slot = name,
                    "bank pick result exceeds its per-result bound or overflows size accounting"
                );
            }
        }
        Some(BankPickTerminal::LedgerError(error)) => {
            api::host_log!(
                api::hostlog::Category::NavEvent,
                api::hostlog::Level::Warn,
                slot = name,
                "bank pick terminal was stale: {error:?}"
            );
            let _ = retire_active_bank_pick(navs, name, &identity);
        }
    }
}
