//! Frozen `Duel.cancel()` / `Duel.closeWin()`: the screen gate, then
//! `Modals.close()` (one close, then the main modal changes within 3 s).

use super::{controls, screen, Screen};
use crate::economy::{with_scene, Host, Poll};
use crate::task::{Start, Tick};
use api::game_data::DuelControls;
use script::interact::InteractReq;
use serde::Deserialize;

/// Frozen `Modals.close()`: the main modal changes within 3 s (the same
/// bound as the isolate's own `Modals.close()` family).
const CLOSE_TIMEOUT_MS: u64 = 3_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
enum CloseKind {
    Cancel,
    CloseWin,
}

impl CloseKind {
    /// Whether `current` is the screen this close is for.
    fn open(self, current: Screen) -> bool {
        match self {
            Self::Cancel => matches!(current, Screen::Offer | Screen::Confirm),
            Self::CloseWin => current == Screen::Win,
        }
    }
}

#[derive(Deserialize)]
pub struct CloseArgs {
    kind: CloseKind,
}

/// One frozen `Duel.cancel()` / `Duel.closeWin()`.
pub struct Close {
    kind: CloseKind,
    before: i32,
}

/// `(ingame, main modal, screen)` since the last login.
fn close_facts(host: &dyn Host, controls: DuelControls) -> (bool, i32, Screen) {
    with_scene(host, |scene| {
        let pages = scene.since_login();
        (
            pages.ingame().unwrap_or(false),
            pages.main_modal_id().unwrap_or(-1),
            screen(pages, controls),
        )
    })
}

impl Close {
    pub fn begin(args: CloseArgs, host: &mut dyn Host) -> Start<Self, bool> {
        let Some(controls) = controls(host) else {
            return Start::Refuse("duel-unavailable".into());
        };
        let (ingame, main, current) = close_facts(host, controls);
        if !args.kind.open(current) || !ingame {
            return Start::Done(false);
        }
        host.clock().arm(CLOSE_TIMEOUT_MS);
        host.emit(InteractReq::CloseModal);
        Start::Run(Self {
            kind: args.kind,
            before: main,
        })
    }

    /// The main modal changed: a cancel succeeds once neither duel screen
    /// is up, a win close at once.
    pub fn step(&mut self, host: &mut dyn Host) -> Poll<bool> {
        let Some(controls) = controls(host) else {
            return Tick::Done(false);
        };
        let (ingame, main, current) = close_facts(host, controls);
        if !ingame {
            return Tick::Done(false);
        }
        if main != self.before {
            return Tick::Done(self.kind == CloseKind::CloseWin || !self.kind.open(current));
        }
        if host.clock().bound_reached() {
            return Tick::Done(false);
        }
        Tick::Wait
    }
}
