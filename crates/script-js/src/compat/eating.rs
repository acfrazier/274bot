//! The `eating` row: `eatSelectedFood` over [`script::survival::eat`]'s wait bound.

use crate::task::{Host, SceneView, Start, Tick, Ticked};
use api::game_data::SelectedGameData;
use script::bank::ops::item_offers;
use script::bank::ops::BankRow;
use script::interact::InteractReq;
use script::survival::eat::consume_wait_ticks;
use serde::Deserialize;
use serde_json::json;

use crate::compat::task_host;
use crate::machine::{Begin, Cx, Family, Step};
use crate::scene::selected_data::{selected_data, GAME_DATA_UNAVAILABLE};

/// `eatSelectedFood`'s callbacks: `status`, called synchronously.
pub const EAT_CALLBACKS: &[&str] = &["status"];
const EAT_STATUS: usize = 0;
/// [`EAT_CALLBACKS`] called without `await`.
pub const EAT_SYNC_HOOKS: &[usize] = &[EAT_STATUS];

/// How `eatSelectedFood` proves the bite (`eating.ts:25,30`).
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Confirm {
    /// Hitpoints rose.
    Heal,
    /// The food count fell or Hitpoints rose.
    Bite,
}

/// `eatSelectedFood(bot, food, confirm)`'s arguments.
#[derive(Deserialize)]
pub struct EatArgs {
    id: i32,
    slot: i32,
    name: String,
    confirm: Confirm,
}

#[derive(Clone, Copy)]
enum EatPhase {
    Status,
    Eat,
    Heal {
        before_hp: i32,
        due_tick: u64,
    },
    Bite {
        before_hp: i32,
        before_count: i32,
        due_tick: u64,
    },
}

/// `eatSelectedFood` (`eating.ts`): the status line, the slot-exact bite and
/// its confirmation. The confirmation is bounded by the food's own consume
/// delays ([`consume_wait_ticks`]), counted from the tick the bite went out
/// (`consume.rs2:115-134` applies the effect on the tick the server runs it).
pub struct EatSelectedFood {
    args: EatArgs,
    wait_ticks: u16,
    phase: EatPhase,
}

fn hitpoints<S: SceneView>(scene: &S) -> i32 {
    scene.hitpoints().map_or(0, |(effective, _)| effective)
}

/// `Skills.effective / Skills.level * 100`, rounded half up.
fn hp_percentage<S: SceneView>(scene: &S) -> f64 {
    scene
        .hitpoints()
        .filter(|&(_, base)| base > 0)
        .map_or(100.0, |(effective, base)| {
            (f64::from(effective) / f64::from(base) * 100.0 + 0.5).floor()
        })
}

fn count_by_id<S: SceneView>(scene: &S, id: i32) -> i32 {
    let Some(rows) = scene.inv() else {
        return 0;
    };
    rows.iter()
        .filter(|row| row.id() == id)
        .map(|row| row.count())
        .sum()
}

/// The name and held count of the slot-exact Eat row for `id`, when it offers Eat.
fn offered_bite<S: SceneView>(scene: &S, id: i32, slot: i32) -> Option<(String, i32)> {
    let row = scene
        .inv()?
        .iter()
        .find(|row| row.id() == id && row.slot() == Some(slot))?;
    item_offers(row, "Eat").then(|| {
        (
            row.name().unwrap_or_default().to_owned(),
            count_by_id(scene, id),
        )
    })
}

impl EatSelectedFood {
    /// Begin on the selected content: the food's consume row bounds the
    /// confirmation; an item without one is over in a tick.
    pub fn begin(args: EatArgs, data: &SelectedGameData) -> Start<Self, bool> {
        let (eat_delay, message_delay) = data
            .consumption_facts()
            .iter()
            .find(|fact| fact.item.id == args.id)
            .map_or((None, None), |fact| {
                (fact.eat_delay_arg, fact.message_delay)
            });
        Start::Run(Self {
            args,
            wait_ticks: consume_wait_ticks(eat_delay, message_delay),
            phase: EatPhase::Status,
        })
    }

    pub fn step<H: Host>(&mut self, host: &mut H) -> Ticked<bool, H> {
        let id = self.args.id;
        Ok(match self.phase {
            EatPhase::Status => self.status(host),
            EatPhase::Eat => return self.eat(host),
            EatPhase::Heal {
                before_hp,
                due_tick,
            } => host.observe(|scene| {
                if hitpoints(scene) > before_hp {
                    Tick::Done(true)
                } else if matches!(scene.tick(), Some(tick) if tick >= due_tick) {
                    Tick::Done(false)
                } else {
                    Tick::Wait
                }
            }),
            EatPhase::Bite {
                before_hp,
                before_count,
                due_tick,
            } => host.observe(|scene| {
                if count_by_id(scene, id) < before_count || hitpoints(scene) > before_hp {
                    Tick::Done(true)
                } else if matches!(scene.tick(), Some(tick) if tick >= due_tick) {
                    Tick::Done(false)
                } else {
                    Tick::Wait
                }
            }),
        })
    }

    /// The status line that opens the run; the next step waits for its settlement.
    fn status<H: Host>(&mut self, host: &mut H) -> Tick<bool, H::Thrown> {
        let percentage = host.observe(hp_percentage);
        self.phase = EatPhase::Eat;
        Tick::call(
            EAT_STATUS,
            vec![json!(format!(
                "eating {} ({percentage}% hp)",
                self.args.name
            ))],
        )
    }

    /// Read the slot-exact bite row, emit its Held request and choose the confirmation phase.
    fn eat<H: Host>(&mut self, host: &mut H) -> Ticked<bool, H> {
        if let Some(Err(thrown)) = host.reply() {
            return Ok(Tick::thrown(thrown));
        }
        let (id, slot) = (self.args.id, self.args.slot);
        let (before_hp, tick, bite) = host.observe(|scene| {
            (
                hitpoints(scene),
                scene.tick().unwrap_or_default(),
                offered_bite(scene, id, slot),
            )
        });
        let before_count = bite.map(|(name, count)| {
            host.emit(InteractReq::Held {
                name,
                action: "Eat".to_owned(),
                slot: None,
                target_item_id: None,
            });
            count
        });
        let due_tick = tick.saturating_add(u64::from(self.wait_ticks));
        self.phase = match (self.args.confirm, before_count) {
            (Confirm::Heal, _) => EatPhase::Heal {
                before_hp,
                due_tick,
            },
            (Confirm::Bite, Some(before_count)) => EatPhase::Bite {
                before_hp,
                before_count,
                due_tick,
            },
            (Confirm::Bite, None) => return Ok(Tick::Done(false)),
        };
        Ok(Tick::Wait)
    }
}

pub(crate) struct EatSelectedFoodRow(EatSelectedFood);

impl Family for EatSelectedFoodRow {
    const NAME: &'static str = "eating";
    const CALLBACKS: &'static [&'static str] = EAT_CALLBACKS;
    const SYNC_HOOKS: &'static [usize] = EAT_SYNC_HOOKS;
    const KICK_ON_START: bool = true;
    type Args = EatArgs;
    type Output = bool;

    fn begin(args: EatArgs, _: &mut Cx<'_>) -> Begin<Self> {
        let Some(data) = selected_data() else {
            return Begin::Refuse(GAME_DATA_UNAVAILABLE.into());
        };
        task_host::begin(EatSelectedFood::begin(args, &data), Self)
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        task_host::step(self.0.step(cx))
    }
}
