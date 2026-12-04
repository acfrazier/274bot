//! Rust-owned `eatSelectedFood` with hitpoint and bite confirmation.

use crate::machine::{Begin, Call, Cx, Family, Reply, Step};
use crate::scene::observed::{self, Scene};
use script::interact::InteractReq;
use serde::Deserialize;
use serde_json::json;

const STATUS: usize = 0;
// eating.ts:25,30. On 289 the held action uses the exact slot and applies
// the effect on that tick (consume.rs2:115–134); normal food's cooldown is 2 ticks.
const HEAL_WAIT_MS: u64 = 3_000;
const BITE_WAIT_TICKS: u64 = 2;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Confirm {
    Heal,
    Bite,
}

#[derive(Deserialize)]
pub(crate) struct EatArgs {
    id: i32,
    slot: i32,
    name: String,
    confirm: Confirm,
}

#[derive(Clone, Copy)]
enum Phase {
    Status,
    Eat,
    Heal {
        before_hp: i32,
    },
    Bite {
        before_hp: i32,
        before_count: i32,
        due_tick: u64,
    },
}

pub(crate) struct EatSelectedFood {
    args: EatArgs,
    phase: Phase,
}

fn hitpoints(scene: &Scene) -> i32 {
    scene
        .since_login()
        .stats()
        .and_then(|stats| stats.hitpoints)
        .map_or(0, |hp| hp.effective)
}

fn hp_percentage(scene: &Scene) -> f64 {
    scene
        .since_login()
        .stats()
        .and_then(|stats| stats.hitpoints)
        .filter(|hp| hp.base > 0)
        .map_or(100.0, |hp| {
            (f64::from(hp.effective) / f64::from(hp.base) * 100.0 + 0.5).floor()
        })
}

fn count_by_id(scene: &Scene, id: i32) -> i32 {
    scene.since_login().inv().map_or(0, |rows| {
        rows.iter()
            .filter(|row| row.id == id)
            .map(|row| row.count)
            .sum()
    })
}

impl Family for EatSelectedFood {
    const NAME: &'static str = "eating";
    const CALLBACKS: &'static [&'static str] = &["status"];
    const SYNC_HOOKS: &'static [usize] = &[STATUS];
    const KICK_ON_START: bool = true;
    type Args = EatArgs;
    type Output = bool;

    fn begin(args: EatArgs, _: &mut Cx<'_>) -> Begin<Self> {
        Begin::Run(Self {
            args,
            phase: Phase::Status,
        })
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        let id = self.args.id;
        match self.phase {
            Phase::Status => {
                let percentage = observed::with(hp_percentage);
                self.phase = Phase::Eat;
                Step::Call(Call {
                    hook: STATUS,
                    args: vec![json!(format!(
                        "eating {} ({percentage}% hp)",
                        self.args.name
                    ))],
                })
            }
            Phase::Eat => {
                if let Some(Reply::Threw(thrown)) = cx.reply() {
                    return Step::Fail(thrown);
                }
                let (before_hp, bite) = observed::with(|scene| {
                    let row = scene.since_login().inv().and_then(|rows| {
                        rows.iter()
                            .find(|row| row.id == id && row.slot == Some(self.args.slot))
                    });
                    let bite = row
                        .filter(|row| row.ops.iter().any(|op| op.eq_ignore_ascii_case("Eat")))
                        .and_then(|row| {
                            let result = matches!(self.args.confirm, Confirm::Bite).then(|| {
                                (count_by_id(scene, id), scene.tick().unwrap_or_default())
                            });
                            // The isolate wire carries Held by name; slot-exact Held is native-only.
                            cx.emit(InteractReq::Held {
                                name: row.name_or_empty().to_owned(),
                                action: "Eat".to_owned(),
                                slot: None,
                                target_item_id: None,
                            });
                            result
                        });
                    (hitpoints(scene), bite)
                });
                self.phase = match (self.args.confirm, bite) {
                    (Confirm::Heal, _) => {
                        cx.clock().arm(HEAL_WAIT_MS);
                        Phase::Heal { before_hp }
                    }
                    (Confirm::Bite, Some((before_count, tick))) => Phase::Bite {
                        before_hp,
                        before_count,
                        due_tick: tick.saturating_add(BITE_WAIT_TICKS),
                    },
                    (Confirm::Bite, None) => return Step::Done(false),
                };
                Step::Wait
            }
            Phase::Heal { before_hp } => {
                if observed::with(hitpoints) > before_hp {
                    Step::Done(true)
                } else if cx.clock().bound_reached() {
                    Step::Done(false)
                } else {
                    Step::Wait
                }
            }
            Phase::Bite {
                before_hp,
                before_count,
                due_tick,
            } => observed::with(|scene| {
                if count_by_id(scene, id) < before_count || hitpoints(scene) > before_hp {
                    Step::Done(true)
                } else if scene.tick().is_some_and(|tick| tick >= due_tick) {
                    Step::Done(false)
                } else {
                    Step::Wait
                }
            }),
        }
    }
}
