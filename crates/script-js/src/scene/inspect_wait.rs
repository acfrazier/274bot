//! Isolate-owned matching for inspect-route waiters.
//!
//! The host publishes a 2-deep inspect ring plus membership and explicit
//! accept/replace ids. This module has no running/pending index. Begin never
//! stales an existing waiter. Membership-stale requires positive host evidence
//! that *that* request was replaced (`replaced_id` / `replaced_prev_id`). A
//! later unrelated snapshot is not acknowledgment of a queued-but-not-drained
//! request.
//!
//! Token identity lives here: `inspectBegin` registers a waiter and the
//! canonical preview arguments. A public `inspect-route` reaches the host
//! only after this module authorizes the token. Invented or stale ids never
//! consume host jobs. `request_id` 0 is snapshot-only (no waiter). Typed
//! `InspectAck` is isolate-generated after apply; it is never taken from
//! `api.request`. Host `!can_admit` for a registered token posts that
//! identity in `refused_id{,_2,_3}` without touching the ring. Last-seen
//! `unobserved` may local-stale begin/authorize; it is not a reservation.

use crate::compat::walk::avoid_refusal;
use crate::scene::task_clock::InstantTaskClock;
use crate::scene::walk_wait;
use crate::wire::{InspectHop as InspectHopTable, Snapshot};
use script::interact::{InspectAvoidWire, InteractReq};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::VecDeque;

const UNSETTLED_MAX: usize = 3;
const SETTLED_MAX: usize = 2;

thread_local! {
    static SLOT: RefCell<InspectSlot> = const { RefCell::new(InspectSlot::new()) };
}

#[derive(Clone, Debug, PartialEq)]
struct InspectHop {
    kind: String,
    loc_id: i32,
    loc_name: String,
    action: String,
    option: i32,
    from_x: i32,
    from_z: i32,
    from_level: i32,
    to_x: i32,
    to_z: i32,
    to_level: i32,
    ticks: i32,
}

#[derive(Clone, Debug, PartialEq)]
struct Terminal {
    ok: bool,
    reason: String,
    bank_planned: bool,
    ticks: f64,
    hops: Vec<InspectHop>,
    request_id: u64,
    terminal: Option<(i32, i32, i32)>,
}

impl Terminal {
    fn stale() -> Self {
        Self {
            ok: false,
            reason: "stale".into(),
            bank_planned: false,
            ticks: 0.0,
            hops: Vec::new(),
            request_id: 0,
            terminal: None,
        }
    }

    fn invalid_args() -> Self {
        Self {
            ok: false,
            reason: "invalid-args".into(),
            bank_planned: false,
            ticks: 0.0,
            hops: Vec::new(),
            request_id: 0,
            terminal: None,
        }
    }

    fn waiter_timeout() -> Self {
        Self {
            ok: false,
            reason: "waiter-timeout".into(),
            bank_planned: false,
            ticks: 0.0,
            hops: Vec::new(),
            request_id: 0,
            terminal: None,
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "ok": self.ok,
            "reason": self.reason,
            "bankPlanned": self.bank_planned,
            "ticks": self.ticks,
            "request_id": self.request_id,
            "terminal": self.terminal.map(|(x, z, level)| json!({ "x": x, "z": z, "level": level })),
            "hops": self.hops.iter().map(|h| json!({
                "kind": h.kind,
                "locId": h.loc_id,
                "locName": h.loc_name,
                "action": h.action,
                "option": h.option,
                "from": { "x": h.from_x, "z": h.from_z, "level": h.from_level },
                "to": { "x": h.to_x, "z": h.to_z, "level": h.to_level },
                "ticks": h.ticks,
            })).collect::<Vec<_>>(),
        })
    }
}

#[derive(Clone, Copy, Default)]
struct HostInspect {
    latest_seq: u64,
    latest_id: u64,
    latest_generation: u64,
    prev_seq: u64,
    prev_id: u64,
    prev_generation: u64,
    #[expect(
        dead_code,
        reason = "snapshot mirror of the running inspect id; tracked but not yet gated"
    )]
    running_id: u64,
    #[expect(
        dead_code,
        reason = "snapshot mirror of the pending inspect id; tracked but not yet gated"
    )]
    pending_id: u64,
    #[expect(
        dead_code,
        reason = "snapshot mirror of the accepted inspect id; tracked but not yet gated"
    )]
    accepted_id: u64,
    replaced_id: u64,
    replaced_prev_id: u64,
    refused_id: u64,
    refused_id_2: u64,
    refused_id_3: u64,
    unobserved: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RouteSpec {
    from: (i32, i32, i32),
    to: (i32, i32, i32),
    allow_teleports: bool,
    allow_wilderness: bool,
    allow_bank_fetch: bool,
    avoid: Vec<InspectAvoidWire>,
    cross: Vec<String>,
    max_expansions: Option<u64>,
}

impl RouteSpec {
    fn from_begin(input: &Value) -> Self {
        let opts = input.get("opts").unwrap_or(&Value::Null);
        let from = input.get("from").or_else(|| opts.get("from"));
        let to = input.get("to").or_else(|| opts.get("to"));
        let avoid = input
            .get("avoid")
            .or_else(|| opts.get("avoid"))
            .or_else(|| opts.get("avoidZones"));
        let cross = input
            .get("cross")
            .or_else(|| opts.get("cross"))
            .or_else(|| opts.get("crossZones"))
            .or_else(|| opts.get("cross_zones"));
        let max_expansions = input
            .get("max_expansions")
            .or_else(|| input.get("maxExpansions"))
            .or_else(|| opts.get("maxExpansions"));
        Self {
            from: tile_xyz(from),
            to: tile_xyz(to),
            allow_teleports: json_bool(
                input
                    .get("allow_teleports")
                    .or_else(|| opts.get("allow_teleports"))
                    .or_else(|| opts.get("useTeleportCatalog"))
                    .or_else(|| opts.get("policy").and_then(|p| p.get("useTeleports"))),
            ),
            allow_wilderness: json_bool(
                input
                    .get("allow_wilderness")
                    .or_else(|| opts.get("allow_wilderness")),
            ),
            allow_bank_fetch: json_bool(
                input
                    .get("allow_bank_fetch")
                    .or_else(|| opts.get("allow_bank_fetch")),
            ),
            avoid: avoid_spec(avoid),
            cross: cross_spec(cross),
            max_expansions: max_expansions.and_then(Value::as_u64),
        }
    }
    fn from_route(req: &InteractReq) -> Option<Self> {
        let InteractReq::InspectRoute {
            x,
            z,
            level,
            from_x,
            from_z,
            from_level,
            allow_teleports,
            allow_wilderness,
            allow_bank_fetch,
            avoid,
            cross,
            max_expansions,
            ..
        } = req
        else {
            return None;
        };
        Some(Self {
            from: (*from_x, *from_z, *from_level),
            to: (*x, *z, *level),
            allow_teleports: *allow_teleports,
            allow_wilderness: *allow_wilderness,
            allow_bank_fetch: *allow_bank_fetch,
            avoid: avoid.clone(),
            cross: cross.clone(),
            max_expansions: *max_expansions,
        })
    }
}

struct Waiter {
    token: u64,
    seq_at_begin: u64,
    clock: InstantTaskClock,
    terminal: Option<Terminal>,
    spec: RouteSpec,
    queued: bool,
}

struct PendingAck {
    seq: u64,
    generation: u64,
}

struct InspectSlot {
    host: HostInspect,
    applied_seq: u64,
    pending_ack: Option<PendingAck>,
    paused: bool,
    held: bool,
    unsettled: Vec<Waiter>,
    settled: VecDeque<Waiter>,
}

impl InspectSlot {
    const fn new() -> Self {
        Self {
            host: HostInspect {
                latest_seq: 0,
                latest_id: 0,
                latest_generation: 0,
                prev_seq: 0,
                prev_id: 0,
                prev_generation: 0,
                running_id: 0,
                pending_id: 0,
                accepted_id: 0,
                replaced_id: 0,
                replaced_prev_id: 0,
                refused_id: 0,
                refused_id_2: 0,
                refused_id_3: 0,
                unobserved: 0,
            },
            applied_seq: 0,
            pending_ack: None,
            paused: false,
            held: false,
            unsettled: Vec::new(),
            settled: VecDeque::new(),
        }
    }

    fn reset(&mut self) {
        *self = Self::new();
    }

    fn set_freeze(&mut self, paused: bool, held: bool) {
        self.paused = paused;
        self.held = held;
        for waiter in &mut self.unsettled {
            waiter.clock.set_freeze(paused, held);
        }
    }

    fn push_settled(&mut self, waiter: Waiter) {
        if self.settled.len() == SETTLED_MAX {
            self.settled.pop_front();
        }
        self.settled.push_back(waiter);
    }

    fn observe(&mut self, snap: &Snapshot<'_>) {
        let before = self.applied_seq;
        self.host = HostInspect {
            latest_seq: snap.route_inspect_seq(),
            latest_id: snap.route_inspect_request_id(),
            latest_generation: snap.route_inspect_generation(),
            prev_seq: snap.route_inspect_prev_seq(),
            prev_id: snap.route_inspect_prev_request_id(),
            prev_generation: snap.route_inspect_prev_generation(),
            running_id: snap.route_inspect_running_id(),
            pending_id: snap.route_inspect_pending_id(),
            accepted_id: snap.route_inspect_accepted_id(),
            replaced_id: snap.route_inspect_replaced_id(),
            replaced_prev_id: snap.route_inspect_replaced_prev_id(),
            refused_id: snap.route_inspect_refused_id(),
            refused_id_2: snap.route_inspect_refused_id_2(),
            refused_id_3: snap.route_inspect_refused_id_3(),
            unobserved: snap.route_inspect_unobserved(),
        };
        if self.host.latest_seq != 0 {
            self.applied_seq = self.applied_seq.max(self.host.latest_seq);
        }
        if self.host.prev_seq != 0 {
            self.applied_seq = self.applied_seq.max(self.host.prev_seq);
        }
        if self.applied_seq > before {
            let generation = if self.host.latest_seq != 0 {
                self.host.latest_generation
            } else {
                self.host.prev_generation
            };
            self.pending_ack = Some(PendingAck {
                seq: self.applied_seq,
                generation,
            });
        }
        self.apply_published(snap);
        self.apply_replaced();
        self.apply_refused();
    }

    fn apply_published(&mut self, snap: &Snapshot<'_>) {
        let latest = published_terminal(snap, false);
        let prev = published_terminal(snap, true);
        let mut i = 0;
        while i < self.unsettled.len() {
            let seq_at_begin = self.unsettled[i].seq_at_begin;
            let token = self.unsettled[i].token;
            let matched = [latest.as_ref(), prev.as_ref()]
                .into_iter()
                .flatten()
                .find(|term| {
                    term.request_id == token
                        && term.request_id != 0
                        && published_seq_for(snap, term.request_id) != 0
                        && published_seq_for(snap, term.request_id) != seq_at_begin
                })
                .cloned();
            if let Some(term) = matched {
                let mut waiter = self.unsettled.remove(i);
                waiter.terminal = Some(term);
                self.push_settled(waiter);
            } else {
                i += 1;
            }
        }
    }

    fn apply_replaced(&mut self) {
        let replaced = [self.host.replaced_id, self.host.replaced_prev_id];
        self.settle_matching(&replaced);
    }

    fn apply_refused(&mut self) {
        let refused = [
            self.host.refused_id,
            self.host.refused_id_2,
            self.host.refused_id_3,
        ];
        self.settle_matching(&refused);
    }

    fn settle_matching(&mut self, ids: &[u64]) {
        let mut i = 0;
        while i < self.unsettled.len() {
            let token = self.unsettled[i].token;
            if token != 0 && ids.contains(&token) {
                let mut waiter = self.unsettled.remove(i);
                waiter.terminal = Some(Terminal {
                    request_id: token,
                    ..Terminal::stale()
                });
                self.push_settled(waiter);
            } else {
                i += 1;
            }
        }
    }

    fn settle_stale_now(&mut self, spec: RouteSpec) -> u64 {
        let token = self.alloc();
        self.push_settled(Waiter {
            token,
            seq_at_begin: self.host.latest_seq,
            clock: InstantTaskClock::new(),
            terminal: Some(Terminal {
                request_id: token,
                ..Terminal::stale()
            }),
            spec,
            queued: false,
        });
        token
    }

    fn begin(&mut self, input: &Value) -> u64 {
        let spec = RouteSpec::from_begin(input);
        if begin_invalid(input) {
            let token = self.alloc();
            self.push_settled(Waiter {
                token,
                seq_at_begin: self.host.latest_seq,
                clock: InstantTaskClock::new(),
                terminal: Some(Terminal {
                    request_id: token,
                    ..Terminal::invalid_args()
                }),
                spec,
                queued: false,
            });
            return token;
        }
        if self.unsettled.len() >= UNSETTLED_MAX {
            return self.settle_stale_now(spec);
        }
        // Last-seen host fullness. Not a reservation: authorize can still
        // race a later host drain, which then posts refused_id.
        if self.host.unobserved >= UNSETTLED_MAX as u64 {
            return self.settle_stale_now(spec);
        }
        let token = self.alloc();
        let mut clock = InstantTaskClock::new();
        clock.set_freeze(self.paused, self.held);
        if let Some(ms) = input.get("timeout_ms").and_then(Value::as_u64) {
            clock.arm(ms);
        }
        self.unsettled.push(Waiter {
            token,
            seq_at_begin: self.host.latest_seq,
            clock,
            terminal: None,
            spec,
            queued: false,
        });
        token
    }

    fn settle_invalid(&mut self, token: u64) {
        if let Some(pos) = self.unsettled.iter().position(|w| w.token == token) {
            let mut waiter = self.unsettled.remove(pos);
            waiter.terminal = Some(Terminal {
                request_id: token,
                ..Terminal::invalid_args()
            });
            self.push_settled(waiter);
        }
    }

    fn authorize_route(&mut self, req: &InteractReq) -> bool {
        let InteractReq::InspectRoute { request_id, .. } = req else {
            return true;
        };
        if route_args_invalid(req) {
            if *request_id == 0 {
                return true;
            }
            if self.unsettled.iter().any(|w| w.token == *request_id) {
                self.settle_invalid(*request_id);
            }
            return false;
        }
        if *request_id == 0 {
            return true;
        }
        let Some(spec) = RouteSpec::from_route(req) else {
            return false;
        };
        let Some(pos) = self.unsettled.iter().position(|w| w.token == *request_id) else {
            return false;
        };
        if self.unsettled[pos].queued {
            return false;
        }
        if self.unsettled[pos].spec != spec {
            self.settle_invalid(*request_id);
            return false;
        }
        if self.host.unobserved >= UNSETTLED_MAX as u64 {
            self.settle_stale(*request_id);
            return false;
        }
        self.unsettled[pos].queued = true;
        true
    }

    fn settle_stale(&mut self, token: u64) {
        if let Some(pos) = self.unsettled.iter().position(|w| w.token == token) {
            let mut waiter = self.unsettled.remove(pos);
            waiter.terminal = Some(Terminal {
                request_id: token,
                ..Terminal::stale()
            });
            self.push_settled(waiter);
        }
    }

    fn alloc(&self) -> u64 {
        let mut avoid = self.host.latest_id;
        loop {
            let token = walk_wait::alloc_token(avoid);
            if token != 0
                && token != self.host.latest_id
                && token != self.host.prev_id
                && token != self.host.refused_id
                && token != self.host.refused_id_2
                && token != self.host.refused_id_3
            {
                return token;
            }
            avoid = token;
        }
    }

    fn find_settled(&self, token: u64) -> Option<&Waiter> {
        self.settled.iter().find(|w| w.token == token)
    }

    fn find_unsettled_mut(&mut self, token: u64) -> Option<&mut Waiter> {
        self.unsettled.iter_mut().find(|w| w.token == token)
    }

    fn force_timeout(&mut self, token: u64) {
        if let Some(pos) = self.unsettled.iter().position(|w| w.token == token) {
            let mut waiter = self.unsettled.remove(pos);
            waiter.terminal = Some(Terminal {
                request_id: token,
                ..Terminal::waiter_timeout()
            });
            self.push_settled(waiter);
        }
    }

    fn poll(&mut self, token: u64) -> bool {
        if token == 0 {
            return false;
        }
        if self.find_settled(token).is_some() {
            return true;
        }
        if let Some(pos) = self.unsettled.iter().position(|w| w.token == token) {
            if self.unsettled[pos].clock.bound_reached() {
                let mut waiter = self.unsettled.remove(pos);
                waiter.terminal = Some(Terminal {
                    request_id: token,
                    ..Terminal::waiter_timeout()
                });
                self.push_settled(waiter);
                return true;
            }
            return false;
        }
        true
    }

    fn value(&mut self, token: u64) -> Value {
        if token == 0 {
            return Value::Null;
        }
        if let Some(waiter) = self.find_settled(token) {
            return waiter
                .terminal
                .as_ref()
                .map(Terminal::to_json)
                .unwrap_or_else(|| Terminal::stale().to_json());
        }
        if self.find_unsettled_mut(token).is_some() {
            return Value::Null;
        }
        Terminal {
            request_id: token,
            ..Terminal::stale()
        }
        .to_json()
    }
}

fn published_seq_for(snap: &Snapshot<'_>, request_id: u64) -> u64 {
    if snap.route_inspect_request_id() == request_id {
        return snap.route_inspect_seq();
    }
    if snap.route_inspect_prev_request_id() == request_id {
        return snap.route_inspect_prev_seq();
    }
    0
}

fn published_terminal(snap: &Snapshot<'_>, previous: bool) -> Option<Terminal> {
    let (seq, request_id, ok, reason, bank_planned, ticks, terminal, hops) = if previous {
        (
            snap.route_inspect_prev_seq(),
            snap.route_inspect_prev_request_id(),
            snap.route_inspect_prev_ok(),
            snap.route_inspect_prev_reason(),
            snap.route_inspect_prev_bank_planned(),
            snap.route_inspect_prev_ticks(),
            snap.route_inspect_prev_terminal(),
            snap.route_inspect_prev_hops(),
        )
    } else {
        (
            snap.route_inspect_seq(),
            snap.route_inspect_request_id(),
            snap.route_inspect_ok(),
            snap.route_inspect_reason(),
            snap.route_inspect_bank_planned(),
            snap.route_inspect_ticks(),
            snap.route_inspect_terminal(),
            snap.route_inspect_hops(),
        )
    };
    if seq == 0 || request_id == 0 {
        return None;
    }
    Some(Terminal {
        ok,
        reason: reason.unwrap_or_default().to_string(),
        bank_planned,
        ticks,
        terminal: terminal.map(|tile| (tile.x(), tile.z(), tile.level())),
        hops: hops
            .into_iter()
            .flat_map(|hops| hops.iter())
            .map(|hop| hop_from_reader(&hop))
            .collect(),
        request_id,
    })
}

fn hop_from_reader(h: &InspectHopTable<'_>) -> InspectHop {
    InspectHop {
        kind: h.kind().unwrap_or_default().to_string(),
        loc_id: h.loc_id(),
        loc_name: h.loc_name().unwrap_or_default().to_string(),
        action: h.action().unwrap_or_default().to_string(),
        option: h.option(),
        from_x: h.from_x(),
        from_z: h.from_z(),
        from_level: h.from_level(),
        to_x: h.to_x(),
        to_z: h.to_z(),
        to_level: h.to_level(),
        ticks: h.ticks(),
    }
}

fn begin_invalid(input: &Value) -> bool {
    let opts = input.get("opts").unwrap_or(&Value::Null);
    if opts.get("avoidDoors").is_some() || opts.get("state").is_some() {
        return true;
    }
    if let Some(value) = input
        .get("max_expansions")
        .or_else(|| input.get("maxExpansions"))
        .or_else(|| opts.get("maxExpansions"))
    {
        if value
            .as_u64()
            .is_none_or(|limit| limit == 0 || limit > 9_007_199_254_740_991)
        {
            return true;
        }
    }
    if let Some(policy) = opts.get("policy") {
        if policy.get("distanceBeforeTeleport").is_some()
            || policy.get("allowTeleportIds").is_some()
            || policy.get("denyTeleportIds").is_some()
            || policy.get("useShips").is_some()
            || policy.get("useShortcuts").is_some()
        {
            return true;
        }
    }
    if let Some(value) = opts.get("avoidZones").or_else(|| input.get("avoid")) {
        let Ok(avoid) = serde_json::from_value::<Vec<InspectAvoidWire>>(value.clone()) else {
            return true;
        };
        if avoid_refusal(&avoid).is_some() {
            return true;
        }
    }
    if let Some(from) = input.get("from") {
        if !tile_ok(from) {
            return true;
        }
    }
    if let Some(to) = input.get("to") {
        if !tile_ok(to) {
            return true;
        }
    }
    false
}

fn tile_ok(tile: &Value) -> bool {
    let level = json_i32(tile.get("level"));
    (0..=3).contains(&level)
}

fn json_i32(value: Option<&Value>) -> i32 {
    value
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
        .unwrap_or(0)
}

fn json_u64(value: Option<&Value>) -> u64 {
    value
        .and_then(Value::as_u64)
        .or_else(|| {
            value
                .and_then(Value::as_i64)
                .and_then(|n| u64::try_from(n).ok())
        })
        .unwrap_or(0)
}

fn json_bool(value: Option<&Value>) -> bool {
    value.and_then(Value::as_bool).unwrap_or(false)
}

fn tile_xyz(tile: Option<&Value>) -> (i32, i32, i32) {
    let Some(tile) = tile else {
        return (0, 0, 0);
    };
    (
        json_i32(tile.get("x")),
        json_i32(tile.get("z")),
        json_i32(tile.get("level")),
    )
}

fn avoid_spec(value: Option<&Value>) -> Vec<InspectAvoidWire> {
    value
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_default()
}

fn cross_spec(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_default()
}

fn route_args_invalid(req: &InteractReq) -> bool {
    let InteractReq::InspectRoute {
        level,
        from_level,
        avoid,
        cross,
        max_expansions,
        ..
    } = req
    else {
        return false;
    };
    !(0..=3).contains(from_level)
        || !(0..=3).contains(level)
        || avoid_refusal(avoid).is_some()
        || cross.len() > 8
        || max_expansions.is_some_and(|limit| limit == 0 || limit > 9_007_199_254_740_991)
}

/// Drop JS-forged `inspect-ack` and unauthorized `inspect-route` before the
/// isolate encodes the host FlatBuffer. Snapshot-only `request_id` 0 is
/// forwarded after the same argument checks; invented tokens never leave.
pub(crate) fn filter_public_inspect_wire<T>(
    reqs: &mut Vec<T>,
    request: impl for<'a> Fn(&'a T) -> &'a InteractReq,
) {
    SLOT.with(|slot| {
        let mut slot = slot.borrow_mut();
        reqs.retain(|row| match request(row) {
            InteractReq::InspectAck { .. } => false,
            req @ InteractReq::InspectRoute { .. } => slot.authorize_route(req),
            _ => true,
        });
    });
}

pub(crate) fn on_snapshot(snap: &Snapshot<'_>) {
    SLOT.with(|slot| slot.borrow_mut().observe(snap));
}

/// Consume-ack for the isolate snapshot path. `None` when applied_seq did
/// not advance. Separate from producer acceptance: posting a snapshot is
/// not this acknowledgment.
pub(crate) fn take_pending_ack() -> Option<(u64, u64)> {
    SLOT.with(|slot| {
        slot.borrow_mut()
            .pending_ack
            .take()
            .map(|ack| (ack.seq, ack.generation))
    })
}

pub(crate) fn on_reset() {
    SLOT.with(|slot| slot.borrow_mut().reset());
}

pub(crate) fn on_pause() {
    SLOT.with(|slot| {
        let held = slot.borrow().held;
        slot.borrow_mut().set_freeze(true, held);
    });
}

pub(crate) fn on_resume() {
    SLOT.with(|slot| {
        let held = slot.borrow().held;
        slot.borrow_mut().set_freeze(false, held);
    });
}

pub(crate) fn on_hold(held: bool) {
    SLOT.with(|slot| {
        let paused = slot.borrow().paused;
        slot.borrow_mut().set_freeze(paused, held);
    });
}

pub(crate) fn dispatch(input: &Value) -> Value {
    let op = input.get("op").and_then(Value::as_str).unwrap_or("");
    SLOT.with(|slot| {
        let mut slot = slot.borrow_mut();
        match op {
            "begin" => json!(slot.begin(input)),
            "settled" => json!(slot.poll(json_u64(input.get("token")))),
            "value" => {
                let token = json_u64(input.get("token"));
                if input.get("timed_out").and_then(Value::as_bool) == Some(true) {
                    slot.force_timeout(token);
                }
                slot.value(token)
            }
            "ack_seq" => json!(slot.applied_seq),
            _ => Value::Null,
        }
    })
}
