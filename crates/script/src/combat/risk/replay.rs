//! Replay and route assessment over a planned route. The crossing rules,
//! floors, damage windows, the tick driver and the assessment phases live in
//! the child modules; this file keeps the public entry points and the types
//! they return.

mod assess;
mod checked;
mod crossings;
mod damage;
mod floor;
mod pulse;
mod simulate;

pub(super) use damage::exposure;
pub use floor::{candidate_cost, eat_line, estimated_floor};
pub use simulate::ReplayInputs;

use super::*;
use crate::combat::tables::CombatTables;
use crate::native::WalkAllow;
use nav_planner::contract::{MultiwayView, RouteView, WildernessView};
use std::fmt::Write;
use std::future::Future;
use std::sync::Arc;

/// The owner-boundary facts an assessment runs over: the pack's zone table
/// and wilderness views (both of the route's pack), the NPC-keyed risk
/// facts, and the selected combat tables.
#[derive(Clone, Copy)]
pub struct Estimate<'a> {
    pub zones: Option<ZoneTableView<'a>>,
    pub wilderness: WildernessView<'a>,
    /// Multi-combat map cells. [`MultiwayView::none`] keeps every attacker
    /// summed (an absent table never grants a single-way claim).
    pub multiway: MultiwayView<'a>,
    pub risks: &'a RiskTables,
    pub combat: &'a CombatTables,
    pub allow: WalkAllow,
    pub generation: u64,
    /// The walk carries danger permission (the global override or the
    /// script's request), so it may deliberately end inside a zone with no
    /// way out. The death bound still judges the route. There is no per-zone
    /// matching: a permitted walk is judged on its route, not on zone names.
    pub permitted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplayResult {
    pub passed: bool,
    pub hp_after: i32,
    pub failed_tick: Option<i32>,
    pub bites: u16,
}

/// Replays the shared picker against stack-only inventory/count overlays.
/// The hook exposes applied hits and bites to independent test simulations.
///
/// Test model only: no production path calls it. Production admission is
/// [`assess`] (the 1 % `timeline_bound` with the `guarded_bound` supply
/// planner), so this replay's failure rule (HP at or below the route floor
/// `estimated_floor`) is not a production gate.
pub fn replay(
    inputs: ReplayInputs<'_>,
    observe: impl FnMut(i32, u16, i32, i32, Option<i32>),
) -> Result<ReplayResult, UnknownWhy> {
    let mut checkpoint = || std::future::ready(());
    super::drive_synchronously(simulate::replay_cooperative(
        inputs,
        observe,
        &mut checkpoint,
    ))
}

/// Typed computation only. No routing retry, movement, guard, or slot ownership.
/// `route` and `context.zones` must be views of the same pack.
pub fn assess(
    route: RouteView<'_>,
    context: &Estimate<'_>,
    input: RiskInput,
) -> Arc<RouteAssessment> {
    let mut checkpoint = || std::future::ready(());
    super::drive_synchronously(assess_cooperative(route, context, input, &mut checkpoint))
}

/// Cooperative route-risk assessment over borrowed facade views. Each atomic
/// timeline/convolution pass has checkpoints immediately before its event
/// buffer borrow and after the synchronous pass releases it.
pub async fn assess_cooperative<F, U>(
    route: RouteView<'_>,
    context: &Estimate<'_>,
    input: RiskInput,
    checkpoint: &mut F,
) -> Arc<RouteAssessment>
where
    F: FnMut() -> U + Send,
    U: Future<Output = ()> + Send,
{
    let mut reason = assess::Reason::new();
    let result = assess::assess_inner(route, context, input, &mut reason, checkpoint).await;
    match result {
        Ok(value) => Arc::new(value),
        Err(why) => {
            let _ = write!(reason, "Route assessment unknown ({why:?}): {why}");
            Arc::new(RouteAssessment {
                verdict: Verdict::Unknown(why),
                plan: RoutePlan::default(),
                crossings: Box::new([]),
                more: 0,
                supplies: Box::new([]),
                hp_after: input.hp,
                volley: u8::MAX,
                bound: 1.0,
                poison: PoisonReceipt::default(),
                input,
                generation: context.generation,
                reason: reason.arc(),
            })
        }
    }
}
