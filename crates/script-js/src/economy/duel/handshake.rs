//! Frozen `ClueDuelHandshake`: challenge the partner outside the pens, then
//! validate the offer (partner, empty stakes, obstacle-only rules) and
//! accept it, rejecting anything mismatched, staked or stalled.

use super::{controls, other_accepted, pen_at, screen, varp, waiting, widget, Screen, RULES};
use crate::economy::scene::Pages;
use crate::economy::{with_scene, Host, Poll};
use crate::task::{Start, Tick};
use api::game_data::DuelControls;
use script::duel_arena::duel_name;
use script::interact::InteractReq;
use serde::Deserialize;
use serde_json::json;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::ops::ControlFlow;
use std::time::{Duration, Instant};

const CHALLENGE_COOLDOWN: Duration = Duration::from_secs(5);
const OFFER_TIMEOUT: Duration = Duration::from_secs(30);

const MISMATCHED: &str = "rejecting a mismatched, staked or stalled clue duel";
const UNSAFE_RULES: &str = "rejecting unsafe clue duel rules";

/// The `log` hook of the duel families' `runMachine` calls.
pub const LOG: usize = 0;

#[derive(Default)]
struct HandshakeMemory {
    partner: String,
    opened_at: Option<Instant>,
    challenged_at: Option<Instant>,
    option_sent_at: Option<Instant>,
    validated_offer: bool,
}

thread_local! {
    static HANDSHAKE: RefCell<HandshakeMemory> = RefCell::new(HandshakeMemory::default());
}

/// Forget the handshake memory.
pub(super) fn reset() {
    HANDSHAKE.with(|state| *state.borrow_mut() = HandshakeMemory::default());
}

/// A fresh frozen `new ClueDuelHandshake(partner, …)`.
pub(super) fn fresh(partner: &str) {
    let memory = HandshakeMemory {
        partner: duel_name(partner),
        ..HandshakeMemory::default()
    };
    HANDSHAKE.with(|state| *state.borrow_mut() = memory);
}

/// Forward queued log lines through the row's log hook `hook` (frozen
/// `log(...)`, a synchronous call). `false`: the row ended during a call.
pub fn flush_logs(host: &mut dyn Host, hook: usize, logs: &mut VecDeque<String>) -> bool {
    while let Some(line) = logs.pop_front() {
        if host.has(hook) && host.ask(hook, &[json!(line)]).is_err() {
            return false;
        }
    }
    true
}

/// One handshake read's inputs.
struct Ask<'a> {
    partner: &'a str,
    expected: String,
    initiator: bool,
    controls: DuelControls,
    now: Instant,
}

/// What one handshake read decided: its result, the op to send and the
/// line to log.
struct Shake {
    ok: bool,
    op: Option<InteractReq>,
    log: Option<&'static str>,
}

impl Shake {
    fn wait() -> Self {
        Self::send(None)
    }

    fn send(op: Option<InteractReq>) -> Self {
        Self {
            ok: true,
            op,
            log: None,
        }
    }
}

/// Frozen: log, then `Duel.cancel()` on the open offer or confirm screen.
/// `BOT_DEBUG=1` also traces the rejection reason.
fn reject(line: &'static str, detail: &str, state: &mut HandshakeMemory) -> Shake {
    api::host_log!(
        api::hostlog::Category::ScriptTrace,
        api::hostlog::Level::Debug,
        "[clue-duel] rejecting handshake: {detail}",
    );
    state.opened_at = None;
    state.validated_offer = false;
    Shake {
        ok: false,
        op: Some(InteractReq::CloseModal),
        log: Some(line),
    }
}

fn offer_stalled(opened_at: &mut Option<Instant>, now: Instant) -> bool {
    let opened = *opened_at.get_or_insert(now);
    now.saturating_duration_since(opened) >= OFFER_TIMEOUT
}

fn cooling(last: Option<Instant>, now: Instant) -> bool {
    last.is_some_and(|last| now.saturating_duration_since(last) < CHALLENGE_COOLDOWN)
}

/// One bounded frozen `ClueDuelHandshake.tick` iteration.
pub fn handshake_tick(
    partner: &str,
    initiator: bool,
    host: &mut dyn Host,
    logs: &mut VecDeque<String>,
) -> bool {
    let Some(controls) = controls(host) else {
        return false;
    };
    let ask = Ask {
        partner,
        expected: duel_name(partner),
        initiator,
        controls,
        now: Instant::now(),
    };
    let shake = with_scene(host, |scene| shake(scene.latest(), &ask));
    if let Some(line) = shake.log {
        logs.push_back(line.to_string());
    }
    if let Some(op) = shake.op {
        host.emit(op);
    }
    shake.ok
}

fn shake(pages: &dyn Pages, ask: &Ask<'_>) -> Shake {
    HANDSHAKE.with(|memory| {
        let mut state = memory.borrow_mut();
        if state.partner != ask.expected {
            *state = HandshakeMemory {
                partner: ask.expected.clone(),
                ..HandshakeMemory::default()
            };
        }
        match screen(pages, ask.controls) {
            current @ (Screen::Offer | Screen::Confirm) => open(&mut state, pages, ask, current),
            _ => closed(&mut state, pages, ask),
        }
    })
}

/// No duel screen: challenge the partner, at most once per cooldown,
/// while standing outside the pens.
fn closed(state: &mut HandshakeMemory, pages: &dyn Pages, ask: &Ask<'_>) -> Shake {
    state.opened_at = None;
    state.validated_offer = false;
    let idle = outside_pens(pages.here());
    if !idle || cooling(state.challenged_at, ask.now) {
        return Shake::wait();
    }
    let Some(name) = challenge_target(pages, &ask.expected) else {
        return Shake::wait();
    };
    state.challenged_at = Some(ask.now);
    Shake::send(Some(InteractReq::Player {
        name,
        action: "Challenge".into(),
    }))
}

/// Whether `tile` is posted and outside every pen.
fn outside_pens(tile: Option<crate::hunt::scene::Tile>) -> bool {
    tile.is_some_and(|tile| pen_at(tile).is_none())
}

/// The partner, out of combat and outside the pens.
fn challenge_target(pages: &dyn Pages, expected: &str) -> Option<String> {
    let mut found = None;
    pages.for_each_player(&mut |player| {
        let free = !player.in_combat && outside_pens(player.network_tile());
        if !free || duel_name(player.name) != expected {
            return ControlFlow::Continue(());
        }
        found = Some(player.name.to_string());
        ControlFlow::Break(())
    });
    found
}

/// The open offer or confirm screen's widget ids.
struct Widgets {
    mine: i32,
    theirs: i32,
    status: i32,
}

impl Widgets {
    fn of(current: Screen, controls: DuelControls) -> Self {
        match current {
            Screen::Offer => Self {
                mine: controls.select_mine,
                theirs: controls.select_theirs,
                status: controls.select_status,
            },
            _ => Self {
                mine: controls.confirm_mine,
                theirs: controls.confirm_theirs,
                status: controls.confirm_status,
            },
        }
    }
}

fn open(state: &mut HandshakeMemory, pages: &dyn Pages, ask: &Ask<'_>, current: Screen) -> Shake {
    let widgets = Widgets::of(current, ask.controls);
    if offer_stalled(&mut state.opened_at, ask.now) {
        let detail = format!(
            "offer timed out initiator={} screen={current:?} options={:?} status={:?}",
            ask.initiator,
            varp(pages, ask.controls.options_varp),
            widget(pages, widgets.status, |text, _| text.to_string())
        );
        return reject(MISMATCHED, &detail, state);
    }
    if let Some(shake) = validate(state, pages, ask, current, &widgets) {
        return shake;
    }
    rules(state, pages, ask, current, widgets.status)
}

/// The stake and partner checks: `Some` ends this tick.
fn validate(
    state: &mut HandshakeMemory,
    pages: &dyn Pages,
    ask: &Ask<'_>,
    current: Screen,
    widgets: &Widgets,
) -> Option<Shake> {
    let mine = widget(pages, widgets.mine, |_, count| count);
    let theirs = widget(pages, widgets.theirs, |_, count| count);
    let offer = current == Screen::Offer;
    if offer && (mine.is_none() || theirs.is_none()) {
        return Some(Shake::wait());
    }
    if mine.is_some_and(|count| count != 0) || theirs.is_some_and(|count| count != 0) {
        return Some(reject(MISMATCHED, "stake container is not empty", state));
    }
    if !offer {
        return (!state.validated_offer).then(|| {
            reject(
                MISMATCHED,
                "confirm arrived without a validated offer",
                state,
            )
        });
    }
    let actual = super::offer_partner(pages, ask.controls).map(|name| duel_name(&name));
    if actual.as_deref() != Some(ask.expected.as_str()) {
        return Some(reject(MISMATCHED, "offer partner does not match", state));
    }
    state.validated_offer = true;
    None
}

/// The obstacle-only rule and the accept.
fn rules(
    state: &mut HandshakeMemory,
    pages: &dyn Pages,
    ask: &Ask<'_>,
    current: Screen,
    status: i32,
) -> Shake {
    let options = varp(pages, ask.controls.options_varp);
    if current == Screen::Offer && options.unwrap_or(0) == 0 {
        return Shake::send(obstacles(state, ask));
    }
    match options {
        None => Shake::wait(),
        Some(options) if options != RULES => {
            reject(UNSAFE_RULES, "duel rules are not obstacle-only", state)
        }
        Some(_) if !waiting(pages, status) && (ask.initiator || other_accepted(pages, status)) => {
            Shake::send(Some(InteractReq::DuelAccept {
                screen: if current == Screen::Offer {
                    "offer".into()
                } else {
                    "confirm".into()
                },
                partner: ask.partner.to_string(),
                rules: RULES,
            }))
        }
        Some(_) => Shake::wait(),
    }
}

/// The initiator sets the obstacles rule, at most once per cooldown.
fn obstacles(state: &mut HandshakeMemory, ask: &Ask<'_>) -> Option<InteractReq> {
    if !ask.initiator || cooling(state.option_sent_at, ask.now) {
        return None;
    }
    state.option_sent_at = Some(ask.now);
    Some(InteractReq::IfButton {
        component_id: ask.controls.obstacles,
    })
}

#[derive(Deserialize)]
pub struct HandshakeArgs {
    partner: String,
    #[serde(default)]
    initiator: bool,
}

/// Frozen `ClueDuelHandshake.tick()`.
pub struct Handshake(HandshakeArgs);

impl Handshake {
    pub fn begin(args: HandshakeArgs, host: &mut dyn Host) -> Start<Self, bool> {
        if controls(host).is_none() || duel_name(&args.partner).is_empty() {
            Start::Refuse("duel-unavailable".into())
        } else {
            Start::Run(Self(args))
        }
    }

    pub fn step(&mut self, host: &mut dyn Host) -> Poll<bool> {
        let mut logs = VecDeque::new();
        let result = handshake_tick(&self.0.partner, self.0.initiator, host, &mut logs);
        if !flush_logs(host, LOG, &mut logs) {
            return Tick::Wait;
        }
        Tick::Done(result)
    }
}
