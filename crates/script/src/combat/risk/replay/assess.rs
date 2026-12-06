//! Route assessment: the unknown gate, the poison charge, the death bound,
//! the crossing rows, the supply needs, and the reason text.

use super::checked::ceil;
mod bound;
use super::crossings::{margin, prayer_points_needed, protect, rows, volley, Ctx};
use super::damage::{exposure, input_problem, origin_duration};
use super::floor::estimated_floor_cooperative;
use super::pulse::{ordinary, poison_pulse_now};
use super::Estimate;
use crate::combat::policy;
use crate::combat::risk::poison::Exposure;
use crate::combat::risk::*;
use crate::combat::risk::{self as risk};
use crate::combat::select;
use crate::combat::tables::CombatTables;
use bound::{charge_route, Charged};
use nav_planner::contract::{LegView, RouteView};
use std::fmt::{self, Write};
use std::future::Future;
use std::sync::Arc;

/// A fixed buffer for the reason text, so an assessment allocates once.
pub(super) struct Reason {
    bytes: [u8; 1536],
    len: usize,
}

impl Reason {
    pub(super) fn new() -> Self {
        Self {
            bytes: [0; 1536],
            len: 0,
        }
    }

    pub(super) fn arc(&self) -> Arc<str> {
        Arc::from(std::str::from_utf8(&self.bytes[..self.len]).expect("only UTF-8 writes"))
    }
}

impl Write for Reason {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        if self.len + text.len() > self.bytes.len() {
            return Err(fmt::Error);
        }
        self.bytes[self.len..self.len + text.len()].copy_from_slice(text.as_bytes());
        self.len += text.len();
        Ok(())
    }
}

/// The supply needs an assessment reports, in the order they were found.
struct Needs {
    items: [Option<SupplyNeed>; 6],
    count: usize,
}

impl Needs {
    fn new() -> Self {
        Self {
            items: [None; 6],
            count: 0,
        }
    }

    fn push(&mut self, need: SupplyNeed) {
        self.items[self.count] = Some(need);
        self.count += 1;
    }
}

/// What the poison state contributes to the unknown gate and the charge.
struct PoisonGate {
    unknown: Option<UnknownWhy>,
    unknown_poison_q: Option<u8>,
    known_poison: timeline::PoisonCharge,
}

fn poison_gate(
    input: &RiskInput,
    plan: &RoutePlan,
    risks: &RiskTables,
    unknown: Option<UnknownWhy>,
) -> PoisonGate {
    let mut gate = PoisonGate {
        unknown,
        unknown_poison_q: None,
        known_poison: timeline::PoisonCharge::None,
    };
    if gate.unknown.is_some() {
        return gate;
    }
    let unknown_poison =
        matches!(input.poison, PoisonState::Unknown { .. }) && !plan.crossings.is_empty();
    if unknown_poison {
        let q = risks.poison_unknown_v;
        if q == u8::MAX {
            gate.unknown = Some(UnknownWhy::Poison);
        } else {
            gate.unknown_poison_q = Some(q);
        }
    } else {
        match timeline::known_poison_charge(input.poison, input.tick, risks.poison_unknown_v) {
            Ok(charge) => gate.known_poison = charge,
            Err(why) => gate.unknown = Some(why),
        }
    }
    gate
}

/// Notes every row whose zone or facts the replay cannot resolve, and returns
/// the first such reason when none was already set.
async fn unknown_rows<F, U>(
    plan: &RoutePlan,
    zones: ZoneTableView<'_>,
    mut unknown: Option<UnknownWhy>,
    reason: &mut Reason,
    checkpoint: &mut F,
) -> Result<Option<UnknownWhy>, UnknownWhy>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    for row in &plan.intervals {
        if let Some(class) = row.unknown_kind() {
            let _ = write!(
                reason,
                "{}: {class:?}; ",
                zones.zone(row.zone).map_err(nav_identity)?.kind().label(),
            );
            if unknown.is_none() {
                unknown = Some(match class {
                    UnknownKind::MissingFacts => UnknownWhy::MissingFacts,
                    UnknownKind::Overflow => UnknownWhy::Overflow,
                    _ => UnknownWhy::Kind(class),
                });
            }
            break;
        }
        risk::checkpoint(checkpoint).await;
    }
    Ok(unknown)
}

async fn find_no_way_out<F, U>(
    plan: &RoutePlan,
    permitted: bool,
    checkpoint: &mut F,
) -> Option<CrossingGeom>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    for crossing in &plan.crossings {
        if !crossing.has_way_out() && !permitted {
            return Some(*crossing);
        }
        risk::checkpoint(checkpoint).await;
    }
    None
}

/// The summed volley and the worst-case damage of the live origin attackers.
async fn origin_totals<F, U>(
    input: &RiskInput,
    tables: &CombatTables,
    checkpoint: &mut F,
) -> Result<(u64, u64), UnknownWhy>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    let mut volley = 0u64;
    let mut worst = 0u64;
    for live in input.live_iter() {
        let duration = origin_duration(live, tables)?;
        volley = volley.saturating_add(u64::from(live.max_hit));
        let events = u64::try_from(ceil(duration, i32::from(live.rate))?)
            .map_err(|_| UnknownWhy::Overflow)?;
        worst = worst.saturating_add(u64::from(live.max_hit).saturating_mul(events));
        if live.due().is_some() {
            worst = worst.saturating_add(u64::from(live.max_hit));
        }
        risk::checkpoint(checkpoint).await;
    }
    Ok((volley, worst))
}

/// What the crossing sweep reads from the assessment so far.
struct Sweep<'a, 'e> {
    path: RoutePath<'a>,
    input: &'a RiskInput,
    context: &'a Estimate<'e>,
    zones: ZoneTableView<'e>,
    /// False once any unknown was found: no protection, floor or volley is
    /// computed then.
    known: bool,
    pulses: [u8; MAX_DISPLAY_ROWS],
    /// The origin attackers' `(summed volley, worst damage)`.
    origin: (u64, u64),
}

/// The display rows and maxima one sweep produced.
struct SweepOut {
    display: Vec<Crossing>,
    max_volley: u64,
    unaffordable_floor: Option<(u16, i32)>,
}

/// What one crossing's tick-by-tick sweep yields.
struct CrossingCosts {
    volley: u64,
    floor_deep: u64,
    unaffordable: Option<(u16, i32)>,
}

/// The per-crossing values a display row carries.
struct RowFacts {
    credited: bool,
    ticks: u16,
    worst: u64,
    volley: u64,
    floor_deep: u64,
    pulse: u8,
}

impl Sweep<'_, '_> {
    fn ctx<'s>(&'s self, plan: &'s RoutePlan) -> Ctx<'s> {
        Ctx {
            path: self.path,
            plan,
            input: self.input,
            tables: self.context.combat,
            allow: self.context.allow,
        }
    }

    async fn run<F, U>(
        &self,
        plan: &mut RoutePlan,
        checkpoint: &mut F,
    ) -> Result<SweepOut, UnknownWhy>
    where
        F: FnMut() -> U,
        U: Future<Output = ()>,
    {
        let mut out = SweepOut {
            display: Vec::with_capacity(plan.crossings.len().min(MAX_DISPLAY_ROWS)),
            max_volley: self.origin.0,
            unaffordable_floor: None,
        };
        for index in 0..plan.crossings.len() {
            let crossing = plan.crossings[index];
            let credited = self.known && protect(self.ctx(plan), &crossing, checkpoint).await;
            if credited {
                let raised = rows(plan, &crossing).first().map(|row| row.style);
                plan.crossings[index].pre_raise = raised;
            }
            let costs = self.crossing_costs(plan, &crossing, checkpoint).await?;
            if out.unaffordable_floor.is_none() {
                out.unaffordable_floor = costs.unaffordable;
            }
            let mut volley_max = costs.volley;
            let mut worst = if credited { volley_max } else { 0 };
            if self.known && !credited {
                worst = worst
                    .saturating_add(self.unpredicted_worst(plan, &crossing, checkpoint).await?);
            }
            if index == 0 {
                volley_max = volley_max.saturating_add(self.origin.0);
                worst = worst.saturating_add(self.origin.1);
            }
            out.max_volley = out.max_volley.max(volley_max);
            let ticks = u16::try_from(self.path.exposure_ticks(crossing.first, crossing.last)?)
                .unwrap_or(u16::MAX);
            if out.display.len() < MAX_DISPLAY_ROWS {
                let facts = RowFacts {
                    credited,
                    ticks,
                    worst,
                    volley: volley_max,
                    floor_deep: costs.floor_deep,
                    pulse: self.pulses[out.display.len()],
                };
                let row = self.display_row(plan, &crossing, facts, checkpoint).await?;
                out.display.push(row);
            }
            risk::checkpoint(checkpoint).await;
        }
        Ok(out)
    }

    /// The volley and floor a crossing's entering ticks can cost, and the
    /// first entering tick whose floor reaches max HP.
    async fn crossing_costs<F, U>(
        &self,
        plan: &RoutePlan,
        crossing: &CrossingGeom,
        checkpoint: &mut F,
    ) -> Result<CrossingCosts, UnknownWhy>
    where
        F: FnMut() -> U,
        U: Future<Output = ()>,
    {
        let ctx = self.ctx(plan);
        let mut costs = CrossingCosts {
            volley: 0,
            floor_deep: 0,
            unaffordable: None,
        };
        for i in crossing.first..=crossing.last {
            let v = volley(plan, i, false, checkpoint).await?;
            costs.volley = costs
                .volley
                .max(u64::try_from(v).map_err(|_| UnknownWhy::Overflow)?);
            if self.known {
                let floor = estimated_floor_cooperative(ctx, i, checkpoint).await?;
                costs.floor_deep = costs
                    .floor_deep
                    .max(u64::try_from(floor.unwrap_or(255).max(0)).unwrap_or(u64::MAX));
                if costs.unaffordable.is_none()
                    && floor.is_some_and(|cost| cost >= i32::from(ctx.input.hp_max))
                {
                    costs.unaffordable = Some((i, floor.unwrap_or(255)));
                }
            }
            risk::checkpoint(checkpoint).await;
        }
        Ok(costs)
    }

    /// The damage a crossing's uncredited rows can land across their spans.
    async fn unpredicted_worst<F, U>(
        &self,
        plan: &RoutePlan,
        crossing: &CrossingGeom,
        checkpoint: &mut F,
    ) -> Result<u64, UnknownWhy>
    where
        F: FnMut() -> U,
        U: Future<Output = ()>,
    {
        let mut worst = 0u64;
        for row in rows(plan, crossing) {
            let (start, end) = exposure(self.path, row)?;
            let count = if row.hazard() {
                1
            } else {
                u64::try_from(ceil(end - start, i32::from(row.rate))?)
                    .map_err(|_| UnknownWhy::Overflow)?
            };
            worst = worst.saturating_add(u64::from(row.max_hit).saturating_mul(count));
            risk::checkpoint(checkpoint).await;
        }
        Ok(worst)
    }

    async fn display_row<F, U>(
        &self,
        plan: &RoutePlan,
        crossing: &CrossingGeom,
        facts: RowFacts,
        checkpoint: &mut F,
    ) -> Result<Crossing, UnknownWhy>
    where
        F: FnMut() -> U,
        U: Future<Output = ()>,
    {
        let intervals = rows(plan, crossing);
        let first = intervals.first().ok_or(UnknownWhy::Overflow)?;
        let max_hit =
            display_u8(u64::try_from(margin(plan, crossing, checkpoint).await).unwrap_or(u64::MAX));
        let mut rate = u8::MAX;
        let mut has_unknown = false;
        for row in intervals {
            rate = rate.min(row.rate);
            has_unknown |= row.unknown();
            risk::checkpoint(checkpoint).await;
        }
        Ok(Crossing {
            key: first.key(self.zones)?,
            first: crossing.first,
            last: crossing.last,
            ticks: facts.ticks,
            worst: u16::try_from(facts.worst).unwrap_or(u16::MAX),
            volley: display_u8(facts.volley),
            max_hit,
            rate: if intervals.is_empty() { 0 } else { rate },
            poison: facts.pulse,
            style: first.style,
            floor_deep: display_u8(facts.floor_deep),
            bites: 0,
            single: false,
            protect_credited: facts.credited,
            unknown: has_unknown,
        })
    }
}

/// The prayer points a style's uncredited crossings need: the largest
/// requirement, or none when every crossing is credited or of another style.
async fn points_needed_for_style<F, U>(
    ctx: Ctx<'_>,
    style: Style,
    checkpoint: &mut F,
) -> Option<i32>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    let mut needed = None;
    for crossing in &ctx.plan.crossings {
        let mut same_style = true;
        for row in rows(ctx.plan, crossing) {
            if row.unknown() || row.style != style {
                same_style = false;
            }
            risk::checkpoint(checkpoint).await;
            if !same_style {
                break;
            }
        }
        if same_style && !protect(ctx, crossing, checkpoint).await {
            if let Some(points) = prayer_points_needed(ctx.path, crossing) {
                needed = Some(needed.map_or(points, |old: i32| old.max(points)));
            }
        }
        risk::checkpoint(checkpoint).await;
    }
    needed
}

async fn prayer_needs<F, U>(
    ctx: Ctx<'_>,
    needs: &mut Needs,
    checkpoint: &mut F,
) -> Result<(), UnknownWhy>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    for style in [Style::Melee, Style::Ranged] {
        let Some(prayer) = select::protect_fact(ctx.tables, style.into()) else {
            continue;
        };
        let Some(needed) = points_needed_for_style(ctx, style, checkpoint).await else {
            continue;
        };
        if i32::from(ctx.input.prayer_base) < prayer.level {
            let level = u8::try_from(prayer.level).map_err(|_| UnknownWhy::Overflow)?;
            needs.push(SupplyNeed::Info(InfoNeed::Protect { style, level }));
        }
        if i32::from(ctx.input.prayer) < needed {
            let needed = u16::try_from(needed).map_err(|_| UnknownWhy::Overflow)?;
            needs.push(SupplyNeed::Info(InfoNeed::PrayerPoints { needed }));
        }
    }
    Ok(())
}

/// The pulse the poison state will charge and whether it is an onset: the
/// observed per-tick value, or the unknown bound when it is still unknown.
fn poison_need(poison: PoisonState, unknown_v: u8) -> Option<(u8, bool)> {
    match poison {
        PoisonState::Onset { .. } => Some((unknown_v, true)),
        PoisonState::Poisoned {
            per_tick,
            hit_since_mark,
            ..
        } => Some((
            if hit_since_mark {
                per_tick.max(unknown_v)
            } else {
                per_tick
            },
            false,
        )),
        PoisonState::Unknown { .. } | PoisonState::Clear | PoisonState::Immune { .. } => None,
    }
}

/// Writes the poison notes and reports whether an antipoison is needed.
fn poison_notes(
    reason: &mut Reason,
    combat: &CombatTables,
    content_residual: Option<(u16, i32)>,
    poison_need: Option<(u8, bool)>,
) -> bool {
    if let Some((value, ident)) = content_residual {
        let name = facts::effective_npc_row(ident, combat).map_or("an NPC", |npc| {
            npc.display.as_deref().unwrap_or(&npc.config)
        });
        let residual = risk::poison::residual_damage(value);
        let _ = write!(
            reason,
            "poisoned by {name} on the way: up to {residual} damage after arrival; "
        );
    }
    let needed = content_residual.is_some() || poison_need.is_some_and(|(pulse, _)| pulse != 0);
    if let Some((pulse, onset)) = poison_need.filter(|(pulse, _)| *pulse != 0) {
        if onset {
            let _ = write!(
                reason,
                "poisoned (onset, up to {pulse} per 30 ticks): drink an antipoison to clear; "
            );
        } else {
            let _ = write!(
                reason,
                "poisoned ({pulse} per 30 ticks): drink an antipoison to clear; "
            );
        }
    }
    needed
}

fn write_verdict(reason: &mut Reason, unknown_q: Option<u8>, verdict: &Verdict, bound: f64) {
    if let Some(q) = unknown_q {
        let _ = write!(reason, "unknown poison charged at {q} per 30 ticks; ");
    }
    match verdict {
        Verdict::Survivable => {
            let _ = write!(
                reason,
                "chance of death at most {:.1}% (bound {:.0}%), without eating, prayer or escape counted; ",
                bound * 100.0,
                consts::DEATH_BOUND * 100.0,
            );
        }
        Verdict::Unsurvivable => {
            let _ = write!(
                reason,
                "the model's upper bound on the chance of death is {:.1}%; at most {:.0}% is admitted (carried ordinary food counted; no prayer or escape counted); ",
                bound * 100.0,
                consts::DEATH_BOUND * 100.0,
            );
        }
        Verdict::Unknown(why) => {
            let _ = write!(reason, "Route assessment unknown: {why}; ");
        }
    }
}

fn write_no_way_out(
    reason: &mut Reason,
    route: RouteView<'_>,
    zones: ZoneTableView<'_>,
    plan: &RoutePlan,
    crossing: &CrossingGeom,
) -> Result<(), UnknownWhy> {
    let ending = rows(plan, crossing).last().ok_or(UnknownWhy::Overflow)?;
    let kind = zones.zone(ending.zone).map_err(nav_identity)?.kind();
    let _ = write!(reason, "NoWayOut: ends inside {}; ", kind.label());
    if let Some(LegView::Transport(hop)) = usize::from(crossing.leg)
        .checked_sub(1)
        .and_then(|leg| route.leg(leg).ok())
    {
        let _ = write!(reason, "entered by {:?}; ", hop.kind());
    } else {
        let _ = write!(reason, "standing inside or transport-entered; ");
    }
    let _ = write!(reason, "no way out on foot; ");
    Ok(())
}

/// The supply needs of a route: prayer, plus the antipoison a known route's
/// poison notes call for.
async fn supply_needs<F, U>(
    ctx: Ctx<'_>,
    context: &Estimate<'_>,
    known: bool,
    residual: Option<(u16, i32)>,
    reason: &mut Reason,
    checkpoint: &mut F,
) -> Result<Box<[SupplyNeed]>, UnknownWhy>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    let mut needs = Needs::new();
    prayer_needs(ctx, &mut needs, checkpoint).await?;
    if known {
        let notes_need = poison_notes(
            reason,
            context.combat,
            residual,
            poison_need(ctx.input.poison, context.risks.poison_unknown_v),
        );
        if notes_need {
            needs.push(SupplyNeed::Info(InfoNeed::Antipoison));
        }
    }
    let mut supplies = Vec::with_capacity(needs.count);
    supplies.extend(needs.items.into_iter().flatten());
    Ok(supplies.into_boxed_slice())
}

/// The origin attackers' totals when the rows are known, else zero.
async fn origin_if_known<F, U>(
    known: bool,
    input: &RiskInput,
    combat: &CombatTables,
    checkpoint: &mut F,
) -> Result<(u64, u64), UnknownWhy>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    if known {
        origin_totals(input, combat, checkpoint).await
    } else {
        Ok((0, 0))
    }
}

pub(super) async fn assess_inner<F, U>(
    route: RouteView<'_>,
    context: &Estimate<'_>,
    input: RiskInput,
    reason: &mut Reason,
    checkpoint: &mut F,
) -> Result<RouteAssessment, UnknownWhy>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    let path = RoutePath::new(route)?;
    let zones = context.zones.ok_or(UnknownWhy::NoZoneTable)?;
    let mut plan = geometry::build_plan_cooperative(
        path,
        zones,
        context.risks,
        context.wilderness,
        &input,
        checkpoint,
    )
    .await?;
    // Incomplete geometry cannot support numeric risk or no-way-out decisions.
    if !plan.complete {
        return Err(UnknownWhy::Overflow);
    }

    let unknown = unknown_rows(
        &plan,
        zones,
        input_problem(&input, context.combat),
        reason,
        checkpoint,
    )
    .await?;
    let gate = poison_gate(&input, &plan, context.risks, unknown);
    let unknown = gate.unknown;
    let known = unknown.is_none();
    let charged = if known {
        let ctx = Ctx {
            path,
            plan: &plan,
            input: &input,
            tables: context.combat,
            allow: context.allow,
        };
        let charge = gate
            .unknown_poison_q
            .map_or(gate.known_poison, |q| timeline::PoisonCharge::Unknown { q });
        charge_route(ctx, context, charge, checkpoint).await?
    } else {
        Charged::uncharged()
    };
    let no_way_out = if known {
        find_no_way_out(&plan, context.permitted, checkpoint).await
    } else {
        None
    };
    let verdict = if charged.unsurvivable || no_way_out.is_some() {
        Verdict::Unsurvivable
    } else {
        unknown.map_or(Verdict::Survivable, Verdict::Unknown)
    };

    let origin = origin_if_known(known, &input, context.combat, checkpoint).await?;
    let swept = Sweep {
        path,
        input: &input,
        context,
        zones,
        known,
        pulses: charged.pulses,
        origin,
    }
    .run(&mut plan, checkpoint)
    .await?;

    let supplies = supply_needs(
        Ctx {
            path,
            plan: &plan,
            input: &input,
            tables: context.combat,
            allow: context.allow,
        },
        context,
        known,
        charged.residual,
        reason,
        checkpoint,
    )
    .await?;

    write_verdict(reason, gate.unknown_poison_q, &verdict, charged.bound);
    if let Some(crossing) = no_way_out {
        write_no_way_out(reason, route, zones, &plan, &crossing)?;
    }
    if let Some((index, cost)) = swept.unaffordable_floor {
        write_unaffordable(reason, path, index, cost, input.hp_max)?;
    }
    write_first_row(reason, zones, &plan)?;

    Ok(RouteAssessment {
        verdict,
        more: display_u8(u64::try_from(plan.crossings.len().saturating_sub(8)).unwrap_or(u64::MAX)),
        plan,
        crossings: swept.display.into_boxed_slice(),
        supplies,
        hp_after: input.hp,
        volley: display_u8(swept.max_volley),
        bound: charged.bound,
        poison: charged.receipt,
        input,
        generation: context.generation,
        reason: reason.arc(),
    })
}

/// Writes the zone and spawn tile of the route's first interval.
fn write_first_row(
    reason: &mut Reason,
    zones: ZoneTableView<'_>,
    plan: &RoutePlan,
) -> Result<(), UnknownWhy> {
    if let Some(row) = plan.intervals.first() {
        let kind = zones.zone(row.zone).map_err(nav_identity)?.kind();
        let _ = write!(
            reason,
            "{}{} at {},{}; ",
            if row.a == 0 {
                "standing inside "
            } else {
                "Route crosses "
            },
            kind.label(),
            row.spawn.tile().x,
            row.spawn.tile().z
        );
    }
    Ok(())
}

/// Writes the way out that a sweep found unaffordable at max HP.
fn write_unaffordable(
    reason: &mut Reason,
    path: RoutePath<'_>,
    index: u16,
    cost: i32,
    hp_max: u8,
) -> Result<(), UnknownWhy> {
    let point = path.point(index).ok_or(UnknownWhy::Overflow)?;
    let _ = write!(
        reason,
        "way out at {},{} costs {cost}, max HP {hp_max}; ",
        point.tile.x, point.tile.z,
    );
    Ok(())
}

fn display_u8(value: u64) -> u8 {
    u8::try_from(value).unwrap_or(u8::MAX)
}
