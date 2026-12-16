//! The clue duel helper, and the 3554 crossing travel with its lobby
//! handshake and its leaves ([`super::leave`]).

use super::handshake::{flush_logs, fresh, handshake_tick, LOG};
use super::leave::Leave;
use super::{
    controls, duel_active, global_partner, pen_at, screen, valid_partner, within, Screen, LOBBY,
};
use crate::economy::{with_scene, Host, Poll};
use crate::hunt::scene::Tile;
use crate::task::{Start, Tick};
use crate::travel::walk::Resilient;
use script::interact::InteractReq;
use serde::Deserialize;
use std::cell::Cell;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Frozen handshake window and entry attempts (`duelTravel.ts:27-30`).
const ENTRY_TIMEOUT_MS: u64 = 60_000;
const ENTRY_ATTEMPTS: u8 = 2;
/// Frozen travel legs: `walkResilient` with three attempts, 60 s to the
/// lobby and 45 s to the destination (`duelTravel.ts:28, 51`).
const LEG_ATTEMPTS: u32 = 3;
const LOBBY_WALK_MS: u64 = 60_000;
const DEST_WALK_MS: u64 = 45_000;
const HELPER_TIMEOUT: Duration = Duration::from_secs(180);

const NO_PARTNER: &str =
    "set Global clue duel partner and run that account in Duel Arena Clue helper mode";

thread_local! {
    /// When the helper entered its current pen.
    static ENTERED_AT: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// Forget the helper memory.
pub(super) fn reset() {
    ENTERED_AT.with(|entered| entered.set(None));
}

/// The frozen lobby leg: `walkResilient(LOBBY, 3, 60 s, 3 attempts)`.
fn lobby_walk(host: &mut dyn Host) -> Result<Resilient, bool> {
    Resilient::new(LOBBY.world(), 3, LOBBY_WALK_MS, Some(LEG_ATTEMPTS), false).start(host)
}

/// Step `walk`, forwarding its log lines.
fn step_walk(
    walk: &mut Resilient,
    host: &mut dyn Host,
    logs: &mut VecDeque<String>,
) -> Option<bool> {
    let out = walk.step(host);
    while let Some(line) = walk.pop_log() {
        logs.push_back(line);
    }
    out
}

/// A duel travel family: one pass forwarded through the row's log hook.
pub trait TravelStep {
    /// One pass, emitting ops and returning the final result.
    fn drive(&mut self, host: &mut dyn Host) -> Option<bool>;

    /// The queued log lines.
    fn logs(&mut self) -> &mut VecDeque<String>;

    /// One pass, its log lines forwarded through `log`.
    fn step(&mut self, host: &mut dyn Host) -> Poll<bool> {
        let out = self.drive(host);
        if !flush_logs(host, LOG, self.logs()) {
            return Tick::Wait;
        }
        out.map_or(Tick::Wait, Tick::Done)
    }
}

#[derive(Deserialize)]
pub struct HelperArgs {
    partner: String,
}

/// Frozen `ClueDuelHelper.execute()`: one pass, awaiting the lobby walk or
/// the leave it starts.
pub struct Helper {
    partner: String,
    phase: HelperPhase,
    logs: VecDeque<String>,
}

enum HelperPhase {
    Decide,
    Walking(Box<Resilient>),
    Leaving(Leave),
}

impl Helper {
    pub fn begin(args: HelperArgs, host: &mut dyn Host) -> Start<Self, bool> {
        if controls(host).is_none() || script::duel_arena::duel_name(&args.partner).is_empty() {
            return Start::Refuse("duel-unavailable".into());
        }
        Start::Run(Self {
            partner: args.partner,
            phase: HelperPhase::Decide,
            logs: VecDeque::new(),
        })
    }

    /// The lobby walk in flight is stopped when the call ends early.
    pub fn release(&self) -> Option<InteractReq> {
        match &self.phase {
            HelperPhase::Walking(walk) => walk.release(),
            _ => None,
        }
    }

    fn drive(&mut self, host: &mut dyn Host) -> Option<bool> {
        match &mut self.phase {
            HelperPhase::Walking(walk) => {
                return step_walk(walk, host, &mut self.logs).map(|_| true)
            }
            HelperPhase::Leaving(leave) => {
                return leave.advance(host, &mut self.logs).map(|_| true)
            }
            HelperPhase::Decide => {}
        }
        let Some(controls) = controls(host) else {
            return Some(false);
        };
        let (here, current) = with_scene(host, |scene| {
            let pages = scene.latest();
            (pages.here(), screen(pages, controls))
        });
        if here.and_then(pen_at).is_some() {
            return self.in_pen(host);
        }
        ENTERED_AT.with(|entered| entered.set(None));
        match current {
            Screen::Win => {
                host.emit(InteractReq::CloseModal);
                Some(true)
            }
            Screen::Offer | Screen::Confirm => {
                Some(handshake_tick(&self.partner, false, host, &mut self.logs))
            }
            _ if !here.is_some_and(|here| within(here, LOBBY, 4)) => self.walk_lobby(host),
            _ => Some(handshake_tick(&self.partner, false, host, &mut self.logs)),
        }
    }

    /// In a pen: wait out the helper window, then leave.
    fn in_pen(&mut self, host: &mut dyn Host) -> Option<bool> {
        let entered = ENTERED_AT.with(|slot| {
            let at = slot.get().unwrap_or_else(Instant::now);
            slot.set(Some(at));
            at
        });
        if entered.elapsed() < HELPER_TIMEOUT {
            return Some(true);
        }
        let mut leave = Leave::Start;
        let out = leave.advance(host, &mut self.logs);
        self.phase = HelperPhase::Leaving(leave);
        out.map(|_| true)
    }

    fn walk_lobby(&mut self, host: &mut dyn Host) -> Option<bool> {
        match lobby_walk(host) {
            Ok(walk) => {
                self.phase = HelperPhase::Walking(Box::new(walk));
                None
            }
            Err(_) => Some(true),
        }
    }
}

impl TravelStep for Helper {
    fn drive(&mut self, host: &mut dyn Host) -> Option<bool> {
        self.drive(host)
    }

    fn logs(&mut self) -> &mut VecDeque<String> {
        &mut self.logs
    }
}

#[derive(Deserialize)]
pub struct TravelArgs {
    #[serde(default)]
    x: i32,
    #[serde(default)]
    z: i32,
    #[serde(default)]
    level: i32,
    #[serde(default)]
    radius: i32,
    #[serde(default)]
    leave_only: bool,
}

/// Frozen `walkAcrossClueDuel(dest, radius, log)`, and with `leave_only`
/// frozen `leaveClueDuel(log)`. The partner is the account's global one,
/// read when the travel begins.
pub struct Travel {
    dest: Tile,
    radius: i32,
    leave_only: bool,
    partner: String,
    state: TravelState,
    entry_attempt: u8,
    logs: VecDeque<String>,
}

enum TravelState {
    Start,
    Leaving { leave: Leave, then: AfterLeave },
    WalkingLobby(Box<Resilient>),
    Handshake,
    WalkingDest(Box<Resilient>),
}

/// What a finished leave goes on to.
#[derive(Clone, Copy)]
enum AfterLeave {
    /// `leaveClueDuel` itself: done.
    Done,
    /// Out of a pen that was not the target: carry on to the destination.
    Continue,
    /// Out of a wrongly assigned pen: the next entry attempt, if any.
    Retry,
}

impl Travel {
    pub fn begin(args: TravelArgs) -> Start<Self, bool> {
        if !(0..=32).contains(&args.radius) {
            return Start::Refuse("invalid-radius".into());
        }
        Start::Run(Self::new(args))
    }

    /// The 3554 crossing a compiled clue trail drives (`walkAcrossClueDuel`).
    pub fn clue(x: i32, z: i32, level: i32, radius: i32) -> Self {
        Self::new(TravelArgs {
            x,
            z,
            level,
            radius,
            leave_only: false,
        })
    }

    fn new(args: TravelArgs) -> Self {
        Self {
            dest: Tile {
                x: args.x,
                z: args.z,
                level: args.level,
            },
            radius: args.radius,
            leave_only: args.leave_only,
            partner: global_partner(),
            state: TravelState::Start,
            entry_attempt: 0,
            logs: VecDeque::new(),
        }
    }

    /// A log line the travel queued for its owner's `log`.
    pub fn pop_log(&mut self) -> Option<String> {
        self.logs.pop_front()
    }

    /// The leg walk in flight is stopped when the travel ends early.
    pub fn release(&self) -> Option<InteractReq> {
        match &self.state {
            TravelState::WalkingLobby(walk) | TravelState::WalkingDest(walk) => walk.release(),
            _ => None,
        }
    }

    /// Drive one step: `Some(result)` once the travel ended, `None` while
    /// it runs. Emits ops and queues log lines; it never calls a hook, so
    /// an owning family forwards [`Travel::pop_log`] through its own.
    pub fn drive(&mut self, host: &mut dyn Host) -> Option<bool> {
        let here = with_scene(host, |scene| scene.latest().here())?;
        let target = pen_at(self.dest);
        let here_pen = pen_at(here);
        match &mut self.state {
            TravelState::Start => self.start(host, here_pen, target),
            TravelState::Leaving { leave, then } => {
                let then = *then;
                let left = leave.advance(host, &mut self.logs)?;
                self.after_leave(host, then, left)
            }
            TravelState::WalkingLobby(walk) => {
                let arrived = step_walk(walk, host, &mut self.logs)?;
                self.lobby_walked(host, arrived)
            }
            TravelState::Handshake => self.handshake(host, here_pen, target),
            TravelState::WalkingDest(walk) => step_walk(walk, host, &mut self.logs),
        }
    }

    fn start(
        &mut self,
        host: &mut dyn Host,
        here_pen: Option<usize>,
        target: Option<usize>,
    ) -> Option<bool> {
        if self.leave_only {
            return self.leave(host, AfterLeave::Done);
        }
        if here_pen.is_some() && here_pen != target {
            return self.leave(host, AfterLeave::Continue);
        }
        if here_pen.is_some() {
            return self.walk_dest(host);
        }
        self.enter_or_walk(host)
    }

    fn after_leave(&mut self, host: &mut dyn Host, then: AfterLeave, left: bool) -> Option<bool> {
        if !left {
            return Some(false);
        }
        match then {
            AfterLeave::Done => Some(true),
            AfterLeave::Continue => self.enter_or_walk(host),
            AfterLeave::Retry if self.entry_attempt >= ENTRY_ATTEMPTS => Some(false),
            AfterLeave::Retry => self.walk_lobby(host),
        }
    }

    /// The lobby leg ended: the handshake on arrival, else the travel fails.
    fn lobby_walked(&mut self, host: &mut dyn Host, arrived: bool) -> Option<bool> {
        if arrived {
            self.begin_handshake(host)
        } else {
            Some(false)
        }
    }

    fn leave(&mut self, host: &mut dyn Host, then: AfterLeave) -> Option<bool> {
        self.state = TravelState::Leaving {
            leave: Leave::Start,
            then,
        };
        self.drive(host)
    }

    /// Outside every pen: enter the target pen through the lobby handshake,
    /// or walk the destination leg.
    fn enter_or_walk(&mut self, host: &mut dyn Host) -> Option<bool> {
        if pen_at(self.dest).is_none() {
            return self.walk_dest(host);
        }
        let partner_ok = with_scene(host, |scene| {
            valid_partner(&self.partner, scene.latest().my_name().unwrap_or_default())
        });
        if !partner_ok {
            self.logs.push_back(NO_PARTNER.into());
            return Some(false);
        }
        if controls(host).is_none() {
            return Some(false);
        }
        self.walk_lobby(host)
    }

    fn walk_lobby(&mut self, host: &mut dyn Host) -> Option<bool> {
        match lobby_walk(host) {
            Ok(walk) => {
                self.state = TravelState::WalkingLobby(Box::new(walk));
                None
            }
            Err(true) => self.begin_handshake(host),
            Err(false) => Some(false),
        }
    }

    fn begin_handshake(&mut self, host: &mut dyn Host) -> Option<bool> {
        fresh(&self.partner);
        self.logs
            .push_back(format!("waiting for clue helper {}", self.partner));
        host.clock().arm(ENTRY_TIMEOUT_MS);
        self.state = TravelState::Handshake;
        None
    }

    fn walk_dest(&mut self, host: &mut dyn Host) -> Option<bool> {
        let walk = Resilient::new(
            self.dest.world(),
            self.radius,
            DEST_WALK_MS,
            Some(LEG_ATTEMPTS),
            false,
        );
        match walk.start(host) {
            Ok(walk) => {
                self.state = TravelState::WalkingDest(Box::new(walk));
                None
            }
            Err(arrived) => Some(arrived),
        }
    }

    /// The lobby handshake: the target pen, a wrong pen (retry), the
    /// window's end, an interrupt, or one more handshake tick.
    fn handshake(
        &mut self,
        host: &mut dyn Host,
        here_pen: Option<usize>,
        target: Option<usize>,
    ) -> Option<bool> {
        let Some(controls) = controls(host) else {
            return Some(false);
        };
        if here_pen.is_some() && here_pen == target {
            return self.walk_dest(host);
        }
        let ended = if here_pen.is_some() {
            Some("assigned a different obstacle arena, retrying")
        } else if host.clock().bound_reached() {
            Some("clue duel partner did not complete the handshake")
        } else {
            host.event_pending().then_some("")
        };
        let Some(line) = ended else {
            let partner = self.partner.clone();
            return (!handshake_tick(&partner, true, host, &mut self.logs)).then_some(false);
        };
        if with_scene(host, |scene| duel_active(scene.latest(), controls)) {
            host.emit(InteractReq::CloseModal);
        }
        if !line.is_empty() {
            self.logs.push_back(line.into());
        }
        if here_pen.is_none() {
            return Some(false);
        }
        self.entry_attempt += 1;
        self.leave(host, AfterLeave::Retry)
    }
}

impl TravelStep for Travel {
    fn drive(&mut self, host: &mut dyn Host) -> Option<bool> {
        self.drive(host)
    }

    fn logs(&mut self) -> &mut VecDeque<String> {
        &mut self.logs
    }
}
