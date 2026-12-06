//! Crossing lookup and the per-crossing rules: prayer protection, prayer
//! points, distance and volley.

use crate::combat::risk::*;
use crate::combat::risk::{self as risk};
use crate::combat::select;
use crate::combat::tables::CombatTables;
use crate::native::WalkAllow;
use std::future::Future;

/// The borrows one replay pass reads. Copying it passes the whole input set
/// as one value.
#[derive(Clone, Copy)]
pub(super) struct Ctx<'a> {
    pub(super) path: RoutePath<'a>,
    pub(super) plan: &'a RoutePlan,
    pub(super) input: &'a RiskInput,
    pub(super) tables: &'a CombatTables,
    pub(super) allow: WalkAllow,
}

pub(super) async fn crossing_at<'a, F, U>(
    plan: &'a RoutePlan,
    index: u16,
    checkpoint: &mut F,
) -> Option<&'a CrossingGeom>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    for crossing in &plan.crossings {
        let found = crossing.intervals.0 != crossing.intervals.1
            && crossing.first <= index
            && index <= crossing.last;
        risk::checkpoint(checkpoint).await;
        if found {
            return Some(crossing);
        }
    }
    None
}

pub(super) fn rows<'a>(plan: &'a RoutePlan, c: &CrossingGeom) -> &'a [ZoneInterval] {
    &plan.intervals[usize::from(c.intervals.0)..usize::from(c.intervals.1)]
}

pub(super) async fn margin<F, U>(plan: &RoutePlan, c: &CrossingGeom, checkpoint: &mut F) -> i32
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    let mut maximum = 0;
    for row in rows(plan, c) {
        maximum = maximum.max(i32::from(row.max_hit));
        risk::checkpoint(checkpoint).await;
    }
    maximum.max(2)
}

pub(super) fn prayer_points_needed(path: RoutePath<'_>, c: &CrossingGeom) -> Option<i32> {
    // Protection is prepared at acquisition even when attack reach comes later.
    let first = c.first.min(c.env_first);
    let hold = path.ticks().checked_sub(path.point(first)?.tick)?;
    if hold < 0 {
        return None;
    }
    // ceil((hold + 4) / 5) + 1, without overflowing hold + 8.
    Some(hold / 5 + 2 + i32::from(hold % 5 >= 2))
}

/// One style's rows agree, skipping the first row (the caller checked it).
/// The checkpoint runs on each row it reads, including the row that breaks
/// the run.
async fn one_style<F, U>(intervals: &[ZoneInterval], style: Style, checkpoint: &mut F) -> bool
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    for row in intervals.iter().skip(1) {
        let mismatch = row.unknown() || row.style != style;
        risk::checkpoint(checkpoint).await;
        if mismatch {
            return false;
        }
    }
    true
}

pub(super) async fn protect<F, U>(ctx: Ctx<'_>, c: &CrossingGeom, checkpoint: &mut F) -> bool
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    if !ctx.allow.prayer || ctx.input.other_prayers_on() || ctx.input.off_debt() {
        return false;
    }
    let intervals = rows(ctx.plan, c);
    let Some(first) = intervals.first() else {
        return false;
    };
    if first.unknown() || first.style == Style::Unknown {
        return false;
    }
    if !one_style(intervals, first.style, checkpoint).await {
        return false;
    }
    let (Some(prayer), Some(needed)) = (
        select::protect_fact(ctx.tables, first.style.into()),
        prayer_points_needed(ctx.path, c),
    ) else {
        return false;
    };
    i32::from(ctx.input.prayer_base) >= prayer.level && i32::from(ctx.input.prayer) >= needed
}

pub(super) fn distance(
    path: RoutePath<'_>,
    c: &CrossingGeom,
    i: u16,
) -> Result<Option<i32>, UnknownWhy> {
    let mut d = None;
    if c.retreat != CrossingGeom::NONE {
        d = Some(path.distance(i, c.retreat)?);
    }
    if c.forward != CrossingGeom::NONE {
        let forward = path.distance(i, c.forward)?;
        d = Some(d.map_or(forward, |old| old.min(forward)));
    }
    Ok(d)
}

pub(super) async fn volley<F, U>(
    plan: &RoutePlan,
    i: u16,
    credited: bool,
    checkpoint: &mut F,
) -> Result<i32, UnknownWhy>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    if credited {
        return Ok(0);
    }
    let mut value = 0;
    if let Some(c) = crossing_at(plan, i, checkpoint).await {
        for row in rows(plan, c) {
            if row.attack_first() <= i && i <= row.b {
                value = super::checked::add(value, i32::from(row.max_hit))?;
            }
            risk::checkpoint(checkpoint).await;
        }
    }
    Ok(value)
}
