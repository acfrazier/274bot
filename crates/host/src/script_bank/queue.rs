//! Bank admission entry points: the scoped native, service and walk calls
//! that gate one frame's bank pick and hand it to the admission pipeline in
//! `queue_admission`, plus the service receipt and route-cost helpers the
//! settlement and job sides reuse.

use std::collections::HashMap;
use std::sync::Arc;

use crate::admission::{self, Admission};
use api::identity::Scope;
use api::named_banks::BankPreferences;
use api::snapshot::{GameSnapshot, WorldTile};
use nav_planner::router::FindOptions;
use nav_planner::world::NavWorld;
use nav_planner::WorldState;
use script::native::WalkAllow;
use script::native_bank::ServicePickOutcome;

use super::queue_admission::queue_bank;
use super::request::BankQueue;
use super::result::PickResult;
use super::state::{
    HostPickReceipt, NativeBankPickInput, NativeServicePickContext, NativeServicePickInput,
};

/// The slot one bank admission runs for: its navigation owner and this
/// frame's gating facts.
#[derive(Clone, Copy)]
pub(crate) struct BankSlot<'a> {
    pub(crate) navs: &'a Arc<crate::SharedMutex<HashMap<String, crate::NavBot>>>,
    pub(crate) name: &'a str,
    pub(crate) scope: Scope,
    pub(crate) world: &'a Option<Arc<NavWorld>>,
    pub(crate) state: Option<&'a Arc<WorldState>>,
    pub(crate) snapshot: &'a GameSnapshot,
    pub(crate) selected: Option<&'a api::game_data::SelectedGameData>,
}

pub(crate) fn service_pick_receipt(
    service: &NativeServicePickContext,
    result: &PickResult,
) -> Option<HostPickReceipt> {
    service.authority.live().then(|| {
        HostPickReceipt::Service(
            service.authority.clone(),
            service.evidence,
            result
                .service_outcome
                .clone()
                .unwrap_or(ServicePickOutcome::NotSettled),
        )
    })
}

pub(crate) fn service_first_route_error(
    error: nav_planner::router::RouteError,
) -> Option<ServicePickOutcome> {
    match error {
        nav_planner::router::RouteError::NoPath => None,
        nav_planner::router::RouteError::BudgetExhausted => {
            Some(ServicePickOutcome::BudgetExhausted)
        }
    }
}

/// The route's cost in half ticks. The router charges half a tick for a run
/// step and whole ticks for a transport, so the sum is a whole count of half
/// ticks and `ceil` only guards the float conversion (nav-planner `router.rs`
/// module doc, checked on the real pack by `every_transport_cost_is_whole_half_ticks`).
pub(crate) fn service_route_cost(
    route: &nav_planner::router::CompactRoute,
) -> Option<api::service_pick::RouteCost> {
    route_cost_from_ticks(route.ticks())
}

fn route_cost_from_ticks(ticks: f64) -> Option<api::service_pick::RouteCost> {
    let half_ticks = ticks * 2.0;
    if !half_ticks.is_finite() || !(0.0..=f64::from(u32::MAX)).contains(&half_ticks) {
        return None;
    }
    Some(api::service_pick::RouteCost::from_half_ticks(
        half_ticks.ceil() as u32,
    ))
}

pub(crate) fn queue_native_bank_pick_scoped(
    slot: BankSlot<'_>,
    input: NativeBankPickInput,
    session_permissions: Option<script::native::WalkPermissions>,
) {
    let BankSlot { navs, name, .. } = slot;
    let from = input.request.from;
    let preferences = input.request.preferences;
    let request_id = input.authority.request_id().get();
    let prereq_allow = crate::walk_permissions::native_prereq_allow(
        navs,
        name,
        input.request.options,
        session_permissions,
    );
    let (opts, decision) = crate::walk_permissions::native_admission(
        navs,
        name,
        script::native::WalkOptions {
            allow_teleports: script::native::WalkBit::Forbid,
            ..input.request.options
        },
        session_permissions,
        nav_planner::zones::ZoneExempt::NONE,
    );
    let (condition, off_debt, compat_v1) = navs
        .lock()
        .expect("navigation state mutex is not poisoned")
        .get(name)
        .map_or((None, false, false), |bot| {
            (
                bot.guard.condition.current().copied(),
                bot.guard.walk_guard_off.is_some(),
                bot.compat_v1,
            )
        });
    let mut allow = WalkAllow::default();
    allow.food = crate::walk_permissions::walk_may_eat(
        decision,
        crate::walk_permissions::FoodGate {
            allow_food: allow.food,
            compat_v1,
        },
    );
    let admission = Admission::from_decision(
        decision,
        allow,
        admission::capture_excluding(
            slot.snapshot,
            admission::CaptureFlags {
                map_members: slot.state.is_some_and(|state| state.map_members),
                off_debt,
            },
            condition.as_ref(),
            slot.world.as_deref(),
            input.authority.protected_items().unwrap_or(&[]),
        ),
        0,
        compat_v1,
    );
    queue_bank(
        slot,
        BankQueue {
            from,
            opts,
            admission: Some(admission),
            request_id,
            preferences,
            fishing_base: None,
            walking: false,
        },
        Some(input),
        Some(prereq_allow),
        None,
    );
}

pub(crate) fn queue_native_service_pick_scoped(slot: BankSlot<'_>, input: NativeServicePickInput) {
    let BankSlot { navs, name, .. } = slot;
    if !input.authority.live() {
        return;
    }
    let from = input.request.from;
    let request_id = input.authority.request_id().get();
    let session_permissions = input.session_permissions;
    let mut options = crate::walk_permissions::native_admission(
        navs,
        name,
        script::native::WalkOptions {
            allow_teleports: script::native::WalkBit::Forbid,
            ..input.request.options
        },
        session_permissions,
        nav_planner::zones::ZoneExempt::NONE,
    )
    .0;
    options.allow_teleports = false;
    options.allow_bank_fetch = false;
    options.prefer_target_order = input.request.prefer_order;
    queue_bank(
        slot,
        BankQueue {
            from,
            opts: options,
            admission: None,
            request_id,
            preferences: BankPreferences::default(),
            fishing_base: None,
            walking: false,
        },
        None,
        None,
        Some(input),
    );
}

/// The raw native bank walk uses the slot's observed bank eligibility.
pub(crate) fn queue_bank_walk_scoped(
    slot: BankSlot<'_>,
    from: WorldTile,
    fishing_base: Option<i32>,
) -> bool {
    queue_bank(
        slot,
        BankQueue {
            from,
            opts: FindOptions::default(),
            admission: None,
            request_id: 0,
            preferences: BankPreferences::default(),
            fishing_base,
            walking: true,
        },
        None,
        None,
        None,
    )
}
