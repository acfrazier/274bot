//! The death bound of an assessment: the timeline schedules, the guarded
//! food schedule, and the per-tick pressure they read.

use super::*;

/// The admission statistic of a bound: the closed form plus its rounding guard.
fn score(bound: odds::DeathBound) -> f64 {
    bound.bound + f64::from(bound.visits) * f64::EPSILON
}

/// The timeline bound of one assessment: the single-way and summed
/// schedules, the smaller of which is the bound.
fn timeline_bound(
    ctx: Ctx<'_>,
    context: &Estimate<'_>,
    charge: &risk::poison::Charge,
) -> Result<(timeline::TimelineSummary, odds::DeathBound), UnknownWhy> {
    timeline::with_event_buffer(|events| bound_in_buffer(ctx, context, charge, events))
}

/// The timeline bound's buffer pass. Single-way combat (content
/// `npc_combat.rs2:372-389`) lets one attacker at a time hit the player. The
/// schedule that counts it allows one extra attack per NPC death that clears
/// the combat timer (`npc_death.rs2:15-20`; see `build_single_way_timeline`),
/// and it merges rows only when `input.own_damage_clear()` proves that no
/// damage the account started earlier is pending; otherwise it is the
/// all-summed schedule. Either is an upper bound of the real process, so the
/// smaller of the two bounds is still an upper bound.
fn bound_in_buffer(
    ctx: Ctx<'_>,
    context: &Estimate<'_>,
    charge: &risk::poison::Charge,
    events: &mut odds::EventBuf,
) -> Result<(timeline::TimelineSummary, odds::DeathBound), UnknownWhy> {
    let single = match timeline::build_single_way_timeline(
        timeline::TimelineInputs::new(
            ctx.path,
            ctx.plan,
            ctx.input,
            context.combat,
            context.risks,
            context.multiway,
        ),
        charge,
        events,
    ) {
        Ok(summary) if summary.single_way_rows == 0 => {
            let bound = scheduled_bound(events.events(), ctx, context, charge)?;
            return Ok((summary, bound));
        }
        Ok(summary) => scheduled_bound(events.events(), ctx, context, charge)
            .map(|bound| (summary, bound))
            .ok(),
        Err(_) => None,
    };
    let summed = summed_bound(ctx, context, charge, events);
    match (single, summed) {
        (Some(single), Ok(summed)) => Ok(if score(single.1) <= score(summed.1) {
            single
        } else {
            summed
        }),
        (Some(single), Err(_)) => Ok(single),
        (None, summed) => summed,
    }
}

fn summed_bound(
    ctx: Ctx<'_>,
    context: &Estimate<'_>,
    charge: &risk::poison::Charge,
    events: &mut odds::EventBuf,
) -> Result<(timeline::TimelineSummary, odds::DeathBound), UnknownWhy> {
    let summary = timeline::build_timeline(
        timeline::TimelineInputs::new(
            ctx.path,
            ctx.plan,
            ctx.input,
            context.combat,
            context.risks,
            context.multiway,
        ),
        charge,
        events,
    )?;
    let bound = scheduled_bound(events.events(), ctx, context, charge)?;
    Ok((summary, bound))
}

/// The death bound with the guard eating carried food. Every carried ordinary
/// kind shares the two-tick eat timing (`FoodFact::is_ordinary`), so kinds pool
/// into one supply ([`pooled_food`]). Food the walk keeps (`protected_items`)
/// never reaches the input, and kinds past the six retained ones (`more_food`)
/// are left out, which only lowers the credit.
fn scheduled_bound(
    events: &[odds::Event],
    ctx: Ctx<'_>,
    context: &Estimate<'_>,
    charge: &risk::poison::Charge,
) -> Result<odds::DeathBound, UnknownWhy> {
    let input = ctx.input;
    if !context.allow.food {
        return odds::death_bound(events, input.hp);
    }
    let Some(food) = pooled_food(ctx, context)? else {
        return odds::death_bound(events, input.hp);
    };
    let observed_account = poison_pulse_now(input.poison, context.risks.poison_unknown_v);
    guarded_bound(events, input.hp, input.hp_max, food, |tick| {
        guard_tick(ctx, context, charge, observed_account, tick)
    })
}

/// The carried ordinary food as one supply: the kinds that heal at least `h`,
/// each bite credited `h`, where `h` is the carried heal that credits the most
/// healing (`bites * h`), so low-heal clutter (one cabbage beside lobsters) does
/// not shrink the pool. A cautious bite is admitted only when the pool's largest
/// heal fits (`fit_heal`): the real eater then eats a pooled kind that heals at
/// least `h`, so pooling never credits more than it heals. `None` when the pack
/// carries no ordinary food.
fn pooled_food(ctx: Ctx<'_>, context: &Estimate<'_>) -> Result<Option<Food>, UnknownWhy> {
    let mut best: Option<(u32, Food)> = None;
    for (id, _) in ctx.input.food_iter() {
        let Some(heal) = ordinary_heal(context, id)? else {
            continue;
        };
        let mut pool = Food {
            item: id,
            heal,
            fit_heal: heal,
            count: 0,
        };
        for (other, count) in ctx.input.food_iter() {
            if let Some(other_heal) =
                ordinary_heal(context, other)?.filter(|&other_heal| other_heal >= heal)
            {
                pool.count = pool.count.saturating_add(count);
                pool.fit_heal = pool.fit_heal.max(other_heal);
            }
        }
        pool.count = pool.count.min(supplies::MAX_FOOD);
        let credit = u32::from(pool.count) * u32::from(heal);
        if best.is_none_or(|(top, food)| credit > top || (credit == top && heal > food.heal)) {
            best = Some((credit, pool));
        }
    }
    Ok(best.map(|(_, food)| food))
}

/// One bite's heal of an ordinary food kind; `None` for any other item.
fn ordinary_heal(context: &Estimate<'_>, id: i32) -> Result<Option<u8>, UnknownWhy> {
    let Some(fact) = context.combat.food(id).filter(|food| food.is_ordinary()) else {
        return Ok(None);
    };
    u8::try_from(fact.heal)
        .map(Some)
        .map_err(|_| UnknownWhy::Overflow)
}

/// The damage pressure at one tick: each live attacker and each plan row
/// active then, its maximum hit once (`danger`) and its bite-window attacks
/// (`burst`).
fn tick_pressure(ctx: Ctx<'_>, context: &Estimate<'_>, tick: i32) -> (i32, i32) {
    let mut danger = 0i32;
    let mut burst = 0i32;
    for row in &ctx.plan.intervals {
        if exposure(ctx.path, row).is_ok_and(|(start, end)| tick >= start && tick < end) {
            let hit = i32::from(row.max_hit);
            danger = danger.saturating_add(hit);
            burst = burst.saturating_add(if row.hazard() {
                hit
            } else {
                hit.saturating_mul(policy::hits_before_bite(row.rate))
            });
        }
    }
    for live in ctx.input.live_iter() {
        if origin_duration(live, context.combat).is_ok_and(|end| tick < end) {
            let hit = i32::from(live.max_hit);
            danger = danger.saturating_add(hit);
            burst = burst.saturating_add(hit.saturating_mul(policy::hits_before_bite(live.rate)));
        }
    }
    (danger, burst)
}

fn guard_tick(
    ctx: Ctx<'_>,
    context: &Estimate<'_>,
    charge: &risk::poison::Charge,
    observed_account: u8,
    tick: u16,
) -> GuardTick {
    let tick = i32::from(tick);
    let (danger, burst) = tick_pressure(ctx, context, tick);
    let point = (0..ctx.path.len())
        .filter_map(|index| u16::try_from(index).ok())
        .filter_map(|index| ctx.path.point(index))
        .take_while(|point| point.tick <= tick)
        .last();
    GuardTick {
        danger: Some(danger),
        burst: Some(burst),
        poison_fire: charge.bite_reserve(tick, observed_account),
        eat_floor: 0,
        top_up: false,
        input_locked: point.is_some_and(|point| point.input_held(tick)),
    }
}

pub(super) struct ChargedBound {
    pub(super) bound: odds::DeathBound,
    pub(super) first_mark: Option<u16>,
    pub(super) residual: Option<(u16, i32)>,
}

pub(super) async fn timeline_bound_cooperative<F, U>(
    ctx: Ctx<'_>,
    context: &Estimate<'_>,
    poison: timeline::PoisonCharge,
    collected: &Exposure<'_>,
    checkpoint: &mut F,
) -> Result<ChargedBound, UnknownWhy>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    let charge = collected
        .charge(
            poison.account_pulse(),
            poison.first_account_mark(),
            checkpoint,
        )
        .await?;
    risk::checkpoint(checkpoint).await;
    let result = timeline_bound(ctx, context, &charge);
    risk::checkpoint(checkpoint).await;
    let (summary, bound) = result?;
    let first_mark = charge
        .marks_through(summary.ticks)
        .next()
        .map(|mark| mark.tick);
    Ok(ChargedBound {
        bound,
        first_mark,
        residual: charge.residual,
    })
}

/// The poison charge of a route with known rows: its death-bound refusal,
/// the bound, the poison facts the charge reports, and the crossing pulses.
pub(super) struct Charged {
    pub(super) unsurvivable: bool,
    pub(super) bound: f64,
    pub(super) receipt: PoisonReceipt,
    pub(super) pulses: [u8; MAX_DISPLAY_ROWS],
    pub(super) residual: Option<(u16, i32)>,
}

impl Charged {
    /// The outcome when the rows are unknown: nothing is charged.
    pub(super) fn uncharged() -> Self {
        Self {
            unsurvivable: false,
            bound: 1.0,
            receipt: PoisonReceipt::default(),
            pulses: [0; MAX_DISPLAY_ROWS],
            residual: None,
        }
    }
}

/// Charges a route with known rows and bounds its death risk.
pub(super) async fn charge_route<F, U>(
    ctx: Ctx<'_>,
    context: &Estimate<'_>,
    charge: timeline::PoisonCharge,
    checkpoint: &mut F,
) -> Result<Charged, UnknownWhy>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    let collected =
        Exposure::collect(ctx.path, ctx.plan, ctx.input, context.combat, checkpoint).await?;
    let mut receipt = collected.receipt;
    let pulses = collected.crossing_pulses;
    let selected = timeline_bound_cooperative(ctx, context, charge, &collected, checkpoint).await?;
    receipt.first_mark = selected.first_mark;
    Ok(Charged {
        unsurvivable: !selected.bound.admits(consts::DEATH_BOUND),
        bound: selected.bound.bound,
        receipt,
        pulses,
        residual: selected.residual,
    })
}
