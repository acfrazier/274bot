//! `climbLadder(name, op, log)`: one click on the nearest ladder that offers
//! the op, then the wait for the player's level to change.

use super::{find_loc, Host, SceneView, Start, Tick, Ticked};
use script::bank::ops::LocRow;
use script::interact::InteractReq;
use serde::Deserialize;
use serde_json::json;

/// The callbacks: `log`, called synchronously.
pub const CALLBACKS: &[&str] = &["log"];
const LOG: usize = 0;
/// [`CALLBACKS`] called without `await`.
pub const SYNC_HOOKS: &[usize] = &[LOG];

/// Frozen `hopLadder` arrival wait.
pub const CLIMB_MS: u64 = 8_000;

#[derive(Deserialize)]
pub struct ClimbLadderArgs {
    name: String,
    op: String,
}

enum Phase {
    /// No ladder offers the op: log why, then fail.
    Missing(String),
    /// The click went out: wait for the level to change.
    Watch,
}

pub struct ClimbLadder {
    phase: Phase,
    before_level: Option<i32>,
}

impl ClimbLadder {
    pub fn begin<H: Host>(args: ClimbLadderArgs, host: &mut H) -> Start<Self, bool> {
        let ladder = host.observe(|scene| {
            find_loc(
                scene.locs().unwrap_or_default(),
                &args.name,
                &args.op,
                f64::MAX,
                None,
                scene.here(),
            )
        });
        let Some(ladder) = ladder else {
            if !host.has(LOG) {
                return Start::Refuse(
                    "climbLadder requires a log callback when no ladder is nearby".to_owned(),
                );
            }
            return Start::Run(Self {
                phase: Phase::Missing(format!("no '{}' offering '{}' nearby", args.name, args.op)),
                before_level: None,
            });
        };
        let before_level = host.observe(latest_level);
        let tile = ladder.tile();
        host.emit(InteractReq::Loc {
            x: tile.x,
            z: tile.z,
            level: tile.level,
            action: args.op,
            id: Some(ladder.id()),
        });
        host.arm(CLIMB_MS);
        Start::Run(Self {
            phase: Phase::Watch,
            before_level,
        })
    }

    pub fn step<H: Host>(&mut self, host: &mut H) -> Ticked<bool, H> {
        Ok(match &self.phase {
            Phase::Missing(message) => {
                host.ask(LOG, &[json!(message)])?;
                Tick::Done(false)
            }
            Phase::Watch => {
                let changed = host.observe(|scene| left_level(scene, self.before_level));
                if changed {
                    Tick::Done(true)
                } else if host.bound_reached() {
                    Tick::Done(false)
                } else {
                    Tick::Wait
                }
            }
        })
    }
}

/// The level of the tile the player last stood on, if known.
fn latest_level<S: SceneView>(scene: &S) -> Option<i32> {
    scene.latest_here().map(|tile| tile.level)
}

/// Whether the player has moved off the level `before` recorded at the ladder.
fn left_level<S: SceneView>(scene: &S, before: Option<i32>) -> bool {
    scene
        .latest_here()
        .is_some_and(|tile| Some(tile.level) != before)
}
