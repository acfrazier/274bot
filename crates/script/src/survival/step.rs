//! Per-runner survival decisions and the non-terminal survival hold.

use api::condition::{poison_math, Exposure, PoisonState};
use api::hostlog::{Category, Emit, Level};

use crate::combat::frame::Frame;
use crate::combat::policy::{self, EatChoice};
use crate::combat::schedule::{OpKind, Schedule};
use crate::combat::select;
use crate::combat::tables::{CombatTables, FoodFact};
use crate::combat::threats::ThreatSet;
use crate::gatherer::oneop::OneOpArgs;
use crate::native::ActionContext;
use crate::survival::cure::{cure_choice, CureDecision, CureInputs, CureWhy};
use crate::survival::eat;
use crate::survival::math::{self, NeedWhy, PoisonView, SurvivalNeed};
use crate::survival::StepHazard;

mod display;
mod sent;

/// The caller's eating floor and the selected step's own one-event damage.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Upkeep {
    pub eat_floor: i32,
    pub hazard: Option<StepHazard>,
}

impl Upkeep {
    pub const fn floor(eat_floor: i32) -> Self {
        Self {
            eat_floor,
            hazard: None,
        }
    }
}

/// The last survival decision published by the owning native runner.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SurvivalReport {
    pub decision: Decision,
    pub why: Option<CureWhy>,
    pub need: Option<SurvivalNeed>,
    pub tried: u8,
    pub owner: Owner,
}

const _: () = assert!(std::mem::size_of::<SurvivalReport>() <= 12);

impl SurvivalReport {
    /// Use a current guard or combat action in place of a deferred survival need.
    ///
    /// Keep the need details so the status row retains its reason.
    pub fn with_action(mut self, action: Option<Self>) -> Self {
        let Some(action) = action else {
            return self;
        };
        if matches!(self.decision, Decision::None | Decision::Needed)
            && matches!(action.decision, Decision::Drinking | Decision::Eating)
        {
            self.decision = action.decision;
            self.owner = action.owner;
        }
        self
    }
}

/// One current-frame survival outcome.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Decision {
    #[default]
    None,
    Drinking,
    Eating,
    Needed,
    Parked,
}

/// The owner that last ran the survival decision.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Owner {
    #[default]
    None,
    Guard,
    Combat,
    Step,
}

/// One runner action or the supply need that keeps the runner from work.
pub enum SurvivalWant {
    Nothing,
    Click(OneOpArgs),
    /// A held click is due, but the engine still delays the player after the
    /// last survival click it ran, so a click now would be dropped
    /// (`OpHeldHandler.ts:16-19`). The runner sends nothing and keeps its
    /// work held this tick.
    Hold,
    Need(SurvivalNeed),
}

/// Observed ticks after a survival click in which its server delays are
/// replayed into the decision schedule. It outlasts every delay that
/// [`Schedule::admitted`] sets for a drink, a Strange fruit or a food (the
/// longest is a food's `message_delay + 2`), and it keeps the 16-bit frame
/// ticks of [`Schedule`] far from their wrap.
const CLICK_REPLAY_TICKS: u64 = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClickKind {
    Drink,
    Fruit,
    Food,
}

/// Where the last survival click stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// The runner's op for this click is in flight. `watched` is set for a
    /// bite whose Hitpoints reading was known when it was sent: its heal is
    /// watched once the op settles.
    Awaiting { watched: bool },
    /// The op ended and nothing is watched.
    Ended,
    /// A bite ran (its count drop was seen) and its heal is watched.
    Landed,
    /// The bite's heal was seen, given up on, or the bite never ran, and its
    /// one log line is out.
    Judged,
}

/// The last held survival click the runner sent. `frame_tick` is the frame
/// tick the schedule replays it at: the frame the click was sent after, until
/// its op settles on the content's own signal, then the frame before the one
/// that first showed that signal (see [`SurvivalStep::record_settled`]).
/// `observed` holds the low 16 bits of the observed tick that bound the
/// replay. Both are compared by wrapping subtraction, so a reset of either
/// count ends the replay instead of extending it. Revision-289 item ids fit in
/// 16 bits.
///
/// A bite also carries the stale-HP watch: `hp_before` is the Hitpoints the
/// frame of the send showed and `basis` what the bite was chosen on (the
/// critical floor and the danger), both saturated to a byte.
#[derive(Debug, Clone, Copy)]
struct SentClick {
    kind: ClickKind,
    stage: Stage,
    frame_tick: u16,
    observed: u16,
    item_id: u16,
    hp_before: u8,
    basis: eat::Basis,
}

/// A runner's compact threat history, park and current report.
#[derive(Default)]
pub struct SurvivalStep {
    threats: ThreatSet,
    sent: Option<SentClick>,
    park: Option<SurvivalNeed>,
    last: SurvivalReport,
    /// What the bite `want` last returned was chosen on, for `record_sent`.
    bite_basis: eat::Basis,
}

const _: () = assert!(std::mem::size_of::<SurvivalStep>() <= 260);

impl SurvivalStep {
    /// Observe threats and choose the cure, bite, or park trigger for this frame.
    /// `upkeep` adds the caller's floor and the selected step's damage.
    pub fn want(&mut self, cx: &ActionContext<'_>, upkeep: Upkeep) -> SurvivalWant {
        let (Some(frame), Some(tables)) = (
            Frame::borrow(cx.snapshot()),
            crate::combat::guard::shared_tables_ref_for(cx.revision()),
        ) else {
            return self.idle();
        };
        let tick = frame.tick;
        self.threats.observe(&frame, tables, tick);
        let observed = low_ticks(cx.evidence().tick);
        let (schedule, replayed) = self.schedule(tick, observed, tables);
        let (hp, hp_max) = hitpoints(&frame);
        let heal_pending = self.heal_pending(hp, hp_max, tables, observed);
        if schedule.locked(tick) {
            // The drink's `p_delay(1)` (`consume_effects.rs2:124-126`,
            // `consume_messages.dbrow` `message_delay,1`) keeps the player
            // delayed through the next two server ticks (`PlayerOps.ts:376-378`,
            // `World.ts:692` clears it only after that tick's client input), so
            // the engine would drop any click sent now. Keep the report of the
            // click in flight.
            return SurvivalWant::Hold;
        }
        let facts = FrameFacts {
            frame: &frame,
            tables,
            tick,
            hp,
            hp_max,
            replayed,
            heal_pending,
        };
        let assessed = self.assess(cx, upkeep, &facts, &schedule);
        if let Some((args, decision)) = click(assessed.cure, frame.inventory) {
            self.last = assessed.report(decision);
            return SurvivalWant::Click(args);
        }
        if let Some(want) = self.bite_want(cx, &facts, &assessed, &schedule) {
            return want;
        }
        if let Some(need) = assessed.need {
            return self.need_want(cx, &facts, &assessed, need);
        }
        if self.park.is_some() {
            self.unpark(cx);
        }
        self.last = self.idle_report(assessed.cure);
        SurvivalWant::Nothing
    }

    /// Derive the frame's danger, poison and cure facts before choosing an action.
    fn assess(
        &self,
        cx: &ActionContext<'_>,
        upkeep: Upkeep,
        facts: &FrameFacts<'_, '_>,
        schedule: &Schedule,
    ) -> Assessed {
        let base = self.threats.danger(
            facts.frame,
            facts.tables,
            facts.tick,
            policy::Defences {
                shield: false,
                antifire: false,
            },
        );
        let hazard = upkeep
            .hazard
            .zip(facts.hp)
            .map(|(hazard, hp)| hazard.max_damage(hp, facts.hp_max));
        let danger = with_hazard(base, hazard);
        let burst = self
            .threats
            .burst(
                facts.frame,
                facts.tables,
                facts.tick,
                policy::Defences {
                    shield: false,
                    antifire: false,
                },
            )
            .map(|burst| burst.saturating_add(hazard.unwrap_or(0)));
        let exposure = math::exposure(&self.threats, facts.tables, facts.tick);
        let condition = cx.condition();
        let q_unknown = cx.poison_unknown_pulse();
        let outlook = condition.map(|condition| {
            poison_math::remaining(condition.poison, exposure, facts.tick, q_unknown)
        });
        let poison_fire = outlook.map_or(0, |outlook| i32::from(outlook.per_fire_now));
        let eat_floor = upkeep.eat_floor.max(hazard_floor(
            hazard,
            base.is_some(),
            facts.hp_max,
            poison_fire,
        ));
        let (cure, why) = Self::cure_for(cx, facts, schedule, danger, exposure, eat_floor);
        let eat_line = select::lines(danger, facts.hp_max)
            .with_poison(poison_fire)
            .eat
            .max(eat_floor);
        let need = math::survival_need(
            condition,
            danger,
            PoisonView {
                exposure,
                tick: facts.tick,
                q_unknown,
            },
            None,
            eat_line,
            survivable_at_full(hazard, facts.hp_max),
        );
        Assessed {
            danger,
            burst,
            base_known: base.is_some(),
            poison_fire,
            eat_floor,
            outlook_pending: outlook.is_some_and(|outlook| outlook.pending),
            cure,
            need,
            why,
        }
    }

    /// The cure choice for this frame and the reason it reports, from the
    /// frame's danger, exposure and eating floor.
    fn cure_for(
        cx: &ActionContext<'_>,
        facts: &FrameFacts<'_, '_>,
        schedule: &Schedule,
        danger: Option<i32>,
        exposure: Exposure,
        eat_floor: i32,
    ) -> (CureDecision, Option<CureWhy>) {
        let cure = cure_choice(
            &CureInputs {
                cond: cx.condition(),
                danger,
                exposure,
                policy: cx.cure_poison(),
                route_refused_for_poison: false,
                inventory: facts.frame.inventory,
                tables: facts.tables,
                schedule,
                clue_reserve: false,
                tick: facts.tick,
                q_unknown: cx.poison_unknown_pulse(),
                eat_floor,
            },
            cx.protected_items(),
        );
        let why = match cure {
            CureDecision::Drink { why, .. }
            | CureDecision::EatFruit { why, .. }
            | CureDecision::Needed { why, .. } => Some(why),
            CureDecision::None => None,
        };
        (cure, why)
    }

    /// The bite choice for this frame, or `None` when no bite applies and the
    /// survival need decides.
    fn bite_want(
        &mut self,
        cx: &ActionContext<'_>,
        facts: &FrameFacts<'_, '_>,
        assessed: &Assessed,
        schedule: &Schedule,
    ) -> Option<SurvivalWant> {
        let hp = facts.hp?;
        let timed = eat_bite(cx, facts, assessed, schedule);
        // A bite that only the next-food clock of the last survival click
        // holds back (`consume.rs2:122-127`) is still this tick's work.
        let waiting = timed.is_none()
            && facts.replayed
            && !schedule.ready(OpKind::Eat, facts.tick)
            && eat_bite(cx, facts, assessed, &Schedule::default()).is_some();
        if timed.is_none() && !waiting {
            return None;
        }
        self.last = assessed.report(Decision::Eating);
        if facts.heal_pending
            && policy::bite_tier(
                hp,
                facts.hp_max,
                assessed.danger,
                assessed.burst,
                assessed.poison_fire,
                assessed.eat_floor,
            ) != policy::BiteTier::Critical
        {
            return Some(SurvivalWant::Hold);
        }
        Some(timed.map_or(SurvivalWant::Hold, |(args, basis)| {
            self.bite_basis = basis;
            SurvivalWant::Click(args)
        }))
    }

    /// Report a supply need, or hold it back while the cure or a hit window
    /// keeps the runner from acting on it.
    fn need_want(
        &mut self,
        cx: &ActionContext<'_>,
        facts: &FrameFacts<'_, '_>,
        assessed: &Assessed,
        need: SurvivalNeed,
    ) -> SurvivalWant {
        let report_only = matches!(need, SurvivalNeed::Cure { .. })
            && cx.cure_poison() == crate::survival::CurePoison::Never;
        let pending_lethal = matches!(
            need,
            SurvivalNeed::Cure {
                why: NeedWhy::Lethal,
                ..
            }
        ) && assessed.outlook_pending;
        let held_allowed_cure = matches!(assessed.cure, CureDecision::Needed { held: true, .. });
        let unknown_window = !assessed.base_known
            && self.threats.has_unattributed_event(facts.tick)
            && !self.threats.has_overflow(facts.tick);
        self.last = SurvivalReport {
            decision: if self.park.is_some() {
                Decision::Parked
            } else {
                Decision::Needed
            },
            why: assessed.why,
            need: Some(need),
            tried: 0,
            owner: Owner::Step,
        };
        if self.park.is_none()
            && !report_only
            && !pending_lethal
            && !held_allowed_cure
            && !unknown_window
        {
            return SurvivalWant::Need(need);
        }
        SurvivalWant::Nothing
    }

    fn idle(&mut self) -> SurvivalWant {
        self.last = SurvivalReport::default();
        SurvivalWant::Nothing
    }

    /// The report of a frame that neither clicks nor needs supplies.
    fn idle_report(&self, cure: CureDecision) -> SurvivalReport {
        match cure {
            CureDecision::Needed { why, .. } => SurvivalReport {
                decision: Decision::Needed,
                why: Some(why),
                need: None,
                tried: 0,
                owner: Owner::Step,
            },
            _ if self.park.is_some() => SurvivalReport {
                decision: Decision::Parked,
                why: None,
                need: self.park,
                tried: 0,
                owner: Owner::Step,
            },
            _ => SurvivalReport::default(),
        }
    }

    /// An unpriced kind-1 hit in the threat set's current unknown window.
    pub(crate) fn unattributed_hit(&self, cx: &ActionContext<'_>) -> Option<i32> {
        let frame = Frame::borrow(cx.snapshot())?;
        if !self.threats.has_unattributed_event(frame.tick) {
            return None;
        }
        frame
            .hitmarks
            .iter()
            .filter(|mark| mark.kind == 1 && mark.cycle > frame.loop_cycle && mark.value > 0)
            .map(|mark| mark.value)
            .max()
    }

    /// No live threat row and no overflowed threat window: nothing is attacking
    /// the player, so a supply trip is not walked into a fight. Poison does not
    /// count; a cure is fetched while poisoned.
    pub(crate) fn unthreatened(&self, cx: &ActionContext<'_>) -> bool {
        Frame::borrow(cx.snapshot()).is_some_and(|frame| {
            !self.threats.has_overflow(frame.tick) && self.threats.iter(frame.tick).next().is_none()
        })
    }

    /// A quiet recovery bound excludes live rows, overflow and poison.
    /// The selected step's committed hit may occupy the unknown window.
    pub(crate) fn quiet_hazard_recovery(&self, cx: &ActionContext<'_>) -> bool {
        let Some(frame) = Frame::borrow(cx.snapshot()) else {
            return false;
        };
        !self.threats.has_overflow(frame.tick)
            && self.threats.iter(frame.tick).next().is_none()
            && cx.condition().is_some_and(|condition| {
                matches!(
                    condition.poison,
                    PoisonState::Clear | PoisonState::Immune { .. }
                )
            })
    }

    /// The runner defers this frame's click to a walk, a fight or a bank
    /// transfer's boundary (design A6.6): report the need, not a click in
    /// progress.
    pub fn defer(&mut self) {
        if matches!(self.last.decision, Decision::Drinking | Decision::Eating) {
            self.last.decision = Decision::Needed;
        }
    }

    pub fn parked(&self) -> Option<SurvivalNeed> {
        self.park
    }

    pub fn report(&self) -> SurvivalReport {
        self.last
    }

    /// Enter the runner-owned hold and record its transition once.
    pub fn park(&mut self, need: SurvivalNeed, cx: &ActionContext<'_>) {
        if self.park.is_none() {
            let (hp, remaining, q, widened) = self.log_context(cx);
            api::hostlog::emit(
                Emit {
                    category: Category::NavEvent,
                    level: Level::Info,
                    slot: None,
                    always_stderr: false,
                },
                format_args!(
                    "survival park need={need} hp={hp} R={remaining} q={q} widened={widened}"
                ),
            );
        }
        self.park = Some(need);
        self.last = SurvivalReport {
            decision: Decision::Parked,
            why: self.last.why,
            need: Some(need),
            tried: self.last.tried,
            owner: Owner::Step,
        };
    }

    /// Leave the hold after fresh evidence shows the need is gone.
    pub fn unpark(&mut self, cx: &ActionContext<'_>) {
        if self.park.take().is_some() {
            let (hp, remaining, _, _) = self.log_context(cx);
            api::hostlog::emit(
                Emit {
                    category: Category::NavEvent,
                    level: Level::Info,
                    slot: None,
                    always_stderr: false,
                },
                format_args!("survival unpark hp={hp} R={remaining}"),
            );
        }
        self.last = SurvivalReport::default();
    }

    fn log_context(&self, cx: &ActionContext<'_>) -> (i32, u16, u8, bool) {
        let condition = cx.condition();
        let Some(tables) = crate::combat::guard::shared_tables_ref_for(cx.revision()) else {
            return (
                condition.map_or(0, |condition| i32::from(condition.hp)),
                0,
                0,
                true,
            );
        };
        let snapshot = cx.snapshot();
        let tick = u16::try_from(cx.evidence().tick).unwrap_or(u16::MAX);
        let exposure = Frame::borrow(snapshot).map_or(Exposure::Unknown, |frame| {
            math::exposure(&self.threats, tables, frame.tick)
        });
        let q_unknown = cx.poison_unknown_pulse();
        let (hp, remaining, q, widened) = condition.map_or((0, 0, 0, true), |condition| {
            let outlook = poison_math::remaining(condition.poison, exposure, tick, q_unknown);
            let (q, widened) = match condition.poison {
                PoisonState::Onset { q, .. } => (q.unwrap_or(q_unknown), q.is_none()),
                PoisonState::Poisoned {
                    per_tick,
                    hit_since_mark,
                    ..
                } => (per_tick, hit_since_mark || exposure == Exposure::Unknown),
                _ => (0, exposure == Exposure::Unknown),
            };
            (i32::from(condition.hp), outlook.total, q, widened)
        });
        (hp, remaining, q, widened)
    }
}

/// The per-frame facts one `want` call derives once and its helpers share.
struct FrameFacts<'a, 'b> {
    frame: &'a Frame<'b>,
    tables: &'a CombatTables,
    tick: u16,
    hp: Option<i32>,
    hp_max: i32,
    /// Whether the last survival click's replayed delays are in force.
    replayed: bool,
    /// Whether the last bite's heal is still unseen and its bound is open.
    heal_pending: bool,
}

/// What one frame's survival assessment found, before an action is chosen.
struct Assessed {
    danger: Option<i32>,
    burst: Option<i32>,
    /// Whether the threat set gave a danger reading at all.
    base_known: bool,
    poison_fire: i32,
    eat_floor: i32,
    outlook_pending: bool,
    cure: CureDecision,
    need: Option<SurvivalNeed>,
    why: Option<CureWhy>,
}

impl Assessed {
    fn report(&self, decision: Decision) -> SurvivalReport {
        SurvivalReport {
            decision,
            why: self.why,
            need: self.need,
            tried: 0,
            owner: Owner::Step,
        }
    }
}

/// The danger with a selected step's hit added. The hit is a known damage even when the live
/// threats are unreadable, so the critical tier sees it.
fn with_hazard(base: Option<i32>, hazard: Option<i32>) -> Option<i32> {
    base.or(hazard.map(|_| 0))
        .map(|danger| danger.saturating_add(hazard.unwrap_or(0)))
}

/// The eating floor a selected step's hit sets: its own eat line, and the unknown-danger line
/// when the live threats cannot be read.
fn hazard_floor(hazard: Option<i32>, base_known: bool, hp_max: i32, poison_fire: i32) -> i32 {
    let Some(damage) = hazard else {
        return 0;
    };
    let line = select::lines(Some(damage), hp_max)
        .with_poison(poison_fire)
        .eat;
    if base_known {
        line
    } else {
        line.max(select::lines(None, hp_max).eat)
    }
}

/// Whether a selected step's hit leaves the player alive at full Hitpoints, so healing to
/// full is the way to survive it.
fn survivable_at_full(hazard: Option<i32>, hp_max: i32) -> bool {
    hazard.is_some_and(|damage| damage < hp_max)
}

/// The bite the policy would choose on the frame under `schedule`.
fn eat_bite(
    cx: &ActionContext<'_>,
    facts: &FrameFacts<'_, '_>,
    assessed: &Assessed,
    schedule: &Schedule,
) -> Option<(OneOpArgs, eat::Basis)> {
    let hp = facts.hp?;
    let choice = policy::eat_choice_excluding(
        facts.frame,
        facts.tables,
        schedule,
        policy::EatInputs {
            danger: assessed.danger,
            burst: assessed.burst,
            poison_fire: assessed.poison_fire,
            hp,
            hp_max: facts.hp_max,
            tick: facts.tick,
            eat_floor: assessed.eat_floor,
            top_up: false,
        },
        cx.protected_items(),
    )?;
    let args = eat_args(choice, facts.frame.inventory)?;
    Some((args, choice.basis))
}

fn click(
    cure: CureDecision,
    inventory: &[api::snapshot::ItemView],
) -> Option<(OneOpArgs, Decision)> {
    match cure {
        CureDecision::Drink { item, .. } => {
            let (name, count) = held_item(inventory, item)?;
            Some((OneOpArgs::drink(name, item, count), Decision::Drinking))
        }
        CureDecision::EatFruit { item, .. } => {
            let (name, count) = held_item(inventory, item)?;
            Some((OneOpArgs::cure_fruit(name, item, count), Decision::Eating))
        }
        CureDecision::None | CureDecision::Needed { .. } => None,
    }
}

fn eat_args(choice: EatChoice, inventory: &[api::snapshot::ItemView]) -> Option<OneOpArgs> {
    let item = choice.ordinary.or(choice.combo)?;
    let (name, count) = held_item(inventory, item)?;
    Some(OneOpArgs::eat(name, item, count))
}

/// The low 16 bits of an observed tick count.
fn low_ticks(tick: u64) -> u16 {
    (tick & u64::from(u16::MAX)) as u16
}

/// Effective and base Hitpoints of a frame; the effective one is unknown when
/// the stat row is absent.
fn hitpoints(frame: &Frame<'_>) -> (Option<i32>, i32) {
    let row = frame.stats.iter().find(|stat| stat.index == 3);
    (
        row.map(|stat| stat.effective),
        row.map_or(0, |stat| stat.base),
    )
}

fn clamp_hp(hp: i32) -> u8 {
    u8::try_from(hp.max(0)).unwrap_or(u8::MAX)
}

impl SentClick {
    /// This bite's survival log record, judged on `hp_after`.
    fn bite(
        &self,
        food: &FoodFact,
        outcome: eat::Outcome,
        hp_after: i32,
        hp_max: i32,
    ) -> eat::Bite {
        eat::Bite {
            eater: eat::Eater::Step,
            outcome,
            food_id: food.item_id,
            heal: food.heal,
            hp_before: i32::from(self.hp_before),
            hp_max,
            basis: self.basis,
            hp_after,
        }
    }
}

fn held_item(inventory: &[api::snapshot::ItemView], item_id: i32) -> Option<(&str, i32)> {
    let name = inventory
        .iter()
        .find(|row| row.def.id == item_id)?
        .def
        .name
        .as_deref()?;
    let count = inventory
        .iter()
        .filter(|row| row.def.id == item_id)
        .map(|row| row.count)
        .sum::<i32>();
    (count > 0).then_some((name, count))
}
