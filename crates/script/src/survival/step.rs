//! Per-runner survival decisions and the non-terminal survival hold.

use std::fmt;

use api::condition::{poison_math, Exposure, PoisonState};
use api::hostlog::{Category, Emit, Level};

use crate::combat::frame::Frame;
use crate::combat::policy::{self, EatChoice};
use crate::combat::schedule::{InputEffect, OpKind, Schedule};
use crate::combat::select;
use crate::combat::tables::{CombatTables, FoodFact};
use crate::combat::threats::ThreatSet;
use crate::gatherer::oneop::{OneOpArgs, OneOpKind};
use crate::native::ActionContext;
use crate::survival::cure::{cure_choice, CureDecision, CureInputs, CureWhy};
use crate::survival::eat;
use crate::survival::math::{self, NeedWhy, SurvivalNeed};
use crate::survival::StepHazard;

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

// The 64-bit baseline measured 192 bytes. The stale-HP watch adds the bite's
// Hitpoints and basis to the last click record and a basis to the step; the
// step measured 196 bytes before the basis grew to its danger, and a 260-byte ceiling
// keeps the 64 bytes of headroom.
const _: () = assert!(std::mem::size_of::<SurvivalStep>() <= 260);

impl SurvivalStep {
    /// Observe threats and choose the cure, bite, or park trigger for this frame.
    /// `upkeep` adds the caller's floor and the selected step's damage.
    pub fn want(&mut self, cx: &ActionContext<'_>, upkeep: Upkeep) -> SurvivalWant {
        let snapshot = cx.snapshot();
        let Some(frame) = Frame::borrow(snapshot) else {
            self.last = SurvivalReport::default();
            return SurvivalWant::Nothing;
        };
        let Some(tables) = crate::combat::guard::shared_tables_ref_for(cx.revision()) else {
            self.last = SurvivalReport::default();
            return SurvivalWant::Nothing;
        };
        let tick = frame.tick;
        self.threats.observe(&frame, tables, tick);
        let observed = low_ticks(cx.evidence().tick);
        let (schedule, replayed) = self.schedule(tick, observed, tables);
        let (hp, hp_max) = hitpoints(&frame);
        // The stale-HP rule: judge the last bite's heal on every frame, so its
        // one log line goes out even while the step holds for a lock.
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
        let base = self.threats.danger(&frame, tables, tick, false, false);
        let hazard = upkeep
            .hazard
            .zip(hp)
            .map(|(hazard, hp)| hazard.max_damage(hp, hp_max));
        let danger = base.map(|danger| danger.saturating_add(hazard.unwrap_or(0)));
        let burst = self
            .threats
            .burst(&frame, tables, tick, false, false)
            .map(|burst| burst.saturating_add(hazard.unwrap_or(0)));
        let exposure = math::exposure(&self.threats, tables, tick);
        let condition = cx.condition();
        let q_unknown = cx.poison_unknown_pulse();
        let outlook = condition
            .map(|condition| poison_math::remaining(condition.poison, exposure, tick, q_unknown));
        let poison_fire = outlook.map_or(0, |outlook| i32::from(outlook.per_fire_now));
        let hazard_floor = hazard.map_or(0, |damage| {
            select::lines(Some(damage), hp_max)
                .with_poison(poison_fire)
                .eat
        });
        let eat_floor = upkeep.eat_floor.max(hazard_floor);
        let cure = cure_choice(
            &CureInputs {
                cond: condition,
                danger,
                exposure,
                policy: cx.cure_poison(),
                route_refused_for_poison: false,
                inventory: frame.inventory,
                tables,
                schedule: &schedule,
                clue_reserve: false,
                tick,
                q_unknown,
                eat_floor,
            },
            cx.protected_items(),
        );
        let eat_line = select::lines(danger, hp_max)
            .with_poison(poison_fire)
            .eat
            .max(eat_floor);
        let need =
            math::survival_need(condition, danger, exposure, tick, q_unknown, None, eat_line);
        let why = match cure {
            CureDecision::Drink { why, .. }
            | CureDecision::EatFruit { why, .. }
            | CureDecision::Needed { why, .. } => Some(why),
            CureDecision::None => None,
        };
        if let Some((args, decision)) = click(cure, frame.inventory) {
            self.last = SurvivalReport {
                decision,
                why,
                need,
                tried: 0,
                owner: Owner::Step,
            };
            return SurvivalWant::Click(args);
        }
        if let Some(hp) = hp {
            let bite = |schedule: &Schedule| {
                policy::eat_choice_excluding(
                    &frame,
                    tables,
                    schedule,
                    policy::EatInputs {
                        danger,
                        burst,
                        poison_fire,
                        hp,
                        hp_max,
                        tick,
                        eat_floor,
                    },
                    cx.protected_items(),
                )
                .and_then(|choice| {
                    eat_args(choice, frame.inventory).map(|args| (args, choice.basis))
                })
            };
            let timed = bite(&schedule);
            // A bite that only the next-food clock of the last survival click
            // holds back (`consume.rs2:122-127`) is still this tick's work.
            let waiting = timed.is_none()
                && replayed
                && !schedule.ready(OpKind::Eat, tick)
                && bite(&Schedule::default()).is_some();
            if timed.is_some() || waiting {
                self.last = SurvivalReport {
                    decision: Decision::Eating,
                    why,
                    need,
                    tried: 0,
                    owner: Owner::Step,
                };
                // The last bite's heal is not seen yet, so the Hitpoints this
                // bite would be chosen on are stale: hold, never bite twice.
                // The critical tier is the exception: the next hit can kill,
                // so it eats as soon as the food clock allows (`timed` holds
                // only a bite the clock allows).
                if heal_pending
                    && policy::bite_tier(hp, hp_max, danger, burst, poison_fire, eat_floor)
                        != policy::BiteTier::Critical
                {
                    return SurvivalWant::Hold;
                }
                return timed.map_or(SurvivalWant::Hold, |(args, basis)| {
                    self.bite_basis = basis;
                    SurvivalWant::Click(args)
                });
            }
        }

        if let Some(need) = need {
            let report_only = matches!(need, SurvivalNeed::Cure { .. })
                && cx.cure_poison() == crate::survival::CurePoison::Never;
            let pending_lethal = matches!(
                need,
                SurvivalNeed::Cure {
                    why: NeedWhy::Lethal,
                    ..
                }
            ) && outlook.is_some_and(|outlook| outlook.pending);
            let held_allowed_cure = matches!(cure, CureDecision::Needed { held: true, .. });
            // Keep the fail-closed bite on a hit window, but do not cancel
            // work for a supply need that disappears at the next edge.
            let unknown_window = base.is_none()
                && self.threats.has_unattributed_event(tick)
                && !self.threats.has_overflow(tick);
            self.last = SurvivalReport {
                decision: if self.park.is_some() {
                    Decision::Parked
                } else {
                    Decision::Needed
                },
                why,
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
            return SurvivalWant::Nothing;
        }

        if need.is_none() && self.park.is_some() {
            self.unpark(cx);
        }

        self.last = match cure {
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
        };
        SurvivalWant::Nothing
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

    /// The server delays of the last survival click, replayed at its anchored
    /// frame tick. The runner's own `OneOp` waits for the click's effect, so
    /// the replayed operation is settled at once and only its delays remain.
    /// The second value is true when a click was replayed.
    fn schedule(&mut self, tick: u16, observed: u16, tables: &CombatTables) -> (Schedule, bool) {
        let mut schedule = Schedule::default();
        let Some(sent) = self.sent else {
            return (schedule, false);
        };
        let in_window = u64::from(observed.wrapping_sub(sent.observed)) <= CLICK_REPLAY_TICKS
            && u64::from(tick.wrapping_sub(sent.frame_tick)) <= CLICK_REPLAY_TICKS;
        if !in_window {
            self.sent = None;
            return (schedule, false);
        }
        match sent.kind {
            ClickKind::Drink => schedule.admitted(
                OpKind::Drink,
                sent.frame_tick,
                0,
                false,
                InputEffect::Standard,
            ),
            ClickKind::Fruit => schedule.admitted(
                OpKind::Drink,
                sent.frame_tick,
                0,
                false,
                InputEffect::CureFruit,
            ),
            ClickKind::Food => {
                let Some(food) = tables.food(i32::from(sent.item_id)) else {
                    self.sent = None;
                    return (schedule, false);
                };
                schedule.admitted(
                    OpKind::Eat,
                    sent.frame_tick,
                    0,
                    false,
                    InputEffect::Food(food),
                );
            }
        }
        schedule.settle(OpKind::Drink);
        schedule.settle(OpKind::Eat);
        (schedule, true)
    }

    /// Record a drink, Strange fruit or bite the runner has just sent, so the
    /// next decisions wait for the delays the engine applies to it: the
    /// drink's 3-tick lock (`combat/schedule.rs` `OpKind::Drink`) and a
    /// food's next-food clock (`consume.rs2:122-127`). Until the op settles,
    /// the delays count from the send frame: the engine runs the click in the
    /// next server tick at the earliest. Other operations (closing a page)
    /// leave the clocks unchanged and end the wait for the last click's
    /// effect, because the runner's op is now the other operation.
    pub fn record_sent(&mut self, kind: OneOpKind, cx: &ActionContext<'_>) {
        let (kind, item_id) = match kind {
            OneOpKind::Drink { item_id, .. } => (ClickKind::Drink, item_id),
            OneOpKind::CureFruit { item_id, .. } => (ClickKind::Fruit, item_id),
            OneOpKind::Eat { item_id, .. } => (ClickKind::Food, item_id),
            OneOpKind::Wear { .. }
            | OneOpKind::CloseModal
            | OneOpKind::CloseChat { .. }
            | OneOpKind::ContinueDialog => {
                if let Some(sent) = &mut self.sent {
                    if matches!(sent.stage, Stage::Awaiting { .. }) {
                        sent.stage = Stage::Ended;
                    }
                }
                return;
            }
        };
        let (Some(frame), Ok(item_id)) = (Frame::borrow(cx.snapshot()), u16::try_from(item_id))
        else {
            return;
        };
        let (hp, hp_max) = hitpoints(&frame);
        // A bite that is still unjudged when another click replaces it ends
        // here, so every bite logs once.
        self.close_bite(
            hp,
            hp_max,
            crate::combat::guard::shared_tables_ref_for(cx.revision()),
        );
        let bite = kind == ClickKind::Food;
        self.sent = Some(SentClick {
            kind,
            // A bite without a known Hitpoints reading has nothing to watch.
            stage: Stage::Awaiting {
                watched: bite && hp.is_some(),
            },
            item_id,
            frame_tick: frame.tick,
            observed: low_ticks(cx.evidence().tick),
            hp_before: clamp_hp(hp.unwrap_or(0)),
            basis: if bite {
                self.bite_basis
            } else {
                eat::Basis::default()
            },
        });
    }

    /// The stale-HP rule. After a bite ran (its count drop was seen), its heal
    /// must show in Hitpoints before the next bite: Hitpoints rising is the
    /// heal, Hitpoints falling is a hit that lands first (a reason to eat, not
    /// to wait), and the food's own delay bounds the wait
    /// ([`eat::heal_wait_ticks`]). The judgement logs the bite's one line.
    /// Returns true while the heal is unseen and the bound is open.
    fn heal_pending(
        &mut self,
        hp: Option<i32>,
        hp_max: i32,
        tables: &CombatTables,
        observed: u16,
    ) -> bool {
        let (Some(sent), Some(hp)) = (self.sent.as_mut(), hp) else {
            return false;
        };
        if sent.kind != ClickKind::Food || sent.stage != Stage::Landed {
            return false;
        }
        let Some(food) = tables.food(i32::from(sent.item_id)) else {
            sent.stage = Stage::Judged;
            return false;
        };
        // `sent.observed` is the frame before the server tick that ran the
        // bite (`record_settled`), so the bite ran one tick after it.
        let bite_ticks = observed.wrapping_sub(sent.observed).saturating_sub(1);
        let outcome = match eat::heal(i16::from(sent.hp_before), hp, bite_ticks, food) {
            eat::Heal::Pending => return true,
            eat::Heal::Rose => eat::Outcome::Healed,
            eat::Heal::Fell => eat::Outcome::Fell,
            eat::Heal::Unseen => eat::Outcome::NoHeal,
        };
        sent.stage = Stage::Judged;
        sent.bite(food, outcome, hp, hp_max).log();
        false
    }

    /// End the last bite if it is still being watched: a bite that ran and
    /// showed no heal logs `no-heal-seen`, one whose op never settled logs
    /// `not-run`.
    fn close_bite(&mut self, hp: Option<i32>, hp_max: i32, tables: Option<&CombatTables>) {
        let Some(sent) = self.sent.as_mut() else {
            return;
        };
        let outcome = match sent.stage {
            Stage::Landed => eat::Outcome::NoHeal,
            Stage::Awaiting { watched: true } => eat::Outcome::NotRun,
            _ => return,
        };
        sent.stage = Stage::Judged;
        let Some(food) = tables.and_then(|tables| tables.food(i32::from(sent.item_id))) else {
            return;
        };
        sent.bite(
            food,
            outcome,
            hp.unwrap_or(i32::from(sent.hp_before)),
            hp_max,
        )
        .log();
    }

    /// The runner's op for the last survival click has ended. `applied` is
    /// true when it settled on the content's own signal: the dose, fruit or
    /// food count drop. The consume script makes that change in the server
    /// tick that runs the click (`consume.rs2:122-127` sets `%eat_delay`
    /// there; `consume_effects.rs2:113-126` deletes the dose and calls
    /// `p_delay(1)` there). A Hitpoints rise is never that signal: natural
    /// regeneration also raises Hitpoints (`stat.rs2:58-60`), so `OneOp`
    /// settles a bite on the count drop alone. The first frame that shows
    /// the signal is the update of that server tick, and a click sent after
    /// frame `F` runs in tick `F + 1` at the earliest. So the click's delays
    /// are replayed as if it was sent after the frame before the signal: a
    /// drink run in tick `E` delays the player until `E + 2`
    /// (`PlayerOps.ts:376-379`), and the
    /// engine drops a held click run in `E + 1` or `E + 2`
    /// (`OpHeldHandler.ts:16-19`), so the first click it runs is sent after
    /// frame `E + 2`, which is the replayed lock's end. A signal that arrives
    /// late moves every clock with it. A click whose op ended without the
    /// signal keeps the send-frame clocks.
    pub fn record_settled(&mut self, applied: bool, cx: &ActionContext<'_>) {
        let Some(sent) = self
            .sent
            .as_mut()
            .filter(|sent| matches!(sent.stage, Stage::Awaiting { .. }))
        else {
            return;
        };
        let watched = sent.stage == Stage::Awaiting { watched: true };
        sent.stage = Stage::Ended;
        let Some(frame) = Frame::borrow(cx.snapshot()) else {
            return;
        };
        let (hp, hp_max) = hitpoints(&frame);
        let observed = low_ticks(cx.evidence().tick);
        let tables = crate::combat::guard::shared_tables_ref_for(cx.revision());
        if !applied {
            // A bite whose op ended without the count drop did not run.
            if watched {
                sent.stage = Stage::Judged;
                if let Some(food) = tables.and_then(|tables| tables.food(i32::from(sent.item_id))) {
                    sent.bite(food, eat::Outcome::NotRun, hp.unwrap_or(0), hp_max)
                        .log();
                }
            }
            return;
        }
        if watched {
            sent.stage = Stage::Landed;
        }
        sent.frame_tick = frame.tick.wrapping_sub(1);
        sent.observed = observed.wrapping_sub(1);
        // The frame that shows the count drop usually shows the heal too.
        if let Some(tables) = tables {
            self.heal_pending(hp, hp_max, tables, observed);
        }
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

impl fmt::Display for SurvivalNeed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SurvivalNeed::Cure { or_food, .. } if *or_food > 0 => {
                write!(f, "poisoned: would die; needs antipoison or {or_food} food")
            }
            SurvivalNeed::Cure { .. } => f.write_str("poisoned: would die; needs antipoison"),
            SurvivalNeed::Food { count, .. } => write!(f, "would die: needs {count} food"),
        }
    }
}

impl fmt::Display for SurvivalReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.decision {
            Decision::None => "None",
            Decision::Drinking => "Drinking",
            Decision::Eating => "Eating",
            Decision::Needed => "Needed",
            Decision::Parked => "Parked",
        })?;
        if let Some(need) = self.need {
            write!(f, ": {need}")?;
        } else if let Some(why) = self.why {
            f.write_str(match why {
                CureWhy::Emergency => ": emergency",
                CureWhy::Lethal => ": lethal",
                CureWhy::BelowLine => ": below eating line",
                CureWhy::RouteRefused => ": route refused",
                CureWhy::Always => ": always",
            })?;
        }
        Ok(())
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::tables::PotionKind;
    use crate::gatherer::oneop::OneOpKind;
    use crate::quester::families::tests::{
        local_player, with_tick, with_tick_without_selected_game_data,
    };
    use crate::survival::CurePoison;
    use api::condition::{
        BotCondition, CureDoses, FoodSummary, PoisonEvent, PoisonMemory, PoisonState, SessionMark,
    };
    use api::obj_names::ItemDefView;
    use api::selected::ClientRevision;
    use api::snapshot::{
        GameSnapshot, HitmarkView, HitmarksView, ItemActionFamily, ItemContainer, ItemView,
        StatView, WorldStateView, WorldTile,
    };

    fn condition(hp: u8, poison: PoisonState) -> BotCondition {
        BotCondition {
            tick: 20,
            session: SessionMark::Live,
            hp,
            hp_max: 99,
            hp_known: true,
            poison,
            poison_window: None,
            food: FoodSummary::default(),
            cures: CureDoses::default(),
            quiet_since: None,
            poison_armed_at: None,
        }
    }

    fn snapshot(inventory: Vec<ItemView>) -> GameSnapshot {
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        snapshot.seed_world(WorldStateView {
            map_base_x: 3200,
            map_base_z: 3200,
            members: true,
            ..WorldStateView::default()
        });
        snapshot.seed_local_player(local_player(WorldTile {
            x: 3200,
            z: 3200,
            level: 0,
        }));
        snapshot.seed_stats(vec![StatView {
            index: 3,
            name: "hitpoints".into(),
            base: 99,
            effective: 60,
            xp: 0,
            used: true,
        }]);
        snapshot.seed_inventory(inventory, 28);
        snapshot.seed_equipment(vec![]);
        snapshot.seed_npcs(vec![]);
        snapshot.seed_players(vec![]);
        snapshot.seed_projectiles(vec![]);
        snapshot.seed_varps(vec![]);
        snapshot.seed_hitmarks(HitmarksView {
            marks: [HitmarkView {
                value: 0,
                kind: 0,
                cycle: 0,
            }; 4],
            loop_cycle: 0,
        });
        snapshot
    }

    fn held(id: i32, name: &str) -> ItemView {
        ItemView {
            def: ItemDefView {
                id,
                name: Some(name.into()),
                stackable: false,
                members: true,
                base_value: 0,
                noted: false,
                certificate_link: -1,
                certificate_template: -1,
            },
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            slot: 0,
            count: 1,
            actions: Vec::new(),
            component_id: 0,
        }
    }

    fn dose_id() -> i32 {
        crate::combat::guard::shared_tables()
            .unwrap()
            .potion(PotionKind::Antipoison)
            .unwrap()
            .doses[0]
            .unwrap()
            .id
    }

    fn want(
        step: &mut SurvivalStep,
        snapshot: &GameSnapshot,
        condition: &BotCondition,
        policy: CurePoison,
        tick_number: u64,
    ) -> SurvivalWant {
        want_with_floor(step, snapshot, condition, policy, tick_number, 0)
    }

    fn want_with_floor(
        step: &mut SurvivalStep,
        snapshot: &GameSnapshot,
        condition: &BotCondition,
        policy: CurePoison,
        tick_number: u64,
        eat_floor: i32,
    ) -> SurvivalWant {
        let mut ledger = None;
        with_tick(snapshot, &mut ledger, tick_number, |tick| {
            tick.cx.condition = Some(*condition);
            tick.cx.poison_unknown_pulse = 11;
            tick.cx.cure_poison = policy;
            step.want(&tick.cx, Upkeep::floor(eat_floor))
        })
    }

    fn want_with_revision(
        step: &mut SurvivalStep,
        snapshot: &GameSnapshot,
        condition: &BotCondition,
        tick_number: u64,
        revision: ClientRevision,
    ) -> SurvivalWant {
        let mut ledger = None;
        with_tick(snapshot, &mut ledger, tick_number, |tick| {
            tick.cx.revision = revision;
            tick.cx.condition = Some(*condition);
            tick.cx.cure_poison = CurePoison::Never;
            step.want(&tick.cx, Upkeep::floor(GATHERER_FLOOR))
        })
    }

    /// The Gatherer's default eat floor for 99 Hitpoints
    /// (`gatherer/runner.rs` `survival_eat_floor`: half the base, rounded up).
    const GATHERER_FLOOR: i32 = 50;

    #[test]
    fn quiet_hazard_recovery_resumes_after_poison_expires() {
        let poison = PoisonMemory::from_state(PoisonState::Poisoned {
            per_tick: 1,
            last_mark: 20,
            hit_since_mark: false,
        });
        let step = SurvivalStep::default();
        let snapshot = snapshot(Vec::new());
        let poisoned = poison.transition(PoisonEvent::Tick { tick: 169 }).state;
        let mut before_ledger = None;
        let blocked =
            with_tick_without_selected_game_data(&snapshot, &mut before_ledger, 169, |tick| {
                tick.cx.condition = Some(condition(5, poisoned));
                step.quiet_hazard_recovery(&tick.cx)
            });
        assert!(!blocked);

        let cleared = poison.transition(PoisonEvent::Tick { tick: 170 }).state;
        assert_eq!(cleared, PoisonState::Clear);
        let mut after_ledger = None;
        let resumed =
            with_tick_without_selected_game_data(&snapshot, &mut after_ledger, 170, |tick| {
                tick.cx.condition = Some(condition(5, cleared));
                step.quiet_hazard_recovery(&tick.cx)
            });
        assert!(resumed);
    }

    #[test]
    fn survival_step_parks_on_need_not_on_cure_reason() {
        if !api::test_support::game_data_available() {
            return;
        }
        let condition = condition(
            5,
            PoisonState::Onset {
                since: 20,
                q: Some(11),
                hit_since_line: false,
            },
        );
        let snapshot = snapshot(vec![]);
        let want = want(
            &mut SurvivalStep::default(),
            &snapshot,
            &condition,
            CurePoison::WhenNeeded,
            20,
        );
        assert!(matches!(
            want,
            SurvivalWant::Need(SurvivalNeed::Cure {
                why: NeedWhy::Emergency,
                ..
            })
        ));
    }

    #[test]
    fn survival_step_drink_precedes_emergency_bite() {
        if !api::test_support::game_data_available() {
            return;
        }
        let id = dose_id();
        let condition = condition(
            5,
            PoisonState::Onset {
                since: 20,
                q: Some(11),
                hit_since_line: false,
            },
        );
        let snapshot = snapshot(vec![held(id, "antipoison")]);
        let mut step = SurvivalStep::default();
        let want = want(&mut step, &snapshot, &condition, CurePoison::WhenNeeded, 20);
        let SurvivalWant::Click(args) = want else {
            panic!("a held cure must precede emergency food");
        };
        assert_eq!(
            args.kind,
            OneOpKind::Drink {
                item_id: id,
                before_doses: 1
            }
        );
        assert_eq!(step.report().decision, Decision::Drinking);
    }

    #[test]
    fn survival_step_lethal_waits_for_latch() {
        if !api::test_support::game_data_available() {
            return;
        }
        let mut condition = condition(
            60,
            PoisonState::Onset {
                since: 20,
                q: None,
                hit_since_line: false,
            },
        );
        let snapshot = snapshot(vec![]);
        let mut step = SurvivalStep::default();
        assert!(matches!(
            want(&mut step, &snapshot, &condition, CurePoison::WhenNeeded, 20),
            SurvivalWant::Nothing
        ));
        assert_eq!(step.report().decision, Decision::Needed);

        condition.poison = PoisonState::Poisoned {
            per_tick: 11,
            last_mark: 20,
            hit_since_mark: false,
        };
        assert!(matches!(
            want(&mut step, &snapshot, &condition, CurePoison::WhenNeeded, 21),
            SurvivalWant::Need(SurvivalNeed::Cure {
                why: NeedWhy::Lethal,
                ..
            })
        ));
    }

    fn lobster() -> ItemView {
        let id = crate::combat::guard::shared_tables()
            .unwrap()
            .selected()
            .item_by_alias("lobster")
            .unwrap()
            .id;
        held(id, "Lobster")
    }

    fn low_hp_snapshot(inventory: Vec<ItemView>) -> GameSnapshot {
        let mut snapshot = snapshot(inventory);
        snapshot.seed_stats(vec![StatView {
            index: 3,
            name: "hitpoints".into(),
            base: 99,
            effective: 5,
            xp: 0,
            used: true,
        }]);
        snapshot
    }

    #[test]
    fn survival_step_eats_only_surplus_above_the_declared_food_quantity() {
        if !api::test_support::game_data_available() {
            return;
        }
        let food_id = lobster().def.id;
        let condition = condition(5, PoisonState::Clear);
        for (held, reserved) in [(1, 0), (1, 1), (8, 4), (4, 4)] {
            let pack = (0..held)
                .map(|slot| ItemView { slot, ..lobster() })
                .collect();
            let snapshot = low_hp_snapshot(pack);
            let mut step = SurvivalStep::default();
            let mut ledger = None;
            let next = with_tick(&snapshot, &mut ledger, 20, |tick| {
                tick.cx.condition = Some(condition);
                tick.cx.cure_poison = CurePoison::Never;
                tick.cx.protected_items =
                    Some(std::sync::Arc::from([crate::combat::FoodReserve {
                        id: food_id,
                        qty: reserved,
                    }]));
                step.want(&tick.cx, Upkeep::floor(GATHERER_FLOOR))
            });
            if held <= reserved as i32 {
                assert!(
                    matches!(next, SurvivalWant::Need(SurvivalNeed::Food { .. })),
                    "required quest food is a supply need, not a bite"
                );
            } else {
                assert!(
                    matches!(next, SurvivalWant::Click(args)
                        if matches!(args.kind, OneOpKind::Eat { item_id, .. } if item_id == food_id)),
                    "surplus of the same food remains an available bite"
                );
            }
        }
    }

    #[test]
    fn survival_food_uses_the_active_revision_combat_tables() {
        if !api::test_support::game_data_available() {
            return;
        }
        let Ok(selected) = api::game_data::for_revision(ClientRevision::R377) else {
            eprintln!("Skipping survival R377 food test: local game data is unavailable");
            return;
        };
        assert_eq!(selected.item_by_alias("peach").unwrap().id, 6883);
        let peach = crate::combat::guard::shared_tables_ref_for(ClientRevision::R377)
            .and_then(|tables| tables.food(6883))
            .expect("R377 Peach is a combat food");
        assert_eq!(peach.heal, 8);

        let snapshot = low_hp_snapshot(vec![held(6883, "Peach")]);
        let condition = condition(5, PoisonState::Clear);
        let mut r377_step = SurvivalStep::default();
        assert!(matches!(
            want_with_revision(
                &mut r377_step,
                &snapshot,
                &condition,
                20,
                ClientRevision::R377
            ),
            SurvivalWant::Click(OneOpArgs {
                kind: OneOpKind::Eat { item_id: 6883, .. },
                ..
            })
        ));

        let mut r289_step = SurvivalStep::default();
        assert!(!matches!(
            want_with_revision(
                &mut r289_step,
                &snapshot,
                &condition,
                20,
                ClientRevision::R289
            ),
            SurvivalWant::Click(OneOpArgs {
                kind: OneOpKind::Eat { item_id: 6883, .. },
                ..
            })
        ));
    }

    fn record(step: &mut SurvivalStep, snapshot: &GameSnapshot, kind: OneOpKind, tick: u64) {
        let mut ledger = None;
        with_tick(snapshot, &mut ledger, tick, |tick| {
            step.record_sent(kind, &tick.cx)
        });
    }

    /// A cure and a bite due together (design A6.4): after the drink the step
    /// holds the bite through the drink's lock (Argon review finding 3). The
    /// drink's `p_delay(1)` delays the player through the next two server
    /// ticks (`consume_effects.rs2:124-126`, `consume_messages.dbrow`
    /// `message_delay,1`, `PlayerOps.ts:376-378`), and the engine drops a
    /// held click while delayed (`OpHeldHandler.ts:16-19`).
    #[test]
    fn survival_step_holds_the_bite_through_the_drink_lock() {
        if !api::test_support::game_data_available() {
            return;
        }
        let id = dose_id();
        let cured = condition(5, PoisonState::Immune { until_lower: 80 });
        let snapshot = low_hp_snapshot(vec![lobster()]);
        let mut step = SurvivalStep::default();
        record(
            &mut step,
            &snapshot,
            OneOpKind::Drink {
                item_id: id,
                before_doses: 1,
            },
            20,
        );
        for tick in 21..=22 {
            assert!(
                matches!(
                    want_with_floor(
                        &mut step,
                        &snapshot,
                        &cured,
                        CurePoison::WhenNeeded,
                        tick,
                        GATHERER_FLOOR
                    ),
                    SurvivalWant::Hold
                ),
                "tick {tick}"
            );
        }
        let SurvivalWant::Click(args) = want_with_floor(
            &mut step,
            &snapshot,
            &cured,
            CurePoison::WhenNeeded,
            23,
            GATHERER_FLOOR,
        ) else {
            panic!("the bite follows the drink lock");
        };
        assert!(matches!(args.kind, OneOpKind::Eat { .. }));
        assert_eq!(step.report().decision, Decision::Eating);
    }

    /// Two bites in a row: the second waits for the server's next-food clock
    /// (`consume.rs2:122-127` returns without eating while
    /// `%eat_delay >= map_clock`), and the step holds the runner meanwhile.
    #[test]
    fn survival_step_holds_a_second_bite_for_the_next_food_clock() {
        if !api::test_support::game_data_available() {
            return;
        }
        let food = lobster();
        let delay = crate::combat::guard::shared_tables()
            .unwrap()
            .food(food.def.id)
            .unwrap()
            .eat_delay_arg
            .expect("lobster uses the shared next-food clock");
        let ready = 20 + u64::try_from(delay).unwrap() + 1;
        let cured = condition(5, PoisonState::Clear);
        let snapshot = low_hp_snapshot(vec![food.clone(), food.clone()]);
        let mut step = SurvivalStep::default();
        record(
            &mut step,
            &snapshot,
            OneOpKind::Eat {
                item_id: food.def.id,
                before_count: 3,
            },
            20,
        );
        for tick in 21..ready {
            assert!(
                matches!(
                    want_with_floor(
                        &mut step,
                        &snapshot,
                        &cured,
                        CurePoison::WhenNeeded,
                        tick,
                        GATHERER_FLOOR
                    ),
                    SurvivalWant::Hold
                ),
                "tick {tick}"
            );
        }
        assert!(matches!(
            want_with_floor(
                &mut step,
                &snapshot,
                &cured,
                CurePoison::WhenNeeded,
                ready,
                GATHERER_FLOOR
            ),
            SurvivalWant::Click(OneOpArgs {
                kind: OneOpKind::Eat { .. },
                ..
            })
        ));
    }

    fn settled(step: &mut SurvivalStep, snapshot: &GameSnapshot, applied: bool, tick: u64) {
        let mut ledger = None;
        with_tick(snapshot, &mut ledger, tick, |tick| {
            step.record_settled(applied, &tick.cx)
        });
    }

    fn with_hitpoints(mut snapshot: GameSnapshot, effective: i32) -> GameSnapshot {
        snapshot.seed_stats(vec![StatView {
            index: 3,
            name: "hitpoints".into(),
            base: 99,
            effective,
            xp: 0,
            used: true,
        }]);
        snapshot
    }

    /// Two bites in a row without an observed heal do not happen. The count
    /// drop shows the first bite ran in tick 21, but Hitpoints still read 5,
    /// so the Hitpoints a second bite would be chosen on are stale. The
    /// next-food clock (`consume.rs2:122-127`, `eat_delay_arg + 1` ticks after
    /// the bite) opens at tick 23; the heal wait counts from the bite too and
    /// ends one tick later, so the second bite is held at tick 23 and sent at
    /// tick 24. The same bite is sent at tick 23 once the heal shows (HP rose)
    /// or a hit lands first (HP fell).
    #[test]
    fn survival_step_holds_a_second_bite_until_the_first_heal_is_observed() {
        if !api::test_support::game_data_available() {
            return;
        }
        let food = lobster();
        let cured = condition(5, PoisonState::Clear);
        let before = low_hp_snapshot(vec![food.clone(), food.clone()]);
        for (name, hp_after, second_bite_at) in [
            ("heal not observed", 5, 24),
            ("heal observed", 17, 23),
            ("hit first", 2, 23),
        ] {
            let after = with_hitpoints(low_hp_snapshot(vec![food.clone()]), hp_after);
            let mut step = SurvivalStep::default();
            let SurvivalWant::Click(first) = want_with_floor(
                &mut step,
                &before,
                &cured,
                CurePoison::WhenNeeded,
                20,
                GATHERER_FLOOR,
            ) else {
                panic!("{name}: the first bite is chosen");
            };
            record(&mut step, &before, first.kind, 20);
            settled(&mut step, &after, true, 21);
            for tick in 21..second_bite_at {
                assert!(
                    matches!(
                        want_with_floor(
                            &mut step,
                            &after,
                            &cured,
                            CurePoison::WhenNeeded,
                            tick,
                            GATHERER_FLOOR
                        ),
                        SurvivalWant::Hold
                    ),
                    "{name}: held at tick {tick}"
                );
            }
            assert!(
                matches!(
                    want_with_floor(
                        &mut step,
                        &after,
                        &cured,
                        CurePoison::WhenNeeded,
                        second_bite_at,
                        GATHERER_FLOOR
                    ),
                    SurvivalWant::Click(OneOpArgs {
                        kind: OneOpKind::Eat { .. },
                        ..
                    })
                ),
                "{name}: the second bite at tick {second_bite_at}"
            );
            assert_eq!(
                step.sent.map(|sent| sent.stage),
                Some(Stage::Judged),
                "{name}: the first bite is judged and logged once"
            );
        }
    }

    /// The critical tier never waits for the last heal. At 1/99 with no threat
    /// in view the danger is zero and the critical floor is 1, so 1 Hitpoint
    /// is critical: the second bite goes out at tick 23, as soon as the
    /// next-food clock opens, with Hitpoints still unchanged. The caution-tier
    /// twin above holds the same bite until tick 24.
    #[test]
    fn survival_step_critical_bite_does_not_wait_for_the_last_heal() {
        if !api::test_support::game_data_available() {
            return;
        }
        let food = lobster();
        let cured = condition(1, PoisonState::Clear);
        let before = with_hitpoints(low_hp_snapshot(vec![food.clone(), food.clone()]), 1);
        let after = with_hitpoints(low_hp_snapshot(vec![food.clone()]), 1);
        let mut step = SurvivalStep::default();
        let SurvivalWant::Click(first) = want_with_floor(
            &mut step,
            &before,
            &cured,
            CurePoison::WhenNeeded,
            20,
            GATHERER_FLOOR,
        ) else {
            panic!("the first bite is chosen");
        };
        record(&mut step, &before, first.kind, 20);
        settled(&mut step, &after, true, 21);
        for tick in 21..23 {
            assert!(
                matches!(
                    want_with_floor(
                        &mut step,
                        &after,
                        &cured,
                        CurePoison::WhenNeeded,
                        tick,
                        GATHERER_FLOOR
                    ),
                    SurvivalWant::Hold
                ),
                "the next-food clock holds the bite at tick {tick}"
            );
        }
        assert!(
            matches!(
                want_with_floor(
                    &mut step,
                    &after,
                    &cured,
                    CurePoison::WhenNeeded,
                    23,
                    GATHERER_FLOOR
                ),
                SurvivalWant::Click(OneOpArgs {
                    kind: OneOpKind::Eat { .. },
                    ..
                })
            ),
            "a critical bite at tick 23 does not wait for the unseen heal"
        );
    }

    /// A bite whose op ended without the count drop never ran: nothing is
    /// watched, and the second bite follows the send-frame clock.
    #[test]
    fn survival_step_does_not_wait_for_a_heal_of_a_bite_that_never_ran() {
        if !api::test_support::game_data_available() {
            return;
        }
        let food = lobster();
        let cured = condition(5, PoisonState::Clear);
        let snapshot = low_hp_snapshot(vec![food.clone(), food.clone()]);
        let mut step = SurvivalStep::default();
        record(
            &mut step,
            &snapshot,
            OneOpKind::Eat {
                item_id: food.def.id,
                before_count: 2,
            },
            20,
        );
        settled(&mut step, &snapshot, false, 28);
        assert_eq!(step.sent.map(|sent| sent.stage), Some(Stage::Judged));
        // The send-frame clock is long past, so the retry goes out at once.
        assert!(matches!(
            want_with_floor(
                &mut step,
                &snapshot,
                &cured,
                CurePoison::WhenNeeded,
                29,
                GATHERER_FLOOR
            ),
            SurvivalWant::Click(OneOpArgs {
                kind: OneOpKind::Eat { .. },
                ..
            })
        ));
    }

    /// The survival step keeps the danger floor of the bite it chose for the
    /// log line and chooses no bite above it for a caller floor alone when the
    /// heal does not fit: 95/99 with a caller floor of 96 spends nothing.
    #[test]
    fn survival_step_spends_no_food_above_the_danger_floor_when_the_heal_does_not_fit() {
        if !api::test_support::game_data_available() {
            return;
        }
        let cured = condition(95, PoisonState::Clear);
        let snapshot = with_hitpoints(low_hp_snapshot(vec![lobster()]), 95);
        let mut step = SurvivalStep::default();
        assert!(!matches!(
            want_with_floor(&mut step, &snapshot, &cured, CurePoison::WhenNeeded, 20, 96),
            SurvivalWant::Click(_)
        ));
        // 87/99 holds the 12-point heal, so the same caller floor bites.
        let snapshot = with_hitpoints(low_hp_snapshot(vec![lobster()]), 87);
        let SurvivalWant::Click(args) =
            want_with_floor(&mut step, &snapshot, &cured, CurePoison::WhenNeeded, 20, 96)
        else {
            panic!("87/99 holds the lobster's heal");
        };
        assert!(matches!(args.kind, OneOpKind::Eat { .. }));
    }

    /// Strange fruit cures poison and heals nothing (`strange_fruit.rs2:1-12`).
    /// Its op settles on the count drop alone with the drink's three-tick
    /// bound, so natural regeneration cannot settle it (Argon review
    /// finding 12).
    #[test]
    fn survival_step_eats_strange_fruit_as_a_count_settled_cure() {
        if !api::test_support::game_data_available() {
            return;
        }
        let fruit = crate::combat::guard::shared_tables()
            .unwrap()
            .selected()
            .item_by_alias("macro_triffidfruit")
            .unwrap()
            .id;
        let poisoned = condition(
            5,
            PoisonState::Onset {
                since: 20,
                q: Some(11),
                hit_since_line: false,
            },
        );
        let snapshot = snapshot(vec![held(fruit, "Strange fruit")]);
        let mut step = SurvivalStep::default();
        let SurvivalWant::Click(args) =
            want(&mut step, &snapshot, &poisoned, CurePoison::WhenNeeded, 20)
        else {
            panic!("a held Strange fruit is a cure");
        };
        assert_eq!(
            args.kind,
            OneOpKind::CureFruit {
                item_id: fruit,
                before_count: 1
            }
        );
        assert_eq!(args.bound_ticks, 3);
    }

    #[test]
    fn survival_step_never_policy_reports_only() {
        if !api::test_support::game_data_available() {
            return;
        }
        let id = dose_id();
        let condition = condition(
            5,
            PoisonState::Onset {
                since: 20,
                q: Some(11),
                hit_since_line: false,
            },
        );
        let snapshot = snapshot(vec![held(id, "antipoison")]);
        let mut step = SurvivalStep::default();
        assert!(matches!(
            want(&mut step, &snapshot, &condition, CurePoison::Never, 20),
            SurvivalWant::Nothing
        ));
        assert_eq!(step.report().decision, Decision::Needed);
        assert!(step.report().need.is_some());
        assert!(step.parked().is_none());
    }
    #[test]
    fn survival_need_uses_poison_raised_eat_line_for_food_credit() {
        if !api::test_support::game_data_available() {
            return;
        }
        let mut condition = condition(
            13,
            PoisonState::Poisoned {
                per_tick: 11,
                last_mark: 20,
                hit_since_mark: false,
            },
        );
        condition.hp_max = 20;
        let mut snapshot = snapshot(vec![]);
        snapshot.seed_stats(vec![StatView {
            index: 3,
            name: "hitpoints".into(),
            base: 20,
            effective: 13,
            xp: 0,
            used: true,
        }]);
        // SURVIVAL-DESIGN-1022/design-final.md:A7:642-643 gives the remaining
        // poison total and the ceiling quantity rule. Content queues
        // ceil(poison/5) then decrements (`content/scripts/skill_combat/scripts/poison.rs2:20-30`):
        // R0(54) = 5*(1+...+10) + 4*11 = 319.
        // With p=11, eat_line=12, cap=20-12=8, and deficit=319-13+1=307.
        // Therefore ceil(307/8)=39 food.
        assert!(matches!(
            want(
                &mut SurvivalStep::default(),
                &snapshot,
                &condition,
                CurePoison::WhenNeeded,
                0
            ),
            SurvivalWant::Need(SurvivalNeed::Cure {
                or_food: 39,
                why: NeedWhy::Lethal,
                ..
            })
        ));
    }

    fn hazard_constant(damage: i8) -> StepHazard {
        StepHazard {
            of: crate::survival::HazardStat::None,
            mul: 0,
            div: 1,
            plus: damage,
            cap: None,
        }
    }

    fn hazard_frame(inventory: Vec<ItemView>, hp: u8, tick: u64) -> GameSnapshot {
        let mut snapshot = snapshot(inventory);
        snapshot.seed_tick(tick as u32);
        snapshot.seed_stats(vec![StatView {
            index: 3,
            name: "hitpoints".into(),
            base: 40,
            effective: i32::from(hp),
            xp: 0,
            used: true,
        }]);
        snapshot
    }

    fn hazard_want(
        step: &mut SurvivalStep,
        snapshot: &GameSnapshot,
        hp: u8,
        poison: PoisonState,
        hazard: Option<StepHazard>,
        tick: u64,
    ) -> SurvivalWant {
        let mut condition = condition(hp, poison);
        condition.hp_max = 40;
        let mut ledger = None;
        with_tick(snapshot, &mut ledger, tick, |native| {
            native.cx.condition = Some(condition);
            native.cx.cure_poison = CurePoison::WhenNeeded;
            step.want(
                &native.cx,
                Upkeep {
                    eat_floor: 0,
                    hazard,
                },
            )
        })
    }

    fn seed_hazard_hit(snapshot: &mut GameSnapshot, damage: i32) {
        let mut marks = [HitmarkView {
            value: 0,
            kind: 0,
            cycle: 0,
        }; 4];
        marks[0] = HitmarkView {
            value: damage,
            kind: 1,
            cycle: 630,
        };
        snapshot.seed_hitmarks(HitmarksView {
            marks,
            loop_cycle: 600,
        });
    }

    fn seed_scorpions(snapshot: &mut GameSnapshot, count: usize) {
        let world = crate::combat_session::tests::World::new("scorpion");
        let template = world.snapshot.npcs()[0].clone();
        let at = WorldTile {
            x: 3201,
            z: 3200,
            level: 0,
        };
        snapshot.seed_npcs(
            (0..count)
                .map(|index| api::snapshot::NpcView {
                    index: index + 1,
                    tile: at,
                    network: at,
                    target: Some(api::snapshot::ActorTargetView {
                        kind: api::snapshot::ActorKind::Player,
                        index: 0,
                    }),
                    in_combat: true,
                    ..template.clone()
                })
                .collect(),
        );
    }

    #[test]
    fn survival_step_adds_the_step_hazard_to_the_danger() {
        if !api::test_support::game_data_available() {
            return;
        }
        for (rows, hp, bites) in [(0, 7, true), (0, 8, false), (1, 11, true), (1, 12, false)] {
            let mut snapshot = hazard_frame(vec![lobster()], hp, 20);
            seed_scorpions(&mut snapshot, rows);
            let mut step = SurvivalStep::default();
            let outcome = hazard_want(
                &mut step,
                &snapshot,
                hp,
                PoisonState::Clear,
                Some(hazard_constant(3)),
                20,
            );
            assert_eq!(
                matches!(
                    outcome,
                    SurvivalWant::Click(OneOpArgs {
                        kind: OneOpKind::Eat { .. },
                        ..
                    })
                ),
                bites,
                "{rows} scorpions, HP {hp}"
            );
            let mut ledger = None;
            with_tick(&snapshot, &mut ledger, 20, |native| {
                let frame = Frame::borrow(native.cx.snapshot()).unwrap();
                assert_eq!(
                    step.threats.danger(
                        &frame,
                        crate::combat::guard::shared_tables_ref().unwrap(),
                        20,
                        false,
                        false
                    ),
                    Some(if rows == 0 { 0 } else { 2 })
                );
            });
            if !bites {
                assert!(matches!(outcome, SurvivalWant::Nothing));
            }
        }
    }

    #[test]
    fn survival_step_keeps_a_known_hazard_as_a_floor_under_an_unknown_window() {
        if !api::test_support::game_data_available() {
            return;
        }
        for (hp, overflow, bites) in [(25, false, true), (32, false, false), (25, true, true)] {
            let mut snapshot = hazard_frame(vec![lobster()], hp, 20);
            if overflow {
                seed_scorpions(&mut snapshot, 5);
            } else {
                seed_hazard_hit(&mut snapshot, 15);
            }
            let mut step = SurvivalStep::default();
            let outcome = hazard_want(
                &mut step,
                &snapshot,
                hp,
                PoisonState::Clear,
                Some(hazard_constant(15)),
                20,
            );
            assert_eq!(
                matches!(
                    outcome,
                    SurvivalWant::Click(OneOpArgs {
                        kind: OneOpKind::Eat { .. },
                        ..
                    })
                ),
                bites
            );
            assert_eq!(step.threats.has_overflow(20), overflow);
            if !bites {
                assert!(matches!(outcome, SurvivalWant::Nothing));
            }
        }
    }

    #[test]
    fn survival_step_reports_a_need_on_an_unattributed_hit_window_and_parks_at_the_next_edge() {
        if !api::test_support::game_data_available() {
            return;
        }
        for (hp, hazard, parks) in [(19, None, false), (7, Some(hazard_constant(3)), true)] {
            let mut snapshot = hazard_frame(vec![], hp, 20);
            seed_hazard_hit(&mut snapshot, 3);
            let mut step = SurvivalStep::default();
            assert!(matches!(
                hazard_want(&mut step, &snapshot, hp, PoisonState::Clear, hazard, 20),
                SurvivalWant::Nothing
            ));
            assert_eq!(step.report().decision, Decision::Needed);
            assert!(step.parked().is_none());
            snapshot.seed_tick(21);
            let next = hazard_want(&mut step, &snapshot, hp, PoisonState::Clear, hazard, 21);
            assert_eq!(
                matches!(
                    next,
                    SurvivalWant::Need(SurvivalNeed::Food { count: 1, .. })
                ),
                parks
            );
            if !parks {
                assert!(matches!(next, SurvivalWant::Nothing));
                assert_eq!(step.report().decision, Decision::None);
            }
        }
    }

    #[test]
    fn survival_step_bites_on_the_hit_window_at_half_max() {
        if !api::test_support::game_data_available() {
            return;
        }
        for (hp, bites) in [(19, true), (21, false)] {
            let mut snapshot = hazard_frame(vec![lobster()], hp, 20);
            seed_hazard_hit(&mut snapshot, 3);
            let outcome = hazard_want(
                &mut SurvivalStep::default(),
                &snapshot,
                hp,
                PoisonState::Clear,
                None,
                20,
            );
            assert_eq!(
                matches!(
                    outcome,
                    SurvivalWant::Click(OneOpArgs {
                        kind: OneOpKind::Eat { .. },
                        ..
                    })
                ),
                bites
            );
            if !bites {
                assert!(matches!(outcome, SurvivalWant::Nothing));
            }
        }
    }

    #[test]
    fn hazard_step_drink_precedes_the_bite() {
        if !api::test_support::game_data_available() {
            return;
        }
        let id = dose_id();
        let mut snapshot = hazard_frame(vec![held(id, "Antipoison"), lobster()], 7, 20);
        let mut step = SurvivalStep::default();
        let poison = PoisonState::Poisoned {
            per_tick: 6,
            last_mark: 20,
            hit_since_mark: false,
        };
        let SurvivalWant::Click(drink) = hazard_want(
            &mut step,
            &snapshot,
            7,
            poison,
            Some(hazard_constant(3)),
            20,
        ) else {
            panic!("the held cure precedes the bite");
        };
        assert!(matches!(drink.kind, OneOpKind::Drink { .. }));
        record(&mut step, &snapshot, drink.kind, 20);
        snapshot.seed_inventory(vec![lobster()], 28);
        snapshot.seed_tick(21);
        let mut ledger = None;
        with_tick(&snapshot, &mut ledger, 21, |native| {
            step.record_settled(true, &native.cx)
        });
        for tick in 21..=22 {
            snapshot.seed_tick(tick);
            assert!(
                matches!(
                    hazard_want(
                        &mut step,
                        &snapshot,
                        7,
                        PoisonState::Clear,
                        Some(hazard_constant(3)),
                        u64::from(tick)
                    ),
                    SurvivalWant::Hold
                ),
                "tick {tick}"
            );
        }
        snapshot.seed_tick(23);
        assert!(matches!(
            hazard_want(
                &mut step,
                &snapshot,
                7,
                PoisonState::Clear,
                Some(hazard_constant(3)),
                23
            ),
            SurvivalWant::Click(OneOpArgs {
                kind: OneOpKind::Eat { .. },
                ..
            })
        ));
    }

    #[test]
    fn report_uses_current_guard_or_combat_action() {
        let needed = SurvivalReport {
            decision: Decision::Needed,
            why: Some(crate::survival::cure::CureWhy::Lethal),
            need: Some(SurvivalNeed::Cure {
                or_food: 0,
                ref_heal: 12,
                why: NeedWhy::Lethal,
            }),
            tried: 1,
            owner: Owner::Step,
        };
        for (decision, owner) in [
            (Decision::Drinking, Owner::Guard),
            (Decision::Eating, Owner::Combat),
        ] {
            let action = SurvivalReport {
                decision,
                owner,
                ..SurvivalReport::default()
            };
            assert_eq!(
                needed.with_action(Some(action)),
                SurvivalReport {
                    decision,
                    owner,
                    ..needed
                }
            );
        }
        assert_eq!(needed.with_action(None), needed);
        let parked = SurvivalReport {
            decision: Decision::Parked,
            ..needed
        };
        assert_eq!(
            parked.with_action(Some(SurvivalReport {
                decision: Decision::Drinking,
                owner: Owner::Guard,
                ..SurvivalReport::default()
            })),
            parked
        );
    }
}
