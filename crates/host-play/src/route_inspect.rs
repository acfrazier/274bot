//! Cooperative route inspection. One accepted WorkAdmission job plus one
//! bounded latest owner demand per profile. Pause does not cancel inspection,
//! and inspection results never arm Traveller.

#[path = "route_inspect/capture.rs"]
mod capture;
#[path = "route_inspect/error.rs"]
mod error;
#[path = "route_inspect/job.rs"]
mod job;
#[path = "route_inspect/job_search.rs"]
mod job_search;
#[path = "route_inspect/nav.rs"]
mod nav;
#[path = "route_inspect/poll.rs"]
mod poll;
#[path = "route_inspect/queue.rs"]
mod queue;
#[path = "route_inspect/search.rs"]
mod search;
#[path = "route_inspect/step.rs"]
mod step;
#[path = "route_inspect/submission.rs"]
mod submission;
#[path = "route_inspect/terminal.rs"]
mod terminal;

pub(crate) use nav::InspectNav;
#[cfg(any(feature = "js", feature = "luau"))]
pub(crate) use nav::PostedInspect;
pub(super) use poll::{poll_inspection, reset_inspect};
pub(super) use queue::{queue_inspect_shared, InspectOwners, InspectRequest};
#[cfg(any(feature = "js", feature = "luau"))]
pub(super) use terminal::{hop_inputs, terminal_to_input};

use crate::script_runtime::route_inspect::capture::add_bytes;
use api::identity::WorkIdentity;
use api::obj_names::ObjNames;
use api::work::{InputRevision, WorkTicket};
use client_adapter::config::Cache;
use script::work_admission::cancellation::WorkCancellation;
use script::work_admission::WorkService;
use std::sync::Arc;

#[cfg(test)]
std::thread_local! {
    static INSPECTION_WORK_SERVICE_OVERRIDE: std::cell::RefCell<
        Option<Arc<parking_lot::Mutex<WorkService>>>,
    > = const { std::cell::RefCell::new(None) };
}

#[inline]
fn inspection_work_service(
) -> Result<Arc<parking_lot::Mutex<WorkService>>, script::work_admission::WorkStartError> {
    #[cfg(test)]
    if let Some(service) = INSPECTION_WORK_SERVICE_OVERRIDE.with(|service| service.borrow().clone())
    {
        return Ok(service);
    }
    WorkService::shared()
}

pub(super) const MAX_AVOID: usize = 16;
const MAX_INSPECT_CHARGE: usize = 192 * 1024 * 1024;
/// Isolate unsettled-waiter cap. Host published storage plus admission
/// equal this bound: RING(2)+HELD(1)=3. Registered overflow posts a
/// refuse identity; it does not accept a fourth terminal.
const RING: usize = 2;
const HELD: usize = 1;
const CAPACITY: usize = RING + HELD;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct InspectHopView<'a> {
    pub kind: &'a str,
    pub loc_id: i32,
    pub loc_name: &'a str,
    pub action: &'a str,
    pub option: i32,
    pub from_x: i32,
    pub from_z: i32,
    pub from_level: i32,
    pub to_x: i32,
    pub to_z: i32,
    pub to_level: i32,
    pub ticks: i32,
}

pub(crate) struct InspectStored {
    ok: bool,
    reason: InspectMessage,
    bank_planned: bool,
    ticks: f64,
    route: Option<nav_planner::contract::RoutePlanLease>,
    cache: Option<Arc<Cache>>,
    obj_names: Option<Arc<ObjNames>>,
}
impl std::fmt::Debug for InspectStored {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InspectStored")
            .field("ok", &self.ok)
            .field("reason", &self.reason)
            .field("bank_planned", &self.bank_planned)
            .field("ticks", &self.ticks)
            .field("route", &self.route)
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
enum InspectMessage {
    Static(&'static str),
    Owned(String),
}

struct InspectJobOutput {
    request_id: u64,
    generation: u64,
    revision: InputRevision,
    ok: bool,
    reason: InspectMessage,
    bank_planned: bool,
    ticks: f64,
    route: Option<nav_planner::router::CompactRoute>,
    lease: Option<nav_planner::contract::NavLease>,
    cache: Option<Arc<Cache>>,
    obj_names: Option<Arc<ObjNames>>,
}
impl InspectJobOutput {
    fn cancelled(request_id: u64, generation: u64, revision: InputRevision) -> Self {
        Self {
            request_id,
            generation,
            revision,
            ok: false,
            reason: InspectMessage::Static(""),
            bank_planned: false,
            ticks: 0.0,
            route: None,
            lease: None,
            cache: None,
            obj_names: None,
        }
    }

    fn retained_heap_bytes(&self) -> Option<usize> {
        let mut bytes = 0;
        if let InspectMessage::Owned(reason) = &self.reason {
            add_bytes(&mut bytes, reason.capacity())?;
        }
        if let Some(route) = &self.route {
            add_bytes(&mut bytes, route.try_retained_bytes()?)?;
        }
        Some(bytes)
    }
}
struct InspectWorkFamily;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct InspectTicketRef {
    identity: WorkIdentity,
    revision: InputRevision,
}

impl InspectTicketRef {
    fn new(ticket: WorkTicket<InspectWorkFamily>) -> Self {
        Self {
            identity: ticket.identity(),
            revision: ticket.revision(),
        }
    }

    fn ticket(self) -> WorkTicket<InspectWorkFamily> {
        WorkTicket::new(self.identity, self.revision)
    }
}

const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    let _ = assert_send_sync::<WorkCancellation<InspectWorkFamily>>;
};
