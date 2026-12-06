//! The stale-HP rule for a bite and its one survival log line. The step, the
//! walk guard and the combat machine share both, so they cannot drift. The
//! compatibility `eatSelectedFood` task ([`EatSelectedFood`]) bounds its
//! confirmation by the same rule.

use api::game_data::SelectedGameData;
use api::hostlog::{Category, Level};
use serde::Deserialize;
use serde_json::json;

use crate::bank::ops::BankRow;
use crate::combat::tables::FoodFact;
use crate::interact::InteractReq;
use crate::task::{item_offers, Host, SceneView, Start, Tick, Ticked};

/// Observed ticks, counted from the server tick that ran a bite, that a bite
/// may wait for its heal to show in the Hitpoints stat. It is the food's own
/// next-food delay: `consume.rs2:122-127` sets `%eat_delay` to
/// `map_clock + eat_delay_arg` and refuses a bite while
/// `%eat_delay >= map_clock`, so the next accepted bite is `eat_delay_arg + 1`
/// ticks later (`Schedule::admitted` uses the same number). A combo food has
/// no next-food clock; its `p_delay(message_delay)` plus the two ticks of
/// input lock after it (`Schedule::admitted`) is its delay, and a food with
/// neither delay is over in one tick.
pub(crate) fn heal_wait_ticks(food: &FoodFact) -> u16 {
    consume_wait_ticks(food.eat_delay_arg, food.message_delay)
}

/// [`heal_wait_ticks`] over a consume row's own delays: `eat_delay_arg` and
/// the consume message's `p_delay`.
pub fn consume_wait_ticks(eat_delay_arg: Option<i32>, message_delay: Option<i32>) -> u16 {
    let wait = match (eat_delay_arg, message_delay) {
        (Some(arg), _) => arg.saturating_add(1),
        (None, Some(delay)) => delay.saturating_add(2),
        (None, None) => 1,
    };
    u16::try_from(wait.max(1)).unwrap_or(u16::MAX)
}

/// What the Hitpoints stat has shown since a bite ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Heal {
    /// Hitpoints still read what they read before the bite and the bound is
    /// open: the last bite's heal is not seen, so Hitpoints are stale.
    Pending,
    /// Hitpoints rose: the heal landed.
    Rose,
    /// Hitpoints fell: a hit landed first, which is a reason to eat, not to
    /// wait.
    Fell,
    /// The bound passed with Hitpoints unchanged, for example a hit equal to
    /// the heal in the same tick.
    Unseen,
}

/// Judge the last bite from the current Hitpoints. `bite_ticks` counts
/// observed ticks since the server tick that ran the bite. Natural
/// regeneration can also move Hitpoints (`stat.rs2:58-60`); a caller asks
/// this only after the count drop showed the bite ran, so a regeneration
/// point cannot stand in for a bite that has not run.
pub(crate) fn heal(hp_before: i16, hp_now: i32, bite_ticks: u16, food: &FoodFact) -> Heal {
    if hp_now > i32::from(hp_before) {
        Heal::Rose
    } else if hp_now < i32::from(hp_before) {
        Heal::Fell
    } else if bite_ticks >= heal_wait_ticks(food) {
        Heal::Unseen
    } else {
        Heal::Pending
    }
}

/// How one bite ended, for its log line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// Hitpoints rose after the bite.
    Healed,
    /// Hitpoints fell after the bite: a hit landed first.
    Fell,
    /// The bound passed with Hitpoints unchanged.
    NoHeal,
    /// The server did not run the bite inside its observation window.
    NotRun,
}

impl Outcome {
    const fn name(self) -> &'static str {
        match self {
            Self::Healed => "healed",
            Self::Fell => "hp-fell",
            Self::NoHeal => "no-heal-seen",
            Self::NotRun => "not-run",
        }
    }
}

/// The owner of the bite, for its log line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Eater {
    Step,
    Guard,
    Combat,
}

impl Eater {
    const fn name(self) -> &'static str {
        match self {
            Self::Step => "step",
            Self::Guard => "guard",
            Self::Combat => "combat",
        }
    }
}

/// What a bite was chosen on, kept until its log line goes out: the critical
/// floor (the HP at or below which the next hit can kill and the bite is
/// taken whatever it overheals) and the danger the floors came from. Two
/// bytes: Hitpoints never pass 99 in revision 289, so both saturate, and the
/// danger byte keeps 255 for "unknown".
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Basis {
    critical: u8,
    danger: u8,
}

const DANGER_UNKNOWN: u8 = u8::MAX;

impl Basis {
    pub(crate) fn new(critical: i32, danger: Option<i32>) -> Self {
        Self {
            critical: u8::try_from(critical.max(0)).unwrap_or(u8::MAX),
            danger: danger.map_or(DANGER_UNKNOWN, |danger| {
                u8::try_from(danger.max(0)).unwrap_or(DANGER_UNKNOWN - 1)
            }),
        }
    }

    pub(crate) fn critical(self) -> i32 {
        i32::from(self.critical)
    }

    pub(crate) fn danger(self) -> Option<i32> {
        (self.danger != DANGER_UNKNOWN).then_some(i32::from(self.danger))
    }
}

/// One bite as the survival log line reports it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Bite {
    pub eater: Eater,
    pub outcome: Outcome,
    pub food_id: i32,
    pub heal: i32,
    pub hp_before: i32,
    pub hp_max: i32,
    pub basis: Basis,
    pub hp_after: i32,
}

impl Bite {
    /// The log text. Every field is a number except the owner, the outcome
    /// and an unknown danger.
    pub(crate) fn line(&self) -> String {
        let danger = self
            .basis
            .danger()
            .map_or_else(|| "unknown".to_owned(), |danger| danger.to_string());
        format!(
            "survival eat owner={} outcome={} food={} heal={} hp_before={} hp_max={} \
             danger={} critical_floor={} hp_after={}",
            self.eater.name(),
            self.outcome.name(),
            self.food_id,
            self.heal,
            self.hp_before,
            self.hp_max,
            danger,
            self.basis.critical(),
            self.hp_after,
        )
    }

    /// Emit the line once, at the end of the bite.
    pub(crate) fn log(&self) {
        api::host_log!(Category::NavEvent, Level::Info, "{}", self.line());
    }
}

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
            // The isolate wire carries Held by name; slot-exact Held is native-only.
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
