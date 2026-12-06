//! Pure poison-cure decisions shared by the combat machine and walk guard.

use api::condition::{poison_math, BotCondition, Exposure, PoisonState, SessionMark};
use api::snapshot::ItemView;

use crate::combat::schedule::{OpKind, Schedule};
use crate::combat::select;
use crate::combat::tables::{CombatTables, PotionKind};
use crate::survival::math::food_credit;

/// Selected-content alias for the strange fruit accepted as a poison cure.
pub(crate) const STRANGE_FRUIT_ALIAS: &str = "macro_triffidfruit";

/// Operator policy for consuming a held poison cure.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum CurePoison {
    /// Consume a cure when the poison outlook makes it necessary.
    #[default]
    WhenNeeded = 0,
    /// Consume a cure whenever poison is active.
    Always = 1,
    /// Do not consume a cure automatically.
    Never = 2,
}

impl CurePoison {
    /// Return the stable byte used by the profile setting mirror.
    pub const fn to_byte(self) -> u8 {
        self as u8
    }

    /// Decode a setting byte, using the safe default for unknown values.
    pub const fn from_byte(value: u8) -> Self {
        match value {
            1 => Self::Always,
            2 => Self::Never,
            _ => Self::WhenNeeded,
        }
    }
}

/// Why the decision requires a cure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CureWhy {
    /// The next poison fire reaches the emergency line.
    Emergency,
    /// Held food cannot keep the player alive through the poison outlook.
    Lethal,
    /// The remaining poison damage reaches the eat line.
    BelowLine,
    /// Route admission refused because of poison.
    RouteRefused,
    /// The operator selected the always-cure policy.
    Always,
}

/// One poison-cure decision for the current observed tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CureDecision {
    /// No cure is required by the current outlook.
    None,
    /// Use one selected antipoison potion.
    Drink {
        /// Selected inventory object id.
        item: i32,
        /// Poison-cure potion family.
        kind: PotionKind,
        /// Reason for the drink.
        why: CureWhy,
    },
    /// Eat strange fruit when no allowed antipoison potion is held.
    EatFruit {
        /// Selected inventory object id.
        item: i32,
        /// Reason for eating the fruit.
        why: CureWhy,
    },
    /// A cure is required, but the policy, inventory, onset window, or clock
    /// prevents a click this tick.
    Needed {
        /// Reason for the cure need.
        why: CureWhy,
        /// Whether an allowed cure item is held.
        held: bool,
    },
}

/// Borrowed inputs for one cure decision.
pub(crate) struct CureInputs<'a> {
    /// The latest complete condition fact, or `None` when it is unavailable.
    pub cond: Option<&'a BotCondition>,
    /// Current expected damage from live attackers.
    pub danger: Option<i32>,
    /// Current poison-source evidence.
    pub exposure: Exposure,
    /// Automatic cure policy.
    pub policy: CurePoison,
    /// Whether route admission refused for poison.
    pub route_refused_for_poison: bool,
    /// Borrowed current inventory rows.
    pub inventory: &'a [ItemView],
    /// Selected revision's immutable combat facts.
    pub tables: &'a CombatTables,
    /// Shared action schedule.
    pub schedule: &'a Schedule,
    /// Whether clue inventory reserves forbid super antipoison.
    pub clue_reserve: bool,
    /// Current observed game tick.
    pub tick: u16,
    /// Strongest selected poison pulse.
    pub q_unknown: u8,
    /// Caller-specific minimum eat line.
    pub eat_floor: i32,
}

/// Select a cure without copying inventory rows or allocating.
pub(crate) fn cure_choice(
    input: &CureInputs<'_>,
    protected_items: &[crate::combat::FoodReserve],
) -> CureDecision {
    let Some(condition) = input.cond.filter(|condition| {
        condition.session == SessionMark::Live
            && condition.hp_known
            && matches!(
                condition.poison,
                PoisonState::Poisoned { .. } | PoisonState::Onset { .. }
            )
    }) else {
        return CureDecision::None;
    };

    let outlook = poison_math::remaining(
        condition.poison,
        input.exposure,
        input.tick,
        input.q_unknown,
    );
    let base_lines = select::lines(input.danger, i32::from(condition.hp_max));
    let fire = i32::from(outlook.per_fire_now);
    let emergency = base_lines.emergency.saturating_add(fire);
    let eat_line = base_lines.eat.saturating_add(fire).max(input.eat_floor);
    let line = CureLine {
        hp: i32::from(condition.hp),
        emergency,
        eat_line,
        usable: i32::from(food_credit(&condition.food, condition.hp_max, eat_line)),
        remaining: i32::from(outlook.total),
    };
    let Some(why) = cure_why(&line, input) else {
        return CureDecision::None;
    };

    let (candidate, fruit) = held_cures(input, protected_items);
    cure_action(input, outlook.pending, why, candidate, fruit)
}

/// The poison-outlook thresholds a cure decision compares against.
struct CureLine {
    hp: i32,
    emergency: i32,
    eat_line: i32,
    usable: i32,
    remaining: i32,
}

/// Why the held condition requires a cure, or `None` when it does not.
fn cure_why(line: &CureLine, input: &CureInputs<'_>) -> Option<CureWhy> {
    if line.hp <= line.emergency {
        return Some(CureWhy::Emergency);
    }
    if line.hp.saturating_add(line.usable) <= line.remaining {
        return Some(CureWhy::Lethal);
    }
    if line.hp.saturating_sub(line.remaining) <= line.eat_line {
        return Some(CureWhy::BelowLine);
    }
    if input.route_refused_for_poison {
        return Some(CureWhy::RouteRefused);
    }
    (input.policy == CurePoison::Always).then_some(CureWhy::Always)
}

/// The held antipoison potion (ordinary first, then super unless reserved)
/// and the held strange fruit, in that order of preference.
fn held_cures(
    input: &CureInputs<'_>,
    protected_items: &[crate::combat::FoodReserve],
) -> (Option<(i32, PotionKind)>, Option<i32>) {
    let ordinary = held_dose(input.inventory, input.tables, PotionKind::Antipoison)
        .map(|item| (item, PotionKind::Antipoison));
    let super_antipoison = (!input.clue_reserve)
        .then(|| held_dose(input.inventory, input.tables, PotionKind::SuperAntipoison))
        .flatten()
        .map(|item| (item, PotionKind::SuperAntipoison));
    let candidate = ordinary.or(super_antipoison);
    let fruit = held_fruit(input.inventory, input.tables, protected_items);
    (candidate, fruit)
}

/// Turn a cure need into the drink, fruit, or waiting decision the schedule allows.
fn cure_action(
    input: &CureInputs<'_>,
    pending: bool,
    why: CureWhy,
    candidate: Option<(i32, PotionKind)>,
    fruit: Option<i32>,
) -> CureDecision {
    let held = candidate.is_some() || fruit.is_some();

    if input.policy == CurePoison::Never {
        return CureDecision::Needed { why, held };
    }
    if pending
        && input.policy != CurePoison::Always
        && matches!(why, CureWhy::Lethal | CureWhy::BelowLine)
    {
        return CureDecision::Needed { why, held };
    }
    if input.schedule.pending(OpKind::Drink) || !input.schedule.ready(OpKind::Drink, input.tick) {
        return CureDecision::Needed { why, held };
    }
    if let Some((item, kind)) = candidate {
        return CureDecision::Drink { item, kind, why };
    }
    if let Some(item) = fruit {
        return fruit_action(input, why, item);
    }
    CureDecision::Needed { why, held: false }
}

fn fruit_action(input: &CureInputs<'_>, why: CureWhy, item: i32) -> CureDecision {
    // Fruit shares the server's next-food clock; the outstanding Eat
    // receipt is separate and must not suppress a ready cure.
    if !input.schedule.ready(OpKind::Eat, input.tick) {
        return CureDecision::Needed { why, held: true };
    }
    CureDecision::EatFruit { item, why }
}

fn held_dose(inventory: &[ItemView], tables: &CombatTables, kind: PotionKind) -> Option<i32> {
    let family = tables.potion(kind)?;
    family
        .doses
        .iter()
        .flatten()
        .filter(|dose| holds_item(inventory, dose.id))
        .min_by_key(|dose| dose.doses)
        .map(|dose| dose.id)
}

fn holds_item(inventory: &[ItemView], item_id: i32) -> bool {
    inventory
        .iter()
        .any(|item| item.count > 0 && item.def.id == item_id)
}

fn held_fruit(
    inventory: &[ItemView],
    tables: &CombatTables,
    protected_items: &[crate::combat::FoodReserve],
) -> Option<i32> {
    let item_id = tables.selected().item_by_alias(STRANGE_FRUIT_ALIAS)?.id;
    let held = crate::bank::ops::count_id(inventory, item_id);
    (crate::combat::FoodReserve::spendable(protected_items, item_id, held) > 0).then_some(item_id)
}

/// Whether `item_id` is a dose of antipoison or super antipoison that
/// [`cure_choice`] can drink. Runners keep these out of bank deposits so a
/// later poison still finds them. Gatherer bank trips keep one strange fruit
/// through a separate counted rule, leaving extra event rewards depositable.
pub(crate) fn is_antipoison_dose(tables: &CombatTables, item_id: i32) -> bool {
    [PotionKind::Antipoison, PotionKind::SuperAntipoison]
        .into_iter()
        .filter_map(|kind| tables.potion(kind))
        .flat_map(|family| family.doses.iter().flatten())
        .any(|dose| dose.id == item_id)
}
