//! The route floor and the eat line: the damage a route can still cost from a
//! tile, and the caller's floor for an eat.

use super::checked::{add, ceil, mul};
use super::crossings::{crossing_at, distance, margin, protect, rows, volley, Ctx};
use super::pulse::{poison_pulse_now, tile_poison};
use crate::combat::risk::consts::{LAG, PACE_AHEAD, TOPUP_WINDOW};
use crate::combat::risk::poison::escape_damage;
use crate::combat::risk::*;
use crate::combat::risk::{self as risk};
use crate::combat::tables::CombatTables;
use crate::native::WalkAllow;
use std::future::Future;

/// The shared empty-live-set candidate cost. S2 never caps the zone sum by
/// nearby scene counts or assumes single-way coverage.
pub fn candidate_cost(
    path: RoutePath<'_>,
    plan: &RoutePlan,
    i: u16,
    credited: bool,
) -> Result<Option<i32>, UnknownWhy> {
    let mut checkpoint = || std::future::ready(());
    risk::drive_synchronously(candidate_cost_cooperative(
        path,
        plan,
        i,
        credited,
        &mut checkpoint,
    ))
}

async fn candidate_cost_cooperative<F, U>(
    path: RoutePath<'_>,
    plan: &RoutePlan,
    i: u16,
    credited: bool,
    checkpoint: &mut F,
) -> Result<Option<i32>, UnknownWhy>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    let Some(c) = crossing_at(plan, i, checkpoint).await else {
        return Ok(Some(0));
    };
    let Some(d) = distance(path, c, i)? else {
        return Ok(None);
    };
    let mut damage = 0;
    if !credited {
        for row in rows(plan, c) {
            if row.attack_first() <= i && i <= row.b && !row.hazard() {
                damage = add(
                    damage,
                    mul(
                        i32::from(row.max_hit),
                        ceil(add(d, LAG)?, i32::from(row.rate))?,
                    )?,
                )?;
            }
            risk::checkpoint(checkpoint).await;
        }
    }
    Ok(Some(damage))
}

/// Floor with no live rows. None means no executable on-foot way out.
pub fn estimated_floor(
    path: RoutePath<'_>,
    plan: &RoutePlan,
    i: u16,
    input: &RiskInput,
    tables: &CombatTables,
    allow: WalkAllow,
) -> Result<Option<i32>, UnknownWhy> {
    let mut checkpoint = || std::future::ready(());
    risk::drive_synchronously(estimated_floor_cooperative(
        Ctx {
            path,
            plan,
            input,
            tables,
            allow,
        },
        i,
        &mut checkpoint,
    ))
}

pub(super) async fn estimated_floor_cooperative<F, U>(
    ctx: Ctx<'_>,
    i: u16,
    checkpoint: &mut F,
) -> Result<Option<i32>, UnknownWhy>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    let (path, plan, input) = (ctx.path, ctx.plan, ctx.input);
    let Some(c) = crossing_at(plan, i, checkpoint).await else {
        return Ok(Some(0));
    };
    let mut cost = 0;
    let mut poison = 0;
    let account = poison_pulse_now(input.poison, ctx.tables.unknown_poison_pulse());
    for ahead in 0..=PACE_AHEAD {
        let Some(j) = i
            .checked_add(ahead)
            .filter(|j| usize::from(*j) < path.len())
        else {
            continue;
        };
        let Some(next) = crossing_at(plan, j, checkpoint).await else {
            continue;
        };
        let Some(d) = distance(path, next, j)? else {
            return Ok(None);
        };
        let credited = protect(ctx, next, checkpoint).await;
        let Some(value) = candidate_cost_cooperative(path, plan, j, credited, checkpoint).await?
        else {
            return Ok(None);
        };
        cost = cost.max(value);
        poison = poison.max(escape_damage(
            add(d, LAG)?,
            account,
            tile_poison(path, plan, next, j, input)?,
        )?);
    }
    Ok(Some(add(
        add(cost, poison)?,
        margin(plan, c, checkpoint).await,
    )?))
}

/// Exact caller line. It raises caution without changing the observed burst.
pub fn eat_line(
    path: RoutePath<'_>,
    plan: &RoutePlan,
    i: u16,
    input: &RiskInput,
    tables: &CombatTables,
    allow: WalkAllow,
) -> Result<i32, UnknownWhy> {
    let mut checkpoint = || std::future::ready(());
    risk::drive_synchronously(eat_line_cooperative(
        Ctx {
            path,
            plan,
            input,
            tables,
            allow,
        },
        i,
        &mut checkpoint,
    ))
}

/// The slowest rate of any crossing this tile can top up before, or 4 for a
/// crossing with no rows. `u8::MAX` when no crossing is in the top-up window.
async fn top_up_rate<F, U>(
    path: RoutePath<'_>,
    plan: &RoutePlan,
    i: u16,
    checkpoint: &mut F,
) -> Result<u8, UnknownWhy>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    let mut minimum_rate = u8::MAX;
    for c in &plan.crossings {
        if c.intervals.0 != c.intervals.1
            && c.last >= i
            && path.distance(i, c.first.max(i))? <= TOPUP_WINDOW
        {
            minimum_rate = minimum_rate.min(crossing_rate(plan, c, checkpoint).await);
        }
        risk::checkpoint(checkpoint).await;
    }
    Ok(minimum_rate)
}

/// The fastest rate among a crossing's rows, or 4 when it has none.
async fn crossing_rate<F, U>(plan: &RoutePlan, c: &CrossingGeom, checkpoint: &mut F) -> u8
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    let mut rate = u8::MAX;
    let mut has_rows = false;
    for row in rows(plan, c) {
        rate = rate.min(row.rate);
        has_rows = true;
        risk::checkpoint(checkpoint).await;
    }
    if has_rows {
        rate
    } else {
        4
    }
}

/// The eat line when no crossing is in the top-up window: only the poison
/// pulse (when charged) can still land.
fn idle_eat_line(input: &RiskInput, tables: &CombatTables) -> i32 {
    match input.poison {
        PoisonState::Onset { .. } | PoisonState::Poisoned { .. } => {
            2 * i32::from(poison_pulse_now(
                input.poison,
                tables.unknown_poison_pulse(),
            )) + 1
        }
        PoisonState::Unknown { .. } | PoisonState::Clear | PoisonState::Immune { .. } => 0,
    }
}

/// The highest candidate cost, the margin, and the poison pulse over the
/// look-ahead window of `look` ticks.
async fn lookahead<F, U>(
    ctx: Ctx<'_>,
    i: u16,
    look: u16,
    checkpoint: &mut F,
) -> Result<(i32, i32, u8), UnknownWhy>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    let (path, plan, input) = (ctx.path, ctx.plan, ctx.input);
    let mut highest = 0;
    let mut m = 2;
    let mut content_pulse = match crossing_at(plan, i, checkpoint).await {
        Some(c) => tile_poison(path, plan, c, i, input)?,
        None => 0,
    };
    for ahead in 1..=look {
        let Some(j) = i
            .checked_add(ahead)
            .filter(|j| usize::from(*j) < path.len())
        else {
            break;
        };
        if let Some(c) = crossing_at(plan, j, checkpoint).await {
            content_pulse = content_pulse.max(tile_poison(path, plan, c, j, input)?);
            m = m.max(margin(plan, c, checkpoint).await);
            let credited = protect(ctx, c, checkpoint).await;
            highest = highest.max(
                candidate_cost_cooperative(path, plan, j, credited, checkpoint)
                    .await?
                    .unwrap_or(i32::MAX),
            );
        }
        risk::checkpoint(checkpoint).await;
    }
    Ok((highest, m, content_pulse))
}

pub(super) async fn eat_line_cooperative<F, U>(
    ctx: Ctx<'_>,
    i: u16,
    checkpoint: &mut F,
) -> Result<i32, UnknownWhy>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    let (path, plan, input) = (ctx.path, ctx.plan, ctx.input);
    let minimum_rate = top_up_rate(path, plan, i, checkpoint).await?;
    if minimum_rate == u8::MAX {
        return Ok(idle_eat_line(input, ctx.tables));
    }
    let look = u16::from(minimum_rate)
        .checked_mul(2)
        .ok_or(UnknownWhy::Overflow)?;
    let (highest, m, content_pulse) = lookahead(ctx, i, look, checkpoint).await?;
    let next = i
        .checked_add(1)
        .filter(|j| usize::from(*j) < path.len())
        .unwrap_or(i);
    let credited = match crossing_at(plan, next, checkpoint).await {
        Some(c) => protect(ctx, c, checkpoint).await,
        None => false,
    };
    let v = volley(plan, next, credited, checkpoint)
        .await?
        .max(volley(plan, i, credited, checkpoint).await?);
    let reserve = escape_damage(
        add(i32::from(look), LAG)?,
        poison_pulse_now(input.poison, ctx.tables.unknown_poison_pulse()),
        content_pulse,
    )?;
    Ok(add(add(add(highest, m)?, v)?, reserve)?.max(add(mul(v, 2)?, 1)?))
}
