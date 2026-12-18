//! Pure combat rules shared by native Combat, WalkGuard, and Hunt.
use super::frame::Frame;
use super::schedule::Schedule;
use super::select;
use super::tables::{CombatTables, FoodFact, StyleWhere};
use super::threats::{StyleObs, Threat, ThreatSet};
use api::game_data::PrayerFact;
use api::snapshot::{ActorKind, ActorTargetView};
use std::ops::ControlFlow;

/// A borrowed scan of the posted projectiles: the callback receives each
/// projectile's `(spotanim, target player index)` facts, and
/// [`ControlFlow::Break`] cuts the scan short.
pub type HuntProjectileScan<'a> =
    &'a mut dyn FnMut(&mut dyn FnMut((i32, Option<usize>)) -> ControlFlow<()>);

/// The incoming volley the protect picker reads: `(spotanim, target)` pairs,
/// with [`ControlFlow::Break`] cutting the scan short.
type VolleyScan<'a> =
    &'a mut dyn FnMut(&mut dyn FnMut((i32, Option<ActorTargetView>)) -> ControlFlow<()>);

#[inline]
pub fn prayer_restore(base: i32) -> i32 {
    7 + base / 4
}

#[inline]
pub fn prayer_sip_floor(base: i32) -> i32 {
    (base - prayer_restore(base)).max(3)
}

#[inline]
pub fn prayer_sip_due(points: i32, base: i32) -> bool {
    base > 0 && points <= prayer_sip_floor(base)
}

/// Select protection from a unanimous classified incoming volley first
/// (agreement is by protection varp, so Magic and Dragonfire agree), then
/// from the compact saved-damage threat score.
pub fn wanted_protect<'a>(
    threats: &ThreatSet,
    frame: &Frame<'_>,
    tables: &'a CombatTables,
    tick: u16,
    defences: Defences,
) -> Option<&'a PrayerFact> {
    wanted_protect_with(
        threats,
        frame.me(),
        &mut |emit: &mut dyn FnMut((i32, Option<ActorTargetView>)) -> ControlFlow<()>| {
            for projectile in frame.projectiles {
                if emit((projectile.spotanim, projectile.target)).is_break() {
                    break;
                }
            }
        },
        tables,
        ProtectContext(tick, defences, select::active_protect(frame, tables)),
    )
}

/// The worn shield and active antifire the protect picker reads.
#[derive(Clone, Copy)]
pub struct Defences {
    pub shield: bool,
    pub antifire: bool,
}

#[derive(Clone, Copy)]
struct ProtectContext(u16, Defences, Option<StyleObs>);

/// Hunt's isolate keeps just the fields the protect picker uses. This adapter
/// feeds the same native rule without constructing or copying a GameSnapshot.
/// The projectiles arrive as a scan callback `(spotanim, target player
/// index)` so the caller streams them from a borrowed scene page.
pub fn wanted_protect_hunt<'a>(
    threats: &ThreatSet,
    local_player_index: usize,
    projectiles: HuntProjectileScan<'_>,
    tables: &'a CombatTables,
    tick: u16,
    defences: Defences,
) -> Option<&'a PrayerFact> {
    wanted_protect_with(
        threats,
        local_player_index,
        &mut |emit: &mut dyn FnMut((i32, Option<ActorTargetView>)) -> ControlFlow<()>| {
            hunt_volleys(&mut *projectiles, emit)
        },
        tables,
        ProtectContext(tick, defences, None),
    )
}

/// Feed the hunt's `(spotanim, player index)` scan to the protect picker as
/// `(spotanim, actor target)` pairs.
fn hunt_volleys(
    projectiles: HuntProjectileScan<'_>,
    emit: &mut dyn FnMut((i32, Option<ActorTargetView>)) -> ControlFlow<()>,
) {
    projectiles(&mut |(spotanim, target)| emit((spotanim, hunt_target(target))))
}

fn hunt_target(target: Option<usize>) -> Option<ActorTargetView> {
    target.map(|index| ActorTargetView {
        kind: ActorKind::Player,
        index,
    })
}

fn wanted_protect_with<'a>(
    threats: &ThreatSet,
    local_player_index: usize,
    projectiles: VolleyScan<'_>,
    tables: &'a CombatTables,
    ctx: ProtectContext,
) -> Option<&'a PrayerFact> {
    let melee_dominant = threats.iter(ctx.0).any(|threat| {
        threat.actor.kind == super::request::ActorKind::Npc
            && tables.npc(threat.ident).is_some_and(|row| {
                let str_lvl = row.strength.unwrap_or(0).max(0);
                let melee = str_lvl.saturating_add(row.strengthbonus.unwrap_or(0).max(0));
                let ranged = row
                    .ranged
                    .unwrap_or(0)
                    .max(0)
                    .saturating_add(row.rangebonus.unwrap_or(0).max(0));
                let magic = row.magic.max(0).saturating_add(row.magicattack.max(0));
                row.bespoke
                    && !row.ap_attack
                    && row.dragonfire.is_none()
                    && row.attack_kind.is_none()
                    && str_lvl >= 100
                    && melee >= ranged.saturating_mul(2)
                    && melee >= magic.saturating_mul(2)
            })
    });
    if melee_dominant {
        return select::protect_fact(tables, StyleObs::Melee);
    }
    let (incoming, disagreement) = incoming_volley(local_player_index, projectiles, tables);
    if !disagreement && incoming.is_some() {
        return incoming;
    }
    let protect_styles = [StyleObs::Melee, StyleObs::Ranged, StyleObs::Magic];
    let ProtectContext(tick, defences, active) = ctx;
    let inputs = ScoreInputs {
        tick,
        tables,
        shield: defences.shield,
        antifire: defences.antifire,
        protect_styles: &protect_styles,
        active,
    };
    let mut acc = StyleScores {
        scores: [0i64; 3],
        unknown: [0u8; 3],
        newest: [u16::MAX; 3],
        largest_known: 0i64,
    };
    let mut any_threat = false;
    for threat in threats.iter(tick) {
        any_threat = true;
        score_threat(threat, &inputs, &mut acc);
    }
    if !any_threat {
        return None;
    }
    best_protect(acc, &protect_styles, tables)
}

/// The unanimous incoming volley aimed at the local player: its protection,
/// and whether two of its projectiles asked for different protections.
fn incoming_volley<'a>(
    local_player_index: usize,
    projectiles: VolleyScan<'_>,
    tables: &'a CombatTables,
) -> (Option<&'a PrayerFact>, bool) {
    let mut incoming: Option<&'a PrayerFact> = None;
    let mut disagreement = false;
    projectiles(&mut |(spotanim, target)| {
        if !targets_local_player(target, local_player_index) {
            return ControlFlow::Continue(());
        }
        let Some(fact) = volley_protection(tables, spotanim) else {
            return ControlFlow::Continue(());
        };
        match incoming {
            Some(previous) if previous.varp != fact.varp => {
                disagreement = true;
                return ControlFlow::Break(());
            }
            Some(_) => {}
            None => incoming = Some(fact),
        }
        ControlFlow::Continue(())
    });
    (incoming, disagreement)
}

fn targets_local_player(target: Option<ActorTargetView>, local_player_index: usize) -> bool {
    target.is_some_and(|target| {
        target.kind == ActorKind::Player && target.index == local_player_index
    })
}

/// The protection a projectile of `spotanim` asks for, when its style is known.
fn volley_protection(tables: &CombatTables, spotanim: i32) -> Option<&PrayerFact> {
    let style = tables
        .style_spotanim(spotanim)
        .filter(|row| row.where_ == StyleWhere::Projectile)
        .map(|row| select::style_from_mask(row.style))
        .filter(|style| *style != StyleObs::Unknown)?;
    select::protect_fact(tables, style)
}

/// Score one live threat's protection value into the accumulators.
fn score_threat(threat: &Threat, inputs: &ScoreInputs<'_>, acc: &mut StyleScores) {
    let tables = inputs.tables;
    let npc_row = (threat.actor.kind == super::request::ActorKind::Npc)
        .then(|| tables.npc(threat.ident))
        .flatten();
    if npc_row.is_some_and(|row| row.counter_protect) {
        if let Some(style) = counter_style(threat, inputs) {
            score_style(threat, style, 1, inputs, acc);
        }
        return;
    }
    let mixed = npc_row.is_some_and(|row| {
        row.dragonfire.is_some() || row.attack_kind == Some(api::game_data::NpcAttackKind::Mixed)
    });
    for style in [
        StyleObs::Melee,
        StyleObs::Ranged,
        StyleObs::Magic,
        StyleObs::Dragonfire,
    ] {
        let count = style_count(threat, style, mixed);
        if count == 0 {
            continue;
        }
        score_style(threat, style, count, inputs, acc);
    }
}

/// The style a counter-protect threat is scored as: the one with the largest
/// known residual, or `None` when no style has one. Such a threat attacks with
/// whatever style the protection that is up does not cover
/// (`quest_horror/scripts/horror_dagannoth.rs2:64-76`), so on a tie the
/// protection already up keeps its place, then the style the threat was last
/// seen using; the Magic, Ranged, Melee order settles the rest.
fn counter_style(threat: &Threat, inputs: &ScoreInputs<'_>) -> Option<StyleObs> {
    let mut best: Option<(i32, u8, StyleObs)> = None;
    for style in [StyleObs::Magic, StyleObs::Ranged, StyleObs::Melee] {
        let Some(magnitude) =
            select::residual(threat, style, None, inputs.tables, inputs.defences())
        else {
            continue;
        };
        let rank = if inputs.active == Some(style) {
            2
        } else if threat.style == style {
            1
        } else {
            0
        };
        if best.is_none_or(|(top, top_rank, _)| (magnitude, rank) > (top, top_rank)) {
            best = Some((magnitude, rank, style));
        }
    }
    best.map(|(_, _, style)| style)
}

/// How many attacks of `style` the threat counts as landed.
fn style_count(threat: &Threat, style: StyleObs, mixed: bool) -> u8 {
    if mixed {
        let events = threat.recent_count(style);
        if events > 0 {
            events
        } else if threat.history_len() == 0 && style == threat.style {
            1
        } else {
            0
        }
    } else if style == effective_style(threat) {
        1
    } else {
        0
    }
}

/// The protection with the largest score, when that score has any evidence.
fn best_protect<'a>(
    acc: StyleScores,
    protect_styles: &[StyleObs; 3],
    tables: &'a CombatTables,
) -> Option<&'a PrayerFact> {
    let StyleScores {
        scores,
        unknown,
        newest,
        largest_known,
    } = acc;
    let proxy = largest_known.max(1);
    let best = (0..3).max_by_key(|index| {
        let score = scores[*index].saturating_add(i64::from(unknown[*index]).saturating_mul(proxy));
        (score, u16::MAX.wrapping_sub(newest[*index]))
    })?;
    let style = protect_styles[best];
    (scores[best] > 0 || unknown[best] > 0)
        .then(|| select::protect_fact(tables, style))
        .flatten()
}

/// Per-protect-style accumulators of one `wanted_protect_with` pass.
struct StyleScores {
    scores: [i64; 3],
    unknown: [u8; 3],
    newest: [u16; 3],
    largest_known: i64,
}

/// The borrowed per-pass inputs every `score_style` call shares.
struct ScoreInputs<'a> {
    tick: u16,
    tables: &'a CombatTables,
    shield: bool,
    antifire: bool,
    protect_styles: &'a [StyleObs; 3],
    /// The protection the player has up, when the caller observes it.
    active: Option<StyleObs>,
}

impl ScoreInputs<'_> {
    fn defences(&self) -> Defences {
        Defences {
            shield: self.shield,
            antifire: self.antifire,
        }
    }
}

fn score_style(
    threat: &Threat,
    style: StyleObs,
    count: u8,
    inputs: &ScoreInputs<'_>,
    acc: &mut StyleScores,
) {
    let ScoreInputs {
        tick,
        tables,
        protect_styles,
        ..
    } = *inputs;
    let StyleScores {
        scores,
        unknown,
        newest,
        largest_known,
    } = acc;
    let age = tick.wrapping_sub(threat.last_seen);
    let event_age = age.saturating_mul(8).saturating_add(u16::from(
        threat
            .recent_position(style)
            .unwrap_or(threat.history_len()),
    ));
    for (index, protect_style) in protect_styles.iter().copied().enumerate() {
        if !can_protect_style(style, protect_style) {
            continue;
        }
        let no_protect = select::residual(threat, style, None, tables, inputs.defences());
        let with_protect = select::residual(
            threat,
            style,
            Some(protect_style),
            tables,
            inputs.defences(),
        );
        match (no_protect, with_protect) {
            (Some(no), Some(with)) => {
                let saving = i64::from(no.saturating_sub(with).max(0)) * i64::from(count);
                scores[index] = scores[index].saturating_add(saving);
                *largest_known = (*largest_known).max(saving);
                if saving > 0 && event_age < newest[index] {
                    newest[index] = event_age;
                }
            }
            _ => {
                unknown[index] = unknown[index].saturating_add(count);
                if event_age < newest[index] {
                    newest[index] = event_age;
                }
            }
        }
    }
}

#[inline]
fn effective_style(threat: &Threat) -> StyleObs {
    if threat.style == StyleObs::Unknown {
        threat.fallback_style()
    } else {
        threat.style
    }
}

#[inline]
fn can_protect_style(attack: StyleObs, protect: StyleObs) -> bool {
    attack == protect || (attack == StyleObs::Dragonfire && protect == StyleObs::Magic)
}

/// Largest held heal fitting the HP deficit, otherwise the smallest eligible
/// heal. Recovery applies the cap, not the nominal heal.
pub(crate) fn food_by_excluding(
    pick: &FoodPick<'_>,
    inventory: impl Iterator<Item = (i32, i32)> + Clone,
    eligible: impl Fn(&FoodFact) -> bool,
) -> Option<i32> {
    food_choice(pick, inventory, false, eligible)
}

/// What one food choice reads besides the held rows and the eligibility
/// test: the HP pair, the tables, the optional heal gate and the reserves.
#[derive(Clone, Copy)]
pub(crate) struct FoodPick<'a> {
    pub hp: i32,
    pub hp_max: i32,
    pub tables: &'a CombatTables,
    pub gate: Option<i32>,
    pub protected_items: &'a [FoodReserve],
}

/// [`food_by_excluding`] with the waste rule: when `fit_only` is set, only a
/// food whose heal fits the missing HP (`hp + heal <= hp_max`) is a choice,
/// so a bite never overheals.
fn food_choice(
    pick: &FoodPick<'_>,
    inventory: impl Iterator<Item = (i32, i32)> + Clone,
    fit_only: bool,
    eligible: impl Fn(&FoodFact) -> bool,
) -> Option<i32> {
    let FoodPick {
        hp,
        hp_max,
        tables,
        gate,
        protected_items,
    } = *pick;
    if hp <= 0 || hp >= hp_max {
        return None;
    }
    let mut fitting: Option<(i32, i32)> = None;
    let mut smallest: Option<(i32, i32)> = None;
    for (id, count) in inventory.clone() {
        let Some(food) = tables.food(id) else {
            continue;
        };
        let heal = food.heal;
        if count <= 0
            || !eligible(food)
            || gate.is_some_and(|gate| hp.saturating_add(heal).min(hp_max) <= gate)
        {
            continue;
        }
        let fits = hp.saturating_add(heal) <= hp_max;
        if fit_only && !fits {
            continue;
        }
        let replace_smallest = smallest.is_none_or(|(_, current)| heal < current);
        let replace_fitting = fits && fitting.is_none_or(|(_, current)| heal > current);
        if !replace_smallest && !replace_fitting {
            continue;
        }
        let reserved = FoodReserve::reserved(protected_items, id);
        if reserved > 0
            && inventory
                .clone()
                .filter(|(held_id, _)| *held_id == id)
                .fold(0i32, |sum, (_, count)| sum.saturating_add(count.max(0)))
                <= reserved
        {
            continue;
        }
        if replace_smallest {
            smallest = Some((id, heal));
        }
        if replace_fitting {
            fitting = Some((id, heal));
        }
    }
    fitting.or(smallest).map(|(id, _)| id)
}

/// The food a bite in `tier` takes: none outside a tier, the best fit in the
/// critical tier even when it overheals, and in the caution tier only a food
/// whose heal fits the missing HP. Every ordinary-food eater picks through
/// this, so no eater chooses a food by another rule.
pub(crate) fn food_for_tier(
    tier: BiteTier,
    pick: &FoodPick<'_>,
    inventory: impl Iterator<Item = (i32, i32)> + Clone,
    eligible: impl Fn(&FoodFact) -> bool,
) -> Option<i32> {
    let fit_only = match tier {
        BiteTier::None => return None,
        BiteTier::Critical => false,
        BiteTier::Caution => true,
    };
    food_choice(pick, inventory, fit_only, eligible)
}

/// An exact-ID minimum held count that survival food must leave untouched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FoodReserve {
    pub id: i32,
    pub qty: u32,
}

impl FoodReserve {
    /// Repeated declarations impose the largest minimum, not a sum.
    pub fn reserved(reserves: &[Self], id: i32) -> i32 {
        let qty = reserves
            .iter()
            .filter(|reserve| reserve.id == id)
            .map(|reserve| reserve.qty)
            .max()
            .unwrap_or(0);
        i32::try_from(qty).unwrap_or(i32::MAX)
    }

    /// Food credit and live consumption use the same unreserved held count.
    pub fn spendable(reserves: &[Self], id: i32, held: i32) -> i32 {
        held.saturating_sub(Self::reserved(reserves, id)).max(0)
    }
}

/// Food chosen on one HP observation. Ordinary food follows the next-eat
/// clock; combo food is eligible only when it crosses its message-delay gate.
/// `basis` is what the bite was chosen on (the critical floor and the danger);
/// the survival log line records it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EatChoice {
    pub ordinary: Option<i32>,
    pub combo: Option<i32>,
    pub basis: crate::survival::eat::Basis,
}
/// The scalar state used to choose food for one observation.
#[derive(Clone, Copy)]
pub(crate) struct EatInputs {
    pub danger: Option<i32>,
    /// The most damage that can land before this bite takes effect
    /// ([`hits_before_bite`]); `None` when the danger is unknown.
    pub burst: Option<i32>,
    pub poison_fire: i32,
    pub hp: i32,
    pub hp_max: i32,
    pub tick: u16,
    pub eat_floor: i32,
    /// Before a crossing, allow a fitting bite even above the eat line.
    pub top_up: bool,
}

impl EatInputs {
    pub(crate) fn tier(self) -> BiteTier {
        let tier = bite_tier(
            self.hp,
            self.hp_max,
            self.danger,
            self.burst,
            self.poison_fire,
            self.eat_floor,
        );
        match tier {
            BiteTier::None if self.top_up && self.hp > 0 && self.hp < self.hp_max => {
                BiteTier::Caution
            }
            tier => tier,
        }
    }

    pub(crate) fn accepts(self, heal: i32) -> bool {
        match self.tier() {
            BiteTier::None => false,
            BiteTier::Critical => true,
            BiteTier::Caution => self.hp.saturating_add(heal) <= self.hp_max,
        }
    }
}
/// Ticks between sending a bite and its heal: the route model's own `LAG`.
pub(crate) const BITE_DELAY: i32 = super::risk::consts::LAG;

/// How many hits one attacker with `rate` ticks between attacks can land
/// before a bite sent now takes effect. Attacks are `rate` ticks apart, so a
/// window of [`BITE_DELAY`] ticks holds at most `ceil(BITE_DELAY / rate)` of
/// them (an unknown rate of zero counts as an attack every tick).
#[inline]
pub(crate) fn hits_before_bite(rate: u8) -> i32 {
    (BITE_DELAY + i32::from(rate.max(1)) - 1) / i32::from(rate.max(1))
}

/// The critical floor: the HP at or below which the damage that can land
/// before a bite takes effect (`burst`) can kill, so the best-fitting food is
/// eaten even when it overheals. `burst` is every attacker's maximum hit once
/// per attack it can make inside [`BITE_DELAY`]; the real eater takes it from
/// the live threats and the route model from the plan's rows, both through
/// [`hits_before_bite`]. It is never below `danger`. With an unknown danger
/// the floor is a quarter of the maximum, rounded up. The next poison fire
/// is added to both.
pub(crate) fn critical_floor(
    danger: Option<i32>,
    burst: Option<i32>,
    hp_max: i32,
    poison_fire: i32,
) -> i32 {
    match danger {
        Some(danger) => burst
            .unwrap_or(danger)
            .max(danger)
            .saturating_add(1)
            .saturating_add(poison_fire),
        None => ((hp_max.max(0) + 3) / 4).saturating_add(poison_fire),
    }
}
/// Which tier a bite is in at one HP observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BiteTier {
    /// No bite: full HP, dead, above the eat line, or a known-zero danger.
    None,
    /// At or below the critical floor: the best-fitting food is eaten even
    /// when it overheals.
    Critical,
    /// Above the critical floor and up to the eat line: only a food whose
    /// heal fits the missing HP is eaten.
    Caution,
}

/// The eat line: `2 * danger + 1` plus the next poison fire (half the maximum
/// when the danger is unknown), raised to the caller's floor and to the
/// critical floor.
#[inline]
pub(crate) fn eat_line(
    danger: Option<i32>,
    burst: Option<i32>,
    hp_max: i32,
    poison_fire: i32,
    eat_floor: i32,
) -> i32 {
    select::lines(danger, hp_max)
        .with_poison(poison_fire)
        .eat
        .max(eat_floor)
        .max(critical_floor(danger, burst, hp_max, poison_fire))
}

/// The tier of one observation. This is the whole bite-or-not rule that
/// [`eat_choice_excluding`] (the walk guard, the combat machine, the survival
/// step), the route model's replay and the supply planner
/// (`risk::guarded_bound`) all use, so they cannot drift. Only the choice of
/// which food fills the tier stays with the callers that hold several foods.
pub(crate) fn bite_tier(
    hp: i32,
    hp_max: i32,
    danger: Option<i32>,
    burst: Option<i32>,
    poison_fire: i32,
    eat_floor: i32,
) -> BiteTier {
    if hp <= 0
        || hp >= hp_max
        || (danger == Some(0) && burst.unwrap_or(0) == 0 && poison_fire == 0 && eat_floor <= 0)
        || hp > eat_line(danger, burst, hp_max, poison_fire, eat_floor)
    {
        BiteTier::None
    } else if (danger != Some(0) || burst.unwrap_or(0) > 0 || poison_fire > 0)
        && hp <= critical_floor(danger, burst, hp_max, poison_fire)
    {
        BiteTier::Critical
    } else {
        BiteTier::Caution
    }
}

/// Whether a single ordinary food of `heal` is eaten at `hp`: in the critical
/// tier always, in the caution tier only when the heal fits the missing HP.
pub(crate) fn eats_food(inputs: EatInputs, heal: i32) -> bool {
    inputs.accepts(heal)
}
/// Shared food selection for Combat, WalkGuard and runner survival checks.
/// The caller owns admission and pending-operation policy; this function only
/// evaluates the current observation. `poison_fire` is the next poison
/// fire's damage. `eat_floor` is a caller-specific lower bound on the bite
/// line. A bot at full HP never bites.
///
/// Two tiers. **Critical**: at or below [`critical_floor`] (the damage that can
/// land before the bite takes effect, plus 1, plus the next poison fire; with
/// an unknown danger, a quarter of the maximum rounded up, plus the fire) the
/// best-fitting food is eaten even when it overheals. **Caution**: above that
/// and up to the eat line (`2 * danger + 1`, half the maximum when the danger
/// is unknown, or the caller's floor) only a food whose heal fits the missing
/// HP is chosen, so no bite is wasted. A combo bite also has its own
/// lock-survival gate. Pre-entry top-up only picks a single fitting bite;
/// a critical threat still takes priority over that optional heal.
pub(crate) fn eat_choice_excluding(
    frame: &Frame<'_>,
    tables: &CombatTables,
    schedule: &Schedule,
    inputs: EatInputs,
    protected_items: &[FoodReserve],
) -> Option<EatChoice> {
    let EatInputs {
        danger,
        burst,
        poison_fire,
        hp,
        hp_max,
        tick,
        top_up,
        ..
    } = inputs;
    let lines = select::lines(danger, hp_max).with_poison(poison_fire);
    let tier = inputs.tier();
    if tier == BiteTier::None {
        return None;
    }
    let basis = crate::survival::eat::Basis::new(
        critical_floor(danger, burst, hp_max, poison_fire),
        danger,
    );
    let pick = FoodPick {
        hp,
        hp_max,
        tables,
        gate: None,
        protected_items,
    };
    let inventory = frame.inventory.iter().map(|row| (row.def.id, row.count));
    let lock = ComboLock {
        hp,
        hp_max,
        danger,
        tier,
    };
    if top_up && tier == BiteTier::Caution {
        return top_up_choice(schedule, &pick, inventory, tick, lock, basis);
    }
    let ordinary = food_for_tier(tier, &pick, inventory.clone(), |food| {
        food.eat_delay_arg.is_some() && schedule.food_ready(food, tick)
    });
    let heal = ordinary
        .and_then(|id| tables.food(id))
        .map_or(0, |food| food.heal);
    if ordinary.is_some() && hp.saturating_add(heal).min(hp_max) > lines.drink_gate {
        return Some(EatChoice {
            ordinary,
            combo: None,
            basis,
        });
    }
    let combo = food_by_excluding(&pick, inventory, |food| lock.fits(food, heal));
    (ordinary.is_some() || combo.is_some()).then_some(EatChoice {
        ordinary,
        combo,
        basis,
    })
}

/// The pre-entry top-up: one fitting bite from the caution tier, ordinary or combo.
fn top_up_choice(
    schedule: &Schedule,
    pick: &FoodPick<'_>,
    inventory: impl Iterator<Item = (i32, i32)> + Clone,
    tick: u16,
    lock: ComboLock,
    basis: crate::survival::eat::Basis,
) -> Option<EatChoice> {
    let id = food_for_tier(BiteTier::Caution, pick, inventory, |food| {
        (food.eat_delay_arg.is_some() && schedule.food_ready(food, tick)) || lock.fits(food, 0)
    })?;
    let ordinary = pick.tables.food(id)?.eat_delay_arg.is_some();
    Some(EatChoice {
        ordinary: ordinary.then_some(id),
        combo: (!ordinary).then_some(id),
        basis,
    })
}

/// The lock-survival test a combo food must pass at one observation.
#[derive(Clone, Copy)]
struct ComboLock {
    hp: i32,
    hp_max: i32,
    danger: Option<i32>,
    tier: BiteTier,
}

impl ComboLock {
    /// Whether a combo `food` is eaten after `scheduled_heal` lands: it crosses
    /// its message-delay gate, and outside the critical tier it still fits.
    fn fits(self, food: &FoodFact, scheduled_heal: i32) -> bool {
        let Some(delay) = food.message_delay else {
            return false;
        };
        let gate = self.danger.map_or((self.hp_max + 1) / 2, |danger| {
            danger.saturating_mul(delay + 2).saturating_add(1)
        });
        let after = self
            .hp
            .saturating_add(scheduled_heal)
            .saturating_add(food.heal);
        food.eat_delay_arg.is_none()
            && after.min(self.hp_max) > gate
            && (self.tier == BiteTier::Critical || after <= self.hp_max)
    }
}
