//! Player trade request, offer, remove, accept and decline: the frozen
//! `Trade.ts` call family, plus `driveActivePartnerTrade` ([`drive`]) and
//! the v1 `PartnerTrade.js` predicates ([`partner`]).
//!
//! Frozen `Trade.ts` uses player op 4 (`Trade with`), exact side/mine
//! id+slot inv-buttons, Offer-X plus a real count-dialog, and posted
//! offer-versus-confirm buttons. JavaScript starts one machine per call; the
//! optional `pick` callback is called from here over the same-name side
//! rows in order (the frozen `matches.find(pick)`). A queued click is not a
//! transfer. A noted identity, an over-offer, a stale screen or a changed
//! partner fail closed. `driveActivePartnerTrade` reuses the offer, accept
//! and decline pieces.

pub mod drive;
pub use script::pair::partner;
mod screen;

use super::js::{truthy, whole};
use super::scene::Pages;
use super::{with_scene, Host, Poll};
use crate::task::{Start, Tick};
pub use screen::{accept, offer_all, Decline, Declining};
use screen::{offer_rows, select, Offer, Probe, Row, Screen};
use script::interact::InteractReq;
use serde::Deserialize;
use serde_json::{json, Value};
use std::ops::ControlFlow;

/// Frozen `Input.interactPlayer` op slot: `set_player_op("Trade with", 4)`.
pub const TRADE_OP: usize = 4;
/// Frozen tradeside option4 (`OFFER_ALL`).
pub const OFFER_ALL: i32 = 4;
/// Frozen tradeside option5 (`OFFER_X`).
pub const OFFER_X: i32 = 5;
/// Frozen trademain:inv option4 (`REMOVE_ALL`).
pub const REMOVE_ALL: i32 = 4;
/// Frozen count-dialog open wait.
pub const COUNT_OPEN_MS: u64 = 3_000;
/// Frozen offer settlement wait after Answer-Count.
pub const SETTLE_MS: u64 = 4_000;
/// Frozen decline-button close wait before falling back to close-modal.
pub const DECLINE_BUTTON_WAIT_MS: u64 = 1_200;
/// Frozen close-modal wait after a decline that left the screen up.
pub const DECLINE_CLOSE_MS: u64 = 3_000;
/// Frozen `removeAll` iteration cap.
pub const REMOVE_MAX: u32 = 28;
/// Per-removal progress window (one game tick in the frozen loop).
pub const REMOVE_STEP_MS: u64 = 600;

/// The caller's `pick` hook.
pub const PICK: usize = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Request,
    OfferAll,
    Offer,
    RemoveAll,
    Accept,
    Decline,
}

impl Kind {
    /// The frozen settle value: `decline` is void, the rest a boolean.
    fn value(self, ok: bool) -> Value {
        match self {
            Self::Decline => Value::Null,
            _ => json!(ok),
        }
    }
}

#[derive(Deserialize)]
pub struct TradeArgs {
    kind: Kind,
    #[serde(default)]
    name: String,
    #[serde(default)]
    n: Value,
}

enum Phase {
    /// Calling `pick` on each same-name candidate in order.
    Pick {
        rows: Vec<Row>,
        next: usize,
    },
    /// Offer-X sent; waiting `count_dialog_open`.
    WaitCountOpen,
    /// Answer-Count sent; waiting the named offer to land.
    WaitSettle,
    /// One Remove-All sent; waiting my-offer to shrink.
    WaitRemove,
    Decline(Decline),
}

/// One frozen `Trade` call.
pub struct Trade {
    kind: Kind,
    phase: Phase,
    name: String,
    n: i64,
    screen: Screen,
    selected: Option<Row>,
    mine_baseline: i32,
    mine_len: usize,
    removals: u32,
}

/// What one offer or removal read decided: the op and wait to send, then
/// the step's answer.
struct Decided {
    emit: Option<InteractReq>,
    arm: Option<u64>,
    poll: Poll<Value>,
}

impl Decided {
    fn done(ok: bool) -> Self {
        Self::poll(Tick::Done(json!(ok)))
    }

    fn poll(poll: Poll<Value>) -> Self {
        Self {
            emit: None,
            arm: None,
            poll,
        }
    }

    fn send(op: InteractReq, arm: u64) -> Self {
        Self {
            emit: Some(op),
            arm: Some(arm),
            poll: Tick::Wait,
        }
    }

    fn apply(self, host: &mut dyn Host) -> Poll<Value> {
        if let Some(window) = self.arm {
            host.clock().arm(window);
        }
        if let Some(op) = self.emit {
            host.emit(op);
        }
        self.poll
    }
}

impl Trade {
    pub fn begin(args: TradeArgs, host: &mut dyn Host) -> Start<Self, Value> {
        let kind = args.kind;
        let screen = with_scene(host, |scene| {
            let probe = Probe::read(scene.since_login());
            probe.ingame.then_some(Screen::of(&probe))
        });
        let Some(screen) = screen else {
            return Start::Done(kind.value(false));
        };
        let trade = Self {
            kind,
            phase: Phase::WaitSettle,
            name: args.name.trim().to_string(),
            n: whole(&args.n).unwrap_or(0),
            screen,
            selected: None,
            mine_baseline: 0,
            mine_len: 0,
            removals: 0,
        };
        match kind {
            Kind::Request => trade.request(host),
            Kind::OfferAll | Kind::Offer => trade.begin_offer(host),
            Kind::RemoveAll => trade.begin_remove(host),
            Kind::Accept => Start::Done(kind.value(accept(host).is_ok())),
            Kind::Decline => trade.begin_decline(host),
        }
    }

    pub fn step(&mut self, host: &mut dyn Host, reply: Option<Value>) -> Poll<Value> {
        let ingame = with_scene(host, |scene| scene.since_login().ingame().unwrap_or(false));
        if !ingame {
            return Tick::Done(self.kind.value(false));
        }
        if let Phase::Decline(decline) = &mut self.phase {
            return match decline.step(host) {
                Declining::Done(_) => Tick::Done(Value::Null),
                Declining::Wait | Declining::Closing => Tick::Wait,
            };
        }
        match self.phase {
            Phase::Pick { .. } => self.pick_step(host, reply),
            Phase::WaitCountOpen | Phase::WaitSettle => self.offer_step(host),
            Phase::WaitRemove => self.remove_step(host),
            Phase::Decline(_) => Tick::Wait,
        }
    }

    fn refused(&self) -> Start<Self, Value> {
        Start::Done(self.kind.value(false))
    }

    fn request(&self, host: &mut dyn Host) -> Start<Self, Value> {
        let Some(op) = with_scene(host, |scene| request_op(scene.since_login(), &self.name)) else {
            return self.refused();
        };
        host.emit(op);
        Start::Done(self.kind.value(true))
    }

    fn begin_offer(mut self, host: &mut dyn Host) -> Start<Self, Value> {
        let rows = with_scene(host, |scene| {
            offer_rows(
                &Probe::read(scene.since_login()),
                self.kind,
                &self.name,
                self.n,
            )
        });
        let Ok(rows) = rows else {
            return self.refused();
        };
        if host.has(PICK) {
            self.phase = Phase::Pick { rows, next: 0 };
            return Start::Run(self);
        }
        match self.offer(rows[0], host) {
            Tick::Done(value) => Start::Done(value),
            _ => Start::Run(self),
        }
    }

    fn begin_remove(mut self, host: &mut dyn Host) -> Start<Self, Value> {
        let mine = with_scene(host, |scene| {
            let probe = Probe::read(scene.since_login());
            probe.offer_open.then_some(probe.mine())
        });
        let first = match mine {
            None => return self.refused(),
            Some((None, _)) => return Start::Done(self.kind.value(true)),
            Some((Some(first), len)) => (first, len),
        };
        if first.0.unaddressable() {
            return self.refused();
        }
        host.emit(first.0.press(REMOVE_ALL));
        host.clock().arm(REMOVE_STEP_MS);
        self.mine_len = first.1;
        self.removals = 1;
        self.phase = Phase::WaitRemove;
        Start::Run(self)
    }

    fn begin_decline(mut self, host: &mut dyn Host) -> Start<Self, Value> {
        let Some(decline) = Decline::begin(host) else {
            return self.refused();
        };
        self.phase = Phase::Decline(decline);
        Start::Run(self)
    }

    /// Ask `pick` about the next candidate; the first truthy answer is the
    /// row offered. No row accepted ends the call.
    fn pick_step(&mut self, host: &mut dyn Host, reply: Option<Value>) -> Poll<Value> {
        let Phase::Pick { rows, next } = &mut self.phase else {
            return Tick::Wait;
        };
        if let Some(picked) = reply {
            if truthy(&picked) {
                let row = rows[*next];
                return self.offer(row, host);
            }
            *next += 1;
        }
        let Some(row) = rows.get(*next) else {
            return Tick::Done(self.kind.value(false));
        };
        Tick::call(
            PICK,
            vec![json!({
                "id": row.id,
                "slot": row.slot,
                "count": row.count,
                "noted": row.noted,
            })],
        )
    }

    /// Press Offer-All / Offer-X on the chosen row.
    fn offer(&mut self, chosen: Row, host: &mut dyn Host) -> Poll<Value> {
        let offer = Offer {
            name: &self.name,
            chosen,
            kind: self.kind,
            amount: self.n as i32,
        };
        let screen = &self.screen;
        let pressed = with_scene(host, |scene| {
            let probe = Probe::read(scene.since_login());
            let pressed = select(&probe, screen, &offer)?;
            Ok::<_, &str>((pressed, probe.offered_of(chosen.id)))
        });
        let Ok((pressed, baseline)) = pressed else {
            return Tick::Done(self.kind.value(false));
        };
        host.emit(pressed);
        if self.kind == Kind::OfferAll {
            return Tick::Done(self.kind.value(true));
        }
        self.selected = Some(chosen);
        self.mine_baseline = baseline;
        self.phase = Phase::WaitCountOpen;
        host.clock().arm(COUNT_OPEN_MS);
        Tick::Wait
    }

    fn offer_step(&mut self, host: &mut dyn Host) -> Poll<Value> {
        let bound = host.clock().bound_reached();
        let decided = with_scene(host, |scene| {
            self.offer_decide(&Probe::read(scene.since_login()), bound)
        });
        decided.apply(host)
    }

    fn offer_decide(&mut self, probe: &Probe<'_>, bound: bool) -> Decided {
        let live = probe.offer_open && !self.screen.stale(probe);
        let Some(selected) = self.selected.filter(|_| live) else {
            return Decided::done(false);
        };
        let amount = self.n as i32;
        if matches!(self.phase, Phase::WaitCountOpen) && probe.count_dialog_open {
            self.phase = Phase::WaitSettle;
            return Decided::send(InteractReq::AnswerCount { value: amount }, SETTLE_MS);
        }
        let settled = matches!(self.phase, Phase::WaitSettle)
            && probe.offered_of(selected.id) >= self.mine_baseline + amount;
        match (settled, bound) {
            (true, _) => Decided::done(true),
            (false, true) => Decided::done(false),
            (false, false) => Decided::poll(Tick::Wait),
        }
    }

    fn remove_step(&mut self, host: &mut dyn Host) -> Poll<Value> {
        let bound = host.clock().bound_reached();
        let decided = with_scene(host, |scene| {
            self.remove_decide(&Probe::read(scene.since_login()), bound)
        });
        decided.apply(host)
    }

    fn remove_decide(&mut self, probe: &Probe<'_>, bound: bool) -> Decided {
        if !probe.offer_open || self.screen.stale(probe) {
            return Decided::done(false);
        }
        let (first, len) = probe.mine();
        let Some(next) = first else {
            return Decided::done(true);
        };
        if len < self.mine_len {
            if self.removals >= REMOVE_MAX || next.unaddressable() {
                return Decided::done(false);
            }
            self.mine_len = len;
            self.removals += 1;
            return Decided::send(next.press(REMOVE_ALL), REMOVE_STEP_MS);
        }
        Decided::poll(if bound {
            Tick::Done(json!(false))
        } else {
            Tick::Wait
        })
    }
}

/// The trade-request op on the nearest player named `name` (path-head
/// distance), when that player offers `Trade with`.
fn request_op(pages: &dyn Pages, name: &str) -> Option<InteractReq> {
    let wanted = name.trim();
    let here = pages.here().filter(|_| !wanted.is_empty())?;
    let mut best: Option<(i32, String, Option<String>)> = None;
    pages.for_each_player(&mut |player| {
        let Some(network) = player.network_tile() else {
            return ControlFlow::Continue(());
        };
        let distance = crate::hunt::scene::network_distance(here, network);
        let nearer = match &best {
            Some((have, _, _)) => distance < *have,
            None => true,
        };
        if nearer && player.name.eq_ignore_ascii_case(wanted) {
            let action = trade_action(player.actions).map(str::to_string);
            best = Some((distance, player.name.to_string(), action));
        }
        ControlFlow::Continue(())
    });
    let (_, name, action) = best?;
    Some(InteractReq::Player {
        name,
        action: action?,
    })
}

/// The posted `Trade with` op label, when shown.
fn trade_action(actions: &[std::rc::Rc<str>]) -> Option<&str> {
    actions
        .get(TRADE_OP - 1)
        .map(|action| &**action)
        .filter(|action| {
            let trimmed = action.trim();
            !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("hidden")
        })
}
