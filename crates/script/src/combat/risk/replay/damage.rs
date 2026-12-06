//! Damage the plan's rows and live threats can land at one tick, or inside a
//! window before a bite, and the input checks that gate a replay.

use super::checked::{add, mul};
use super::crossings::{protect, rows, volley, Ctx};
use crate::combat::risk::consts::LAG;
use crate::combat::risk::*;
use crate::combat::risk::{self as risk};
use crate::combat::tables::CombatTables;
use crate::combat::{policy, ActorKind};
use std::future::Future;

/// One window of ticks, inclusive on both ends.
#[derive(Clone, Copy)]
struct Window {
    low: i32,
    high: i32,
}

impl Window {
    fn contains(self, tick: i32) -> bool {
        (self.low..=self.high).contains(&tick)
    }
}

/// Running `(danger, burst)` sums over one window.
#[derive(Clone, Copy)]
struct Tally {
    danger: i32,
    burst: i32,
}

pub(in crate::combat::risk) fn exposure(
    path: RoutePath<'_>,
    row: &ZoneInterval,
) -> Result<(i32, i32), UnknownWhy> {
    let start = path
        .point(row.attack_first())
        .ok_or(UnknownWhy::Overflow)?
        .tick;
    let end = path.interval_end_tick(row)?;
    Ok((start, end))
}

pub(super) fn origin_duration(live: &LiveRow, tables: &CombatTables) -> Result<i32, UnknownWhy> {
    let npc = facts::effective_npc_row(live.ident, tables).ok_or(UnknownWhy::AlreadyEngaged)?;
    let kind = KindRisk::from_npc(npc, tables);
    timeline::attack_duration(&kind)
}

/// The first row index after the escape prefix: every interval before the
/// first crossing is standing or escaping exposure.
fn escape_end(plan: &RoutePlan) -> usize {
    plan.crossings
        .first()
        .map_or(plan.intervals.len(), |c| usize::from(c.intervals.0))
}

/// One interval's damage inside the window: its maximum hit once, and once
/// per attack it can make in the window.
fn row_window(
    path: RoutePath<'_>,
    row: &ZoneInterval,
    window: Window,
) -> Result<(i32, i32), UnknownWhy> {
    let (start, end) = exposure(path, row)?;
    let hit = i32::from(row.max_hit);
    Ok(if row.hazard() {
        if window.contains(start) {
            (hit, hit)
        } else {
            (0, 0)
        }
    } else if start <= window.high && end > window.low {
        (hit, mul(hit, policy::hits_before_bite(row.rate))?)
    } else {
        (0, 0)
    })
}

async fn add_window_rows<F, U>(
    path: RoutePath<'_>,
    intervals: &[ZoneInterval],
    window: Window,
    mut tally: Tally,
    checkpoint: &mut F,
) -> Result<Tally, UnknownWhy>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    for row in intervals {
        let (one, many) = row_window(path, row, window)?;
        tally.danger = add(tally.danger, one)?;
        tally.burst = add(tally.burst, many)?;
        risk::checkpoint(checkpoint).await;
    }
    Ok(tally)
}

/// The worst volley a credited crossing can make over its attack ticks.
async fn worst_volley<F, U>(
    plan: &RoutePlan,
    c: &CrossingGeom,
    checkpoint: &mut F,
) -> Result<i32, UnknownWhy>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    let mut worst = 0;
    for i in c.first..=c.last {
        worst = worst.max(volley(plan, i, false, checkpoint).await?);
    }
    Ok(worst)
}

/// The damage the plan's own rows can land in the ticks before a bite sent
/// at `tick` takes effect (`tick + 1` through `tick + LAG`): the sum of each
/// attacker's maximum hit once (`danger`, what the real eater reads from its
/// live threats) and once per attack it can make inside the window
/// (`burst`, [`policy::hits_before_bite`], what the real eater's critical
/// floor reads). A credited protection removes a crossing's attackers from
/// both, as the replay's own `hits` does; a fixed hazard and a queued launch
/// hit once.
pub(super) async fn window_damage<F, U>(
    ctx: Ctx<'_>,
    tick: i32,
    checkpoint: &mut F,
) -> Result<(i32, i32), UnknownWhy>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    let window = Window {
        low: add(tick, 1)?,
        high: add(tick, LAG)?,
    };
    let mut tally = Tally {
        danger: 0,
        burst: 0,
    };
    for c in &ctx.plan.crossings {
        if protect(ctx, c, checkpoint).await {
            let in_window =
                window.contains(ctx.path.point(c.first).ok_or(UnknownWhy::Overflow)?.tick);
            let worst = if in_window {
                worst_volley(ctx.plan, c, checkpoint).await?
            } else {
                0
            };
            tally.danger = add(tally.danger, worst)?;
            tally.burst = add(tally.burst, worst)?;
            risk::checkpoint(checkpoint).await;
            continue;
        }
        tally = add_window_rows(ctx.path, rows(ctx.plan, c), window, tally, checkpoint).await?;
    }
    let escape = &ctx.plan.intervals[..escape_end(ctx.plan)];
    tally = add_window_rows(ctx.path, escape, window, tally, checkpoint).await?;
    for live in ctx.input.live_iter() {
        let hit = i32::from(live.max_hit);
        if window.low < origin_duration(live, ctx.tables)? {
            tally.danger = add(tally.danger, hit)?;
            tally.burst = add(tally.burst, mul(hit, policy::hits_before_bite(live.rate))?)?;
        }
        if live
            .due()
            .is_some_and(|due| window.contains(i32::from(due.wrapping_sub(ctx.input.tick))))
        {
            tally.danger = add(tally.danger, hit)?;
            tally.burst = add(tally.burst, hit)?;
        }
        risk::checkpoint(checkpoint).await;
    }
    Ok((tally.danger, tally.burst))
}

/// The damage one row lands exactly at `tick`: a fixed hazard hits once at
/// its start, and any other row hits once per attack tick inside its span.
fn row_hit(path: RoutePath<'_>, row: &ZoneInterval, tick: i32) -> Result<i32, UnknownWhy> {
    let (start, end) = exposure(path, row)?;
    let hit = i32::from(row.max_hit);
    Ok(if row.hazard() {
        if tick == start {
            hit
        } else {
            0
        }
    } else if tick >= start && tick < end && (tick - start) % i32::from(row.rate) == 0 {
        hit
    } else {
        0
    })
}

pub(super) async fn hits<F, U>(
    ctx: Ctx<'_>,
    tick: i32,
    checkpoint: &mut F,
) -> Result<i32, UnknownWhy>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    let mut damage = 0;
    for c in &ctx.plan.crossings {
        if protect(ctx, c, checkpoint).await {
            if tick == ctx.path.point(c.first).ok_or(UnknownWhy::Overflow)?.tick {
                damage = add(damage, worst_volley(ctx.plan, c, checkpoint).await?)?;
            }
            risk::checkpoint(checkpoint).await;
            continue;
        }
        for row in rows(ctx.plan, c) {
            damage = add(damage, row_hit(ctx.path, row, tick)?)?;
            risk::checkpoint(checkpoint).await;
        }
        risk::checkpoint(checkpoint).await;
    }
    // Initial envelope exposure is still physical damage, but escaping it is
    // never an entering-crossing admission obligation.
    for row in &ctx.plan.intervals[..escape_end(ctx.plan)] {
        damage = add(damage, row_hit(ctx.path, row, tick)?)?;
        risk::checkpoint(checkpoint).await;
    }
    for live in ctx.input.live.iter().take(usize::from(ctx.input.live_len)) {
        let duration = origin_duration(live, ctx.tables)?;
        if tick < duration && tick % i32::from(live.rate) == 0 {
            damage = add(damage, i32::from(live.max_hit))?;
        }
        // Pending launch damage is raw, independent of admission prayer credit.
        if live
            .due()
            .is_some_and(|due| tick == i32::from(due.wrapping_sub(ctx.input.tick)))
        {
            damage = add(damage, i32::from(live.max_hit))?;
        }
        risk::checkpoint(checkpoint).await;
    }
    Ok(damage)
}

/// A live threat whose attacker, rate or definition the replay cannot trust.
fn live_unknown(live: &LiveRow, tables: &CombatTables) -> bool {
    live.actor.kind != ActorKind::Npc
        || live.rate == 0
        || facts::effective_npc_row(live.ident, tables)
            .is_none_or(|row| KindRisk::from_npc(row, tables).unknown_for().is_some())
}

pub(super) fn input_problem(input: &RiskInput, tables: &CombatTables) -> Option<UnknownWhy> {
    if input.overflow() || input.live_len > 4 || input.food_len > 6 {
        return Some(UnknownWhy::Overflow);
    }
    if input.unattributed()
        || input
            .live
            .iter()
            .take(usize::from(input.live_len))
            .any(|live| live_unknown(live, tables))
    {
        return Some(UnknownWhy::AlreadyEngaged);
    }
    if input.missing_facts() || input.hp == 0 || input.hp_max == 0 {
        return Some(UnknownWhy::MissingFacts);
    }
    if input.input_locked() {
        return Some(UnknownWhy::InputLock);
    }
    None
}
