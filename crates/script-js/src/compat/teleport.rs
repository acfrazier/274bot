//! Rust-owned spellbook teleport, a [`crate::machine`] family. Selected-
//! cache metadata names the non-target button; compact snapshot facts
//! observe Magic XP and tile change. JavaScript starts it with the caller
//! name and awaits the arrival verdict; Rust presses the if-button. A
//! queued click is not arrival.

use crate::machine::{Begin, Cx, Family, Step};
use crate::scene::observed::{self, Scene};
use serde::Deserialize;

/// Steps after the click before an unobserved arrival is a timeout.
pub const SETTLE_POLLS: u32 = 14;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Tile {
    x: i32,
    z: i32,
    level: i32,
}

/// The posted facts this module decides from, read from the isolate scene.
struct NativeObservation {
    ingame: bool,
    here: Option<Tile>,
    magic_xp: Option<i32>,
}

impl NativeObservation {
    /// A logout forgets the session: only pages posted since login count.
    fn from_scene(scene: &Scene) -> Self {
        let session = scene.since_login();
        let magic = session.stats().and_then(|skills| skills.magic);
        Self {
            ingame: session.ingame().unwrap_or(false),
            here: session.here().map(|tile| Tile {
                x: tile.x,
                z: tile.z,
                level: tile.level,
            }),
            magic_xp: magic.map(|row| row.xp),
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct TeleportArgs {
    name: String,
}

/// One cast: the click went out at begin; each step polls for arrival.
pub(crate) struct Teleport {
    polls_left: u32,
    start_here: Option<Tile>,
    start_xp: Option<i32>,
}

impl Family for Teleport {
    const NAME: &'static str = "teleport";
    /// A new cast replaces the one in flight.
    const EXCLUSIVE: bool = true;
    type Args = TeleportArgs;
    /// Arrival observed (Magic XP gained and tile changed).
    type Output = bool;
    fn begin(args: TeleportArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        let Some(selected) = crate::scene::selected_data::selected_data() else {
            return Begin::Refuse(crate::scene::selected_data::GAME_DATA_UNAVAILABLE.into());
        };
        if selected.teleports().is_empty() {
            return Begin::Refuse("missing selected teleports".into());
        }
        let Some(spell) = selected.teleport(&args.name) else {
            return Begin::Done(false);
        };
        if !spell.available() {
            return Begin::Refuse("absent control".into());
        }
        // A cast the shared core proves unmet (Magic level, runes after the
        // right-hand staff's supply, members world) is the server's refusal:
        // answer false before any click.
        if super::spell_check::proved_unmet(&spell.need(), &selected) {
            return Begin::Done(false);
        }
        let obs = observed::with(NativeObservation::from_scene);
        cx.emit(script::cast::press_request(spell.component_id));
        Begin::Run(Self {
            polls_left: SETTLE_POLLS,
            start_here: obs.here,
            start_xp: obs.magic_xp,
        })
    }

    fn step(&mut self, _cx: &mut Cx<'_>) -> Step<bool> {
        let obs = observed::with(NativeObservation::from_scene);
        if !obs.ingame {
            return Step::Done(false);
        }
        if arrived(self.start_here, self.start_xp, obs.here, obs.magic_xp) {
            return Step::Done(true);
        }
        if self.polls_left == 0 {
            return Step::Done(false);
        }
        self.polls_left -= 1;
        Step::Wait
    }
}

fn arrived(
    start_here: Option<Tile>,
    start_xp: Option<i32>,
    here: Option<Tile>,
    xp: Option<i32>,
) -> bool {
    let (Some(before), Some(after), Some(xp_before), Some(xp_after)) =
        (start_here, here, start_xp, xp)
    else {
        return false;
    };
    after != before && xp_after > xp_before
}
