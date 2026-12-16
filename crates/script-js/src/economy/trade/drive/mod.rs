//! `driveActivePartnerTrade`: one frozen `drivePartnerTrade.ts` iteration
//! per call.
//!
//! Frozen FlaxRunner calls it from a task while `Trade.active()`; each call
//! handles the current screen once (confirm accept, the receiver's header /
//! partner / product / gate decision and accept, or the giver's offer or
//! accept) and returns, and the next call handles what follows. This module
//! ports that iteration branch for branch: the caller's callbacks run in
//! the frozen order, `setStatus` gets the frozen label or `mule: …`
//! default, and `log` gets the frozen lines. Every callback has frozen
//! synchronous-call semantics: a returned promise is used as a value, not
//! awaited, and a throw rejects the call. Their offer, my offer, the
//! partner header and the screens are read from the scene; sends reuse the
//! native trade ops. The confirm and offer accepts live in [`confirm`], the
//! receiver's decision in [`receiver`] and the giver's offer and the
//! decline in [`giver`].

mod confirm;
mod giver;
mod receiver;

use super::Decline;
use crate::economy::js::{js_number, signed, to_number, truthy};
use crate::economy::scene::Pages;
use crate::economy::{with_scene, Host, Poll};
use crate::task::Tick;
use crate::trade_screen::{CloseDriver, ScreenDriver, ScreenKind};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::VecDeque;
use std::ops::ControlFlow;

/// The caller's callbacks, by `hooks` key, in the family's `CALLBACKS`
/// order.
pub mod hook {
    pub const NAMES: usize = 0;
    pub const METRIC: usize = 1;
    pub const READY: usize = 2;
    pub const MATCH: usize = 3;
    pub const SET_STATUS: usize = 4;
    pub const LOG: usize = 5;
    pub const ON_MISSING: usize = 6;
    pub const GATE: usize = 7;
    pub const ON_COMPLETE: usize = 8;
    pub const ON_DECLINE: usize = 9;
    pub const BASELINE: usize = 10;
}

use hook::{BASELINE, LOG, METRIC, ON_COMPLETE, READY, SET_STATUS};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PartnerTradeArgs {
    #[serde(default)]
    role: Value,
    #[serde(default)]
    partners: Value,
    #[serde(default)]
    verify_giver_partner: bool,
    #[serde(default)]
    labels: Value,
}

/// The posted trade screens this iteration reads, since login.
#[derive(Clone, Copy)]
struct Screen {
    offer: bool,
    confirm: bool,
    mine_len: usize,
}

impl Screen {
    fn read(host: &dyn Host) -> Self {
        with_scene(host, |scene| Self::of(scene.since_login()))
    }

    fn of(pages: &dyn Pages) -> Self {
        let mut mine_len = 0;
        pages.for_each_trade_mine(&mut |_| {
            mine_len += 1;
            ControlFlow::Continue(())
        });
        Self {
            offer: pages.trade_offer_open().unwrap_or(false),
            confirm: pages.trade_confirm_open().unwrap_or(false),
            mine_len,
        }
    }

    fn active(self) -> bool {
        self.offer || self.confirm
    }

    fn kind(self) -> ScreenKind {
        ScreenKind::observed(crate::trade_screen::ScreenSignals {
            offer: self.offer,
            confirm: self.confirm,
        })
    }

    /// Frozen `tradeScreen()`.
    fn name(self) -> &'static str {
        self.kind().label()
    }
}

/// Frozen `Inventory.used()`: named pack rows.
fn used(host: &dyn Host) -> i32 {
    with_scene(host, |scene| used_in(scene.since_login()))
}

fn used_in(pages: &dyn Pages) -> i32 {
    let mut used = 0;
    pages.for_each_inv(&mut |row| {
        if !row.name_or_empty().is_empty() {
            used += 1;
        }
        ControlFlow::Continue(())
    });
    used
}

/// The shared inactive-screen debounce.
#[derive(Default)]
struct Stable(CloseDriver);

impl Stable {
    fn poll(&mut self, host: &mut dyn Host) -> bool {
        let kind = Screen::read(host).kind();
        self.0.poll(kind, host.clock().now())
    }
}

/// Where a metric value goes once read.
enum MetricFor {
    ConfirmBefore,
    ConfirmDelta {
        before: f64,
    },
    /// `status`: the giver's label, shown after the metric.
    AcceptBefore {
        status: Option<Value>,
    },
    AcceptAfter {
        before: f64,
    },
}

/// Why the rows are being counted.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Count {
    /// `decideReceiverOfferScreen`'s `theirProductCount`.
    Decide,
    /// `theirN` for the receiver gate.
    Gate,
}

/// The receiver's count of their matching product rows.
struct Tally {
    why: Count,
    who: String,
    next: usize,
    total: f64,
}

/// The confirm screen.
enum ConfirmState {
    Baseline,
    Accept { before: f64 },
    Wait { before: f64, driver: ScreenDriver },
    Settle { before: f64 },
}

/// The receiver's offer-screen decision.
enum ReceiverState {
    Missing,
    Counting(Tally),
    Gate,
}

/// The offer-screen accept either role ends with.
enum AcceptState {
    Click { before: f64 },
    Wait { before: f64, driver: ScreenDriver },
}

/// The giver's offer.
enum GiverState {
    Ready,
    Names,
    OfferWait { stable: Stable },
}

enum State {
    Start,
    Metric(MetricFor),
    Confirm(ConfirmState),
    Receiver(ReceiverState),
    Accept(AcceptState),
    Giver(GiverState),
    Declining {
        reason: Value,
        decline: Option<Decline>,
        begun: bool,
    },
    WaitTick,
}

/// What one advance decided.
enum Next {
    /// The state moved on; advance again (after any queued call).
    Continue,
    Wait,
    Done,
    /// A callback whose value the current state reads.
    Call(usize, Vec<Value>),
    /// The core's own failure message.
    Fail(String),
}

/// The step answer for `next`; `None` to advance again.
fn settle(next: Next) -> Option<Poll<Value>> {
    match next {
        Next::Continue => None,
        Next::Wait => Some(Tick::Wait),
        Next::Done => Some(Tick::Done(Value::Null)),
        Next::Call(hook, args) => Some(Tick::call(hook, args)),
        Next::Fail(message) => Some(Tick::error(message)),
    }
}

/// A callback's value as a boolean, else `fallback` (`v?.() ?? fallback`).
fn truthy_or(reply: Option<Value>, fallback: impl FnOnce() -> bool) -> bool {
    match reply {
        Some(value) if !value.is_null() => truthy(&value),
        _ => fallback(),
    }
}

/// One frozen `driveActivePartnerTrade` iteration.
pub struct PartnerTrade {
    receiver: bool,
    partners: Vec<String>,
    verify_giver_partner: bool,
    labels: Map<String, Value>,
    state: State,
    /// Callbacks whose result is ignored (`setStatus`, `log`, `onComplete`,
    /// `onDecline`), called in order before the state goes on.
    says: VecDeque<(usize, Value)>,
    saying: bool,
    after: Option<Next>,
    /// `opts.onComplete` was given.
    has_complete: bool,
}

/// The configured partner names (string rows only).
fn partner_names(partners: Value) -> Vec<String> {
    let Value::Array(rows) = partners else {
        return Vec::new();
    };
    rows.into_iter()
        .filter_map(|row| row.as_str().map(str::to_string))
        .collect()
}

impl PartnerTrade {
    pub fn new(args: PartnerTradeArgs) -> Self {
        Self {
            receiver: args.role.as_str() == Some("receiver"),
            partners: partner_names(args.partners),
            verify_giver_partner: args.verify_giver_partner,
            labels: match args.labels {
                Value::Object(labels) => labels,
                _ => Map::new(),
            },
            state: State::Start,
            says: VecDeque::new(),
            saying: false,
            after: None,
            has_complete: false,
        }
    }

    /// One step: queued says first, then the state, until it waits, calls
    /// a reading callback or ends. A reply to a say is ignored.
    pub fn step(&mut self, host: &mut dyn Host, reply: Option<Value>) -> Poll<Value> {
        let mut reply = if std::mem::take(&mut self.saying) {
            None
        } else {
            reply
        };
        loop {
            if let Some((hook, arg)) = self.says.pop_front() {
                self.saying = true;
                return Tick::call(hook, vec![arg]);
            }
            let next = match self.after.take() {
                Some(next) => next,
                None => self.advance(reply.take(), host),
            };
            if !self.says.is_empty() && !matches!(next, Next::Continue) {
                self.after = Some(next);
                continue;
            }
            if let Some(poll) = settle(next) {
                return poll;
            }
        }
    }

    fn say(&mut self, hook: usize, arg: Value) {
        self.says.push_back((hook, arg));
    }

    fn log(&mut self, line: String) {
        self.say(LOG, json!(line));
    }

    /// `labels[key] ?? default`.
    fn label(&self, key: &str, default: &str) -> Value {
        match self.labels.get(key) {
            Some(Value::Null) | None => json!(default),
            Some(label) => label.clone(),
        }
    }

    fn advance(&mut self, reply: Option<Value>, host: &mut dyn Host) -> Next {
        match std::mem::replace(&mut self.state, State::WaitTick) {
            State::Start => self.start(host),
            State::Metric(want) => {
                self.got_metric(want, to_number(&reply.unwrap_or(Value::Null)), host)
            }
            State::Confirm(state) => self.confirm(state, reply, host),
            State::Receiver(state) => self.receive(state, reply, host),
            State::Accept(state) => self.accept_offer(state, host),
            State::Giver(state) => self.give(state, reply, host),
            State::Declining {
                reason,
                decline,
                begun,
            } => self.declining(reason, decline, begun, host),
            State::WaitTick => Next::Done,
        }
    }

    fn start(&mut self, host: &mut dyn Host) -> Next {
        self.has_complete = host.has(ON_COMPLETE);
        let screen = Screen::read(host);
        if screen.confirm {
            return self.start_confirm(host);
        }
        if !screen.offer {
            return Next::Done;
        }
        if self.receiver || self.verify_giver_partner {
            if let Some(next) = self.check_partner(host) {
                return next;
            }
        }
        self.state = State::Giver(GiverState::Ready);
        if host.has(READY) {
            return Next::Call(READY, Vec::new());
        }
        Next::Continue
    }

    fn start_confirm(&mut self, host: &mut dyn Host) -> Next {
        let status = self.label("confirming", "mule: confirming trade");
        self.say(SET_STATUS, status);
        if host.has(BASELINE) {
            self.state = State::Confirm(ConfirmState::Baseline);
            return Next::Call(BASELINE, Vec::new());
        }
        self.metric(MetricFor::ConfirmBefore, host)
    }

    /// Frozen `metric()`: the caller's `inventoryMetric`, else
    /// `Inventory.used()`.
    fn metric(&mut self, want: MetricFor, host: &mut dyn Host) -> Next {
        if host.has(METRIC) {
            self.state = State::Metric(want);
            return Next::Call(METRIC, Vec::new());
        }
        let value = f64::from(used(host));
        self.got_metric(want, value, host)
    }

    /// `onComplete` presence was read at start.
    fn got_metric(&mut self, want: MetricFor, value: f64, host: &mut dyn Host) -> Next {
        match want {
            MetricFor::ConfirmBefore => self.confirm_click(value, host),
            MetricFor::ConfirmDelta { before } => {
                let delta = value - before;
                if self.has_complete {
                    self.say(ON_COMPLETE, js_number(delta));
                } else {
                    self.log(format!("mule: trade complete (inv Δ{})", signed(delta)));
                }
                Next::Done
            }
            MetricFor::AcceptBefore { status } => self.accept_click(status, value, host),
            MetricFor::AcceptAfter { before } => {
                self.log(format!(
                    "trade: window closed after OUR offer-accept without reaching confirm — partner declined, walked or cancelled (inv Δ{})",
                    signed(value - before)
                ));
                Next::Done
            }
        }
    }
}
