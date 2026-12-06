//! Upkeep for a followed walk: the proposals a guard makes on an observed edge
//! (cure, eat, drink, protect) and how each admitted interaction settles.
use super::super::arbiter;
use super::super::frame::Frame;
use super::super::policy;
use super::super::schedule::{elapsed, InputEffect, OpKind, EAT_OBSERVATION_WINDOW_TICKS};
use super::super::select;
use super::super::tables::{CombatTables, PotionKind, PrayerRole};
use super::{
    food_count, item_name, GuardFailure, GuardOp, GuardProtect, Upkeep, WalkGuard, WalkStats,
    FLAG_CURE_FRUIT, FLAG_DEFER_LOCKS, FLAG_FOLLOW, FLAG_FOOD_ALLOWED, FLAG_FOOD_ONLY,
    FLAG_NO_POINTS_REPORTED, HITPOINTS_STAT, PRAYER_STAT,
};
use crate::survival::cure::{self, CureDecision, CureInputs, CurePoison};
use crate::survival::eat;
use api::condition::BotCondition;
use api::game_data::PrayerFact;
use api::snapshot::{ItemView, SnapshotView};
use std::sync::Arc;

impl WalkGuard {
    /// Commit a proposal only after its host interaction was successfully sent.
    pub fn admitted(&mut self, op: &GuardOp, snapshot: &SnapshotView<'_>) {
        let Some(frame) = Frame::borrow(*snapshot) else {
            return;
        };
        let tick = frame.tick;
        if self.locks_input(op, snapshot) {
            self.lock_ops = self.lock_ops.saturating_add(1);
        }
        match op {
            GuardOp::IfButton { component } if protect_button(&self.tables, *component) => {
                self.admit_protect(*component, tick);
            }
            GuardOp::Drink { kind, .. } => self.admit_drink(&frame, tick, *kind),
            GuardOp::Eat { name } => self.admit_eat(&frame, tick, name),
            _ => {}
        }
    }

    fn admit_protect(&mut self, component: i32, tick: u16) {
        self.schedule
            .admitted(OpKind::Prayer, tick, 0, false, InputEffect::PrayerOn);
        self.pending_com = component;
        self.prayer_admission_tick = tick;
        self.follow_until = tick.wrapping_add(1);
        self.flags |= FLAG_FOLLOW;
    }

    fn admit_drink(&mut self, frame: &Frame<'_>, tick: u16, kind: PotionKind) {
        let (points, _) = arbiter::stat(frame, PRAYER_STAT);
        self.drink_points = u8::try_from(points.clamp(0, i32::from(u8::MAX))).unwrap_or(u8::MAX);
        self.drink_count =
            u8::try_from(arbiter::doses(frame, &self.tables, kind).clamp(0, i16::from(u8::MAX)))
                .unwrap_or(u8::MAX);
        self.drink_kind = kind;
        self.flags &= !FLAG_CURE_FRUIT;
        self.schedule
            .admitted(OpKind::Drink, tick, 0, false, InputEffect::Standard);
    }

    fn admit_eat(&mut self, frame: &Frame<'_>, tick: u16, name: &str) {
        let Some(row) = named_row(frame, name) else {
            return;
        };
        let id = row.def.id;
        if let Some(food) = self.tables.food(id) {
            let (hp, _) = arbiter::stat(frame, HITPOINTS_STAT);
            self.schedule
                .admitted(OpKind::Eat, tick, 0, false, InputEffect::Food(food));
            self.eat_admission_tick = tick;
            self.eat_id = id;
            self.eat_count = food_count(frame, id);
            self.eat_hp = hp.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        } else if self
            .tables
            .selected()
            .item_by_alias("macro_triffidfruit")
            .is_some_and(|fruit| fruit.id == id)
        {
            self.schedule
                .admitted(OpKind::Drink, tick, 0, false, InputEffect::CureFruit);
            self.flags |= FLAG_CURE_FRUIT;
            self.drink_count = u8::try_from(food_count(frame, id)).unwrap_or(u8::MAX);
        }
    }

    /// Whether admitting `op` locks input: every drink, the cure fruit, and
    /// the food that carries a message delay (the karambwan).
    fn locks_input(&self, op: &GuardOp, snapshot: &SnapshotView<'_>) -> bool {
        match op {
            GuardOp::Drink { .. } => true,
            GuardOp::Eat { name } => {
                let Some(frame) = Frame::borrow(*snapshot) else {
                    return false;
                };
                let Some(row) = named_row(&frame, name) else {
                    return false;
                };
                match self.tables.food(row.def.id) {
                    Some(food) => food.message_delay.is_some(),
                    // Not food of the table: the cure fruit, which locks as a
                    // drink does.
                    None => true,
                }
            }
            _ => false,
        }
    }

    /// Settle an admitted bite on what the next frames show. Hitpoints rising
    /// is the heal; the count drop is the second witness that the server ran
    /// the bite, and it settles the bite only once the heal is seen, a hit
    /// lands first, or the food's own delay passes
    /// ([`crate::survival::eat::heal`]). The bite's one log line goes out here.
    pub(super) fn settle_eat(&mut self, frame: &Frame<'_>, tick: u16, hp: i32, hp_max: i32) {
        if !self.schedule.pending(OpKind::Eat) {
            return;
        }
        let since = elapsed(tick, self.eat_admission_tick);
        if let Some(outcome) = self.eat_outcome(frame, since, hp) {
            self.conclude_eat(outcome, hp, hp_max);
        }
    }

    /// The verdict the next frames give a pending bite, or `None` while it is
    /// still open.
    fn eat_outcome(&self, frame: &Frame<'_>, since: u16, hp: i32) -> Option<eat::Outcome> {
        if hp.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16 > self.eat_hp {
            Some(eat::Outcome::Healed)
        } else if food_count(frame, self.eat_id) < self.eat_count {
            self.heal_outcome(since, hp)
        } else if since >= u16::from(EAT_OBSERVATION_WINDOW_TICKS) {
            Some(eat::Outcome::NotRun)
        } else {
            None
        }
    }

    /// The heal verdict of a bite whose food count dropped.
    fn heal_outcome(&self, since: u16, hp: i32) -> Option<eat::Outcome> {
        let Some(food) = self.tables.food(self.eat_id) else {
            return Some(eat::Outcome::NoHeal);
        };
        // The server runs the click in the tick after its send.
        match eat::heal(self.eat_hp, hp, since.saturating_sub(1), food) {
            eat::Heal::Pending => None,
            eat::Heal::Rose => Some(eat::Outcome::Healed),
            eat::Heal::Fell => Some(eat::Outcome::Fell),
            eat::Heal::Unseen => Some(eat::Outcome::NoHeal),
        }
    }

    /// The walk's upkeep proposal on one observed edge.
    pub(super) fn propose_upkeep(
        &mut self,
        snapshot: &SnapshotView<'_>,
        frame: &Frame<'_>,
        stats: WalkStats,
        upkeep: Upkeep<'_>,
    ) -> Option<GuardOp> {
        let op = self.propose(frame, stats, upkeep)?;
        if self.flags & FLAG_DEFER_LOCKS != 0 && self.locks_input(&op, snapshot) {
            return None;
        }
        Some(op)
    }

    fn propose(
        &mut self,
        frame: &Frame<'_>,
        stats: WalkStats,
        upkeep: Upkeep<'_>,
    ) -> Option<GuardOp> {
        let tick = frame.tick;
        if self.blocks_follow(tick) {
            return Some(GuardOp::Locked {
                until: self.lock_end(tick)?,
            });
        }
        let danger = with_pending_damage(
            self.threats.danger(
                frame,
                &self.tables,
                tick,
                policy::Defences {
                    shield: false,
                    antifire: false,
                },
            ),
            upkeep.pending_damage,
        );
        if let Some(op) = self.cure_op(frame, upkeep.condition, upkeep.cure_policy, danger, tick) {
            return Some(op);
        }
        let burst = with_pending_damage(
            self.threats.burst(
                frame,
                &self.tables,
                tick,
                policy::Defences {
                    shield: false,
                    antifire: false,
                },
            ),
            upkeep.pending_damage,
        );
        let poison_fire = upkeep.poison_fire;
        let eat_choice = self.choose_eat(
            frame,
            policy::EatInputs {
                danger,
                burst,
                poison_fire,
                hp: stats.hp,
                hp_max: stats.hp_max,
                tick,
                eat_floor: 0,
                top_up: upkeep.approach.top_up,
            },
        );
        if let Some(choice) = &eat_choice {
            self.eat_basis = choice.basis;
        }
        // Emergency: the old one-volley line, or the bite's critical floor
        // when the damage that can land before it takes effect is more.
        let lines = select::lines(danger, stats.hp_max).with_poison(poison_fire);
        if (danger != Some(0) || poison_fire > 0)
            && stats.hp
                <= lines.emergency.max(policy::critical_floor(
                    danger,
                    burst,
                    stats.hp_max,
                    poison_fire,
                ))
        {
            if let Some(eat) = self.eat_op(frame, eat_choice) {
                return Some(eat);
            }
        }
        if self.flags & FLAG_FOOD_ONLY != 0 {
            return self.eat_op(frame, eat_choice);
        }
        self.protect_step(frame, &stats, &upkeep, eat_choice)
    }

    /// The protection the route wants, and its kind: the observed volley, or
    /// the approach's pre-raise. `None` when no protection is wanted.
    fn protect_target<'a>(
        &'a self,
        frame: &Frame<'_>,
        upkeep: &Upkeep<'_>,
    ) -> Option<(&'a PrayerFact, GuardProtect)> {
        let defences = policy::Defences {
            shield: false,
            antifire: false,
        };
        let wanted =
            policy::wanted_protect(&self.threats, frame, &self.tables, frame.tick, defences)
                .or_else(|| {
                    let style = upkeep.approach.protect?;
                    select::protect_fact(&self.tables, style.into())
                })?;
        let kind = protect_kind(&self.tables, wanted)?;
        Some((wanted, kind))
    }

    /// Protect against the wanted protection, or fall back to food.
    fn protect_step(
        &mut self,
        frame: &Frame<'_>,
        stats: &WalkStats,
        upkeep: &Upkeep<'_>,
        eat_choice: Option<policy::EatChoice>,
    ) -> Option<GuardOp> {
        let Some((wanted, kind)) = self.protect_target(frame, upkeep) else {
            return self.eat_op(frame, eat_choice);
        };
        let on = select::prayer_on(frame, wanted.varp);
        let (button_com, level) = (wanted.button_com, wanted.level);
        if !on && !upkeep.raise_prayer {
            return self.eat_op(frame, eat_choice);
        }
        if let Some(op) = self.no_points_op(frame, stats, kind) {
            return Some(op);
        }
        if stats.prayer_base < level {
            return self.unraisable_op(frame, eat_choice, kind);
        }
        if on {
            return self
                .maybe_floor_sip(
                    frame,
                    frame.tick,
                    stats.prayer,
                    stats.prayer_base,
                    stats.hp,
                    stats.hp_max,
                )
                .or_else(|| self.eat_op(frame, eat_choice));
        }
        self.protect_toggle(frame, stats, button_com, eat_choice)
    }

    /// The one-time report that a protection cannot be raised for lack of prayer
    /// points: no points, no drinkable prayer potion, and not yet reported.
    fn no_points_op(
        &mut self,
        frame: &Frame<'_>,
        stats: &WalkStats,
        kind: GuardProtect,
    ) -> Option<GuardOp> {
        if stats.prayer == 0
            && !self.schedule.pending(OpKind::Drink)
            && arbiter::potion_id(frame, &self.tables, PotionKind::Prayer).is_none()
            && self.flags & FLAG_NO_POINTS_REPORTED == 0
        {
            self.flags |= FLAG_NO_POINTS_REPORTED;
            return Some(GuardOp::Unprotectable {
                protect: kind,
                reason: GuardFailure::NoPrayerPoints,
            });
        }
        None
    }

    /// A protection above the account's prayer level: reported once per kind,
    /// then only food is proposed.
    fn unraisable_op(
        &mut self,
        frame: &Frame<'_>,
        eat_choice: Option<policy::EatChoice>,
        kind: GuardProtect,
    ) -> Option<GuardOp> {
        let bit = kind_bit(kind);
        if self.unprotectable & bit != 0 {
            return self.eat_op(frame, eat_choice);
        }
        self.unprotectable |= bit;
        Some(GuardOp::Unprotectable {
            protect: kind,
            reason: GuardFailure::PrayerLevel,
        })
    }

    /// Toggle the wanted protection on: wait out an unobserved click, then
    /// drink a prayer potion when the points are gone, else click the button.
    fn protect_toggle(
        &mut self,
        frame: &Frame<'_>,
        stats: &WalkStats,
        button_com: i32,
        eat_choice: Option<policy::EatChoice>,
    ) -> Option<GuardOp> {
        let tick = frame.tick;
        let same_toggle = self.pending_com == button_com;
        if self.schedule.pending(OpKind::Prayer) && same_toggle {
            if !self.schedule.ready(OpKind::Prayer, tick) {
                return self.eat_op(frame, eat_choice);
            }
            self.schedule.timeout(OpKind::Prayer);
        }
        if !self.schedule.ready(OpKind::Prayer, tick) && same_toggle {
            return self.eat_op(frame, eat_choice);
        }
        if stats.prayer == 0 {
            return self
                .drink(frame, tick, stats.hp, stats.hp_max, true)
                .or_else(|| self.eat_op(frame, eat_choice));
        }
        Some(GuardOp::IfButton {
            component: button_com,
        })
    }
    fn choose_eat(
        &mut self,
        frame: &Frame<'_>,
        inputs: policy::EatInputs,
    ) -> Option<policy::EatChoice> {
        if self.flags & FLAG_FOOD_ALLOWED == 0 || self.blocks_follow(inputs.tick) {
            return None;
        }
        if inputs.tier() == policy::BiteTier::Critical {
            self.release_stale_bite(frame, inputs.tick, inputs.hp, inputs.hp_max);
        }
        if self.schedule.pending(OpKind::Eat) || self.schedule.unsettled[OpKind::Eat.index()] >= 3 {
            return None;
        }
        policy::eat_choice_excluding(
            frame,
            &self.tables,
            &self.schedule,
            inputs,
            self.protected_items.as_deref().unwrap_or(&[]),
        )
    }
    fn cure_op(
        &self,
        frame: &Frame<'_>,
        condition: Option<&BotCondition>,
        policy: CurePoison,
        danger: Option<i32>,
        tick: u16,
    ) -> Option<GuardOp> {
        let decision = cure::cure_choice(
            &CureInputs {
                cond: condition,
                danger,
                exposure: crate::survival::math::exposure(&self.threats, &self.tables, tick),
                policy,
                route_refused_for_poison: false,
                inventory: frame.inventory,
                tables: &self.tables,
                schedule: &self.schedule,
                clue_reserve: false,
                tick,
                q_unknown: self.tables.unknown_poison_pulse(),
                eat_floor: 0,
            },
            self.protected_items.as_deref().unwrap_or(&[]),
        );
        match decision {
            CureDecision::Drink { item, kind, .. } => {
                let name = item_name(frame, item)?;
                Some(GuardOp::Drink { name, kind })
            }
            CureDecision::EatFruit { item, .. } => {
                let name = item_name(frame, item)?;
                Some(GuardOp::Eat { name })
            }
            CureDecision::None | CureDecision::Needed { .. } => None,
        }
    }
    fn maybe_floor_sip(
        &mut self,
        frame: &Frame<'_>,
        tick: u16,
        points: i32,
        base: i32,
        hp: i32,
        hp_max: i32,
    ) -> Option<GuardOp> {
        if !policy::prayer_sip_due(points, base) {
            return None;
        }
        self.drink(frame, tick, hp, hp_max, true)
    }
    fn drink(
        &mut self,
        frame: &Frame<'_>,
        tick: u16,
        hp: i32,
        hp_max: i32,
        gated: bool,
    ) -> Option<GuardOp> {
        if self.schedule.pending(OpKind::Drink) || !self.schedule.ready(OpKind::Drink, tick) {
            return None;
        }
        if gated {
            let danger = self.threats.danger(
                frame,
                &self.tables,
                tick,
                policy::Defences {
                    shield: false,
                    antifire: false,
                },
            );
            if hp <= select::lines(danger, hp_max).drink_gate {
                return None;
            }
        }
        let id = arbiter::potion_id(frame, &self.tables, PotionKind::Prayer)?;
        let name = frame
            .inventory
            .iter()
            .find(|row| row.def.id == id)
            .and_then(|row| row.def.name.as_deref())
            .map(Arc::<str>::from)?;
        Some(GuardOp::Drink {
            name,
            kind: PotionKind::Prayer,
        })
    }
    fn eat_op(&self, frame: &Frame<'_>, choice: Option<policy::EatChoice>) -> Option<GuardOp> {
        let choice = choice?;
        let id = choice.ordinary.or(choice.combo)?;
        let name = frame
            .inventory
            .iter()
            .find(|row| row.def.id == id)
            .and_then(|row| row.def.name.as_deref())
            .map(Arc::<str>::from)?;
        Some(GuardOp::Eat { name })
    }
    /// The critical tier never waits for a heal: when the pending bite already
    /// ran (its count dropped) and only the stale-HP rule holds it open, and
    /// the next-food clock allows another bite, the old bite ends as
    /// `no-heal-seen` so the next one can be chosen.
    fn release_stale_bite(&mut self, frame: &Frame<'_>, tick: u16, hp: i32, hp_max: i32) {
        if self.schedule.pending(OpKind::Eat)
            && food_count(frame, self.eat_id) < self.eat_count
            && self.schedule.ready(OpKind::Eat, tick)
        {
            self.conclude_eat(eat::Outcome::NoHeal, hp, hp_max);
        }
    }
    /// End the pending bite: its one log line, then its schedule row.
    fn conclude_eat(&mut self, outcome: eat::Outcome, hp: i32, hp_max: i32) {
        if let Some(food) = self.tables.food(self.eat_id) {
            eat::Bite {
                eater: eat::Eater::Guard,
                outcome,
                food_id: food.item_id,
                heal: food.heal,
                hp_before: i32::from(self.eat_hp),
                hp_max,
                basis: self.eat_basis,
                hp_after: hp,
            }
            .log();
        }
        if outcome == eat::Outcome::NotRun {
            self.schedule.timeout(OpKind::Eat);
        } else {
            self.schedule.settle(OpKind::Eat);
        }
        self.eat_id = 0;
        self.eat_count = 0;
        self.eat_hp = 0;
        self.eat_admission_tick = 0;
    }
    pub(super) fn settle_drink(&mut self, frame: &Frame<'_>, tick: u16, points: i32) {
        if !self.schedule.pending(OpKind::Drink) {
            return;
        }
        if self.flags & FLAG_CURE_FRUIT != 0 {
            let observed = self
                .tables
                .selected()
                .item_by_alias("macro_triffidfruit")
                .is_some_and(|fruit| food_count(frame, fruit.id) < u16::from(self.drink_count));
            if observed {
                self.schedule.settle(OpKind::Drink);
                self.flags &= !FLAG_CURE_FRUIT;
                self.drink_count = 0;
            } else if self.schedule.ready(OpKind::Drink, tick) {
                self.schedule.timeout(OpKind::Drink);
                self.flags &= !FLAG_CURE_FRUIT;
                self.drink_count = 0;
            }
            return;
        }
        let doses = arbiter::doses(frame, &self.tables, self.drink_kind);
        let observed = (self.drink_kind == PotionKind::Prayer
            && points > i32::from(self.drink_points))
            || doses < i16::from(self.drink_count);
        if observed {
            self.schedule.settle(OpKind::Drink);
        } else if self.schedule.ready(OpKind::Drink, tick) {
            self.schedule.timeout(OpKind::Drink);
        }
    }
}

/// Whether `component` is one of the protection prayer buttons.
fn protect_button(tables: &CombatTables, component: i32) -> bool {
    if component <= 0 {
        return false;
    }
    for tier in 0..3 {
        if tables
            .prayer(PrayerRole::Protect, tier)
            .is_some_and(|fact| fact.button_com == component)
        {
            return true;
        }
    }
    false
}

/// A live threat figure plus the raw damage still pending, when both are known.
fn with_pending_damage(live: Option<i32>, pending_damage: Option<i32>) -> Option<i32> {
    live.zip(pending_damage)
        .map(|(live, raw)| live.saturating_add(raw))
}

/// The first inventory row whose item name is `name`, ignoring ASCII case.
fn named_row<'a>(frame: &Frame<'a>, name: &str) -> Option<&'a ItemView> {
    frame
        .inventory
        .iter()
        .find(|row| matches!(row.def.name.as_deref(), Some(got) if got.eq_ignore_ascii_case(name)))
}

fn protect_kind(tables: &CombatTables, fact: &PrayerFact) -> Option<GuardProtect> {
    for tier in 0..3 {
        let Some(row) = tables.prayer(PrayerRole::Protect, tier) else {
            continue;
        };
        if row.varp == fact.varp {
            return Some(match tier {
                0 => GuardProtect::Magic,
                1 => GuardProtect::Missiles,
                _ => GuardProtect::Melee,
            });
        }
    }
    None
}

fn kind_bit(kind: GuardProtect) -> u8 {
    match kind {
        GuardProtect::Magic => 1,
        GuardProtect::Missiles => 2,
        GuardProtect::Melee => 4,
    }
}
