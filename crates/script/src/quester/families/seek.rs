//! Direction seeking composes the existing held Reach and multi-goal walk.
//! The selected content owns the messages, vectors, reveal range and bounds.
use super::super::compile::{
    CompileContext, CompileError, StepContext, StepOutcome, StepPlan, StepRun,
};
use super::reach::{self, Reach, ReachArgs, ReachKind};
use crate::native::{
    ActionContext, ActionError, ActionHandle, NativeActions, WalkEnd, WalkGoals, WalkReceipt,
    WalkRecovery, WalkRecoveryFailure, WalkRecoveryFrame, WalkRetryState,
};
use crate::quester::prereq::walk::PrereqWalk;
use api::game_data::DirectionSeekFacts;
use api::WorldTile;
use serde::Deserialize;
use std::sync::Arc;
use std::task::Poll;

#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct Args {
    /// Held tracking item. Its selected content supplies the operation and signals.
    held: String,
}

pub(super) fn compile(
    args: Args,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn StepPlan>, CompileError> {
    let facts = cx.selected.direction_seek(&args.held).ok_or_else(|| {
        CompileError::code("seek-content-unavailable").with_detail(args.held.as_str())
    })?;
    if !(2..=32).contains(&facts.reveal_distance)
        || facts.placement_radius == 0
        || facts.spawn_centres.is_empty()
        || facts.directions.len() != 8
        || facts.lifetime_ticks == 0
        || facts.directions.iter().any(|direction| {
            !(-1..=1).contains(&direction.dx)
                || !(-1..=1).contains(&direction.dz)
                || (direction.dx == 0 && direction.dz == 0)
        })
    {
        return Err(CompileError::code("invalid-seek-content"));
    }
    let item = cx
        .selected
        .item_by_alias(&args.held)
        .ok_or_else(|| CompileError::code("unresolved-obj").with_detail(args.held.as_str()))?;
    let npc_type = cx
        .selected
        .npc_by_config(&facts.npc)
        .ok_or_else(|| CompileError::code("unresolved-npc").with_detail(facts.npc.as_str()))?
        .id as usize;
    Ok(Arc::new(Plan {
        facts: Arc::new(facts.clone()),
        npc_type,
        held: ReachKind::Held {
            id: item.id,
            obj: Arc::from(item.name.as_deref().unwrap_or(&args.held)),
        },
    }))
}

struct Plan {
    facts: Arc<DirectionSeekFacts>,
    npc_type: usize,
    held: ReachKind,
}

/// A two-way allowance across the expanded placement envelope. This also
/// bounds repeated guidance if the content moves the hidden target.
/// `viking_sigil.rs2:241-249` places it within the extracted radius and lifetime.
#[derive(Clone, Copy, Debug)]
struct Bound {
    legs: u64,
    ticks: u64,
}
impl Bound {
    fn new(facts: &DirectionSeekFacts, here: WorldTile) -> Option<Self> {
        let distance = facts
            .spawn_centres
            .iter()
            .try_fold(0u64, |distance, centre| {
                if centre[2] != here.level {
                    return None;
                }
                Some(distance.max(
                    u64::from(here.x.abs_diff(centre[0]).max(here.z.abs_diff(centre[1])))
                        + u64::from(facts.placement_radius),
                ))
            })?;
        let legs = 2 * distance.max(u64::from(facts.placement_radius));
        let ticks = (legs * (u64::from(facts.reveal_distance - 1) + 2))
            .min(u64::from(facts.lifetime_ticks));
        Some(Self { legs, ticks })
    }
    fn expired(self, elapsed: u64, legs: u64) -> bool {
        elapsed >= self.ticks || legs >= self.legs
    }
}

impl StepPlan for Plan {
    fn begin(&self, cx: &mut StepContext<'_, '_>) -> Result<Box<dyn StepRun>, ActionError> {
        let here = cx
            .tick
            .cx
            .snapshot()
            .here()
            .ok_or(ActionError::Stale)?
            .value;
        let bound = Bound::new(&self.facts, here).ok_or_else(|| {
            ActionError::Unavailable(Arc::from("seek placement is on another level"))
        })?;
        Ok(Box::new(Run {
            facts: Arc::clone(&self.facts),
            npc_type: self.npc_type,
            held: self.held.clone(),
            bound,
            started: cx.tick.cx.evidence().tick,
            legs: 0,
            reach: None,
            response_since: None,
            direction: None,
            walk: None,
            recovery: WalkRecovery::default(),
            last_failure: None,
        }))
    }
}

struct Run {
    facts: Arc<DirectionSeekFacts>,
    npc_type: usize,
    held: ReachKind,
    bound: Bound,
    started: u64,
    legs: u64,
    reach: Option<ActionHandle<Reach>>,
    response_since: Option<(i32, u64)>,
    direction: Option<(i32, i32)>,
    walk: Option<PrereqWalk>,
    recovery: WalkRecovery,
    last_failure: Option<Arc<str>>,
}

/// Only messages emitted after this held operation's dispatch belong to it.
fn signal<'a>(
    facts: &DirectionSeekFacts,
    lines: impl IntoIterator<Item = &'a api::snapshot::ChatLineView>,
    since: i32,
) -> Option<Option<(i32, i32)>> {
    lines
        .into_iter()
        .filter(|line| line.sequence > since && line.type_ == 0 && line.username.is_none())
        .filter_map(|line| {
            if line.text.eq_ignore_ascii_case(&facts.found_message) {
                Some((line.sequence, None))
            } else {
                facts
                    .directions
                    .iter()
                    .find(|direction| line.text.eq_ignore_ascii_case(&direction.message))
                    .map(|direction| (line.sequence, Some((direction.dx, direction.dz))))
            }
        })
        .max_by_key(|(sequence, _)| *sequence)
        .map(|(_, value)| value)
}

/// `viking_sigil.rs2:221-236` defines strict quadrants and cardinal axes.
/// The normal planner filters standability and proves a route to an exact goal.
/// A retry extends the sector to the content's placement radius (:248), while
/// keeping the near edge preferred. The route may leave the sector to detour.
fn goals(
    here: WorldTile,
    vector: (i32, i32),
    near_span: u16,
    span: u16,
) -> Result<WalkGoals, ActionError> {
    let span = i32::from(span);
    let (x_min, x_max) = if vector.0 == 0 { (0, 0) } else { (1, span) };
    let (z_min, z_max) = if vector.1 == 0 { (0, 0) } else { (1, span) };
    let count = ((x_max - x_min + 1) as usize) * ((z_max - z_min + 1) as usize);
    if count > WalkGoals::MAX {
        return Err(ActionError::WalkGoals(
            crate::native::WalkGoalsError::TooMany {
                count,
                limit: WalkGoals::MAX,
            },
        ));
    }
    let mut all = Vec::with_capacity(count);
    let mut preferred = [here; 64];
    let mut count = 0;
    for x in x_min..=x_max {
        for z in z_min..=z_max {
            let tile = WorldTile {
                x: here.x + vector.0 * x,
                z: here.z + vector.1 * z,
                level: here.level,
            };
            all.push(tile);
            if x.max(z) == i32::from(near_span) {
                preferred[count] = tile;
                count += 1;
            }
        }
    }
    WalkGoals::with_preferred(all, &preferred[..count]).map_err(ActionError::WalkGoals)
}

impl Run {
    fn begin_walk(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<(), ActionError>> {
        let here = cx
            .tick
            .cx
            .snapshot()
            .here()
            .ok_or(ActionError::Stale)?
            .value;
        let near_span = self.facts.reveal_distance - 1;
        let span = if self.recovery.recovering() {
            near_span.max(self.facts.placement_radius)
        } else {
            near_span
        };
        let goals = goals(
            here,
            self.direction.ok_or(ActionError::Stale)?,
            near_span,
            span,
        )?;
        let mut request = reach::walk_request(goals.as_slice()[0], 0, None, cx.required_after);
        request.arrival = nav_planner::contract::ArrivalKind::Area;
        request.candidate_goals = Some(goals);
        // The goals follow the player, so a fresh plan from a new tile is the same approach, not a
        // new one: the leg is one episode.
        let attempt = std::task::ready!(super::walk_attempt(&mut self.recovery, &cx.tick.cx))?;
        let walk = std::task::ready!(crate::native::defer_budget(PrereqWalk::begin(
            request,
            cx.tick.actions,
            &mut cx.tick.cx,
        )))?;
        self.recovery
            .submitted(attempt, WalkRecoveryFrame::new(&cx.tick.cx, None), None);
        self.walk = Some(walk);
        Poll::Ready(Ok(()))
    }

    /// Judge a leg's terminal receipt: `true` when the leg is over, `false` while its episode
    /// recovers. A leg that found no route within its allowance only costs the leg: the search
    /// goes on until its bound, which reports the last failure. Every other end is the step's.
    fn settle_leg(
        &mut self,
        receipt: WalkReceipt,
        cx: &ActionContext<'_>,
    ) -> Result<bool, ActionError> {
        // The goals belonged to the old position (`super::settle_walk`).
        if matches!(receipt.end, WalkEnd::Relocated(_)) {
            self.recovery.reset();
            return receipt.into_arrival().map(|_| true);
        }
        match self
            .recovery
            .observe(receipt, WalkRecoveryFrame::new(cx, None), false)
        {
            None => {
                if let Some(failed) = self.recovery.last_receipt() {
                    self.last_failure = Some(failed.failure_detail_or_fallback());
                }
                Ok(false)
            }
            Some(Ok(_)) => Ok(true),
            Some(Err(WalkRecoveryFailure::Receipt(failed)))
                if WalkRetryState::retryable_receipt(&failed) =>
            {
                self.last_failure = Some(failed.failure_detail_or_fallback());
                Ok(true)
            }
            Some(Err(failure)) => Err(super::walk_failure(failure)),
        }
    }
}

impl StepRun for Run {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        let tick = cx.tick.cx.evidence().tick;
        if cx.tick.cx.snapshot().npcs().is_some_and(|npcs| {
            npcs.value
                .iter()
                .any(|npc| npc.r#type == Some(self.npc_type))
        }) {
            api::host_log!(
                api::hostlog::Category::ScriptLifecycle,
                api::hostlog::Level::Info,
                "seek target {} is in view at tick={tick}; normal combat owns the fight",
                self.facts.npc
            );
            self.cancel(cx.tick.actions);
            return Poll::Ready(Ok(StepOutcome {
                progress: None,
                evidence: cx.tick.cx.evidence(),
                receipt: None,
            }));
        }
        if self
            .bound
            .expired(tick.saturating_sub(self.started), self.legs)
        {
            self.cancel(cx.tick.actions);
            let detail = match &self.last_failure {
                Some(last) => Arc::from(format!(
                    "seek exceeded its content-derived leg or game-tick bound; last failed leg: {last}"
                )),
                None => Arc::from("seek exceeded its content-derived leg or game-tick bound"),
            };
            return Poll::Ready(Err(ActionError::Blocked(detail)));
        }
        if self.direction.is_some() {
            if self.walk.is_none() {
                std::task::ready!(self.begin_walk(cx))?;
            }
            let receipt = std::task::ready!(self.walk.as_mut().ok_or(ActionError::Stale)?.poll(
                cx.tick.actions,
                &mut cx.tick.cx,
                cx.tick.state
            ))?;
            self.walk = None;
            if !self.settle_leg(receipt, &cx.tick.cx)? {
                return Poll::Pending;
            }
            self.legs += 1;
            self.direction = None;
            self.recovery.reset();
            return Poll::Pending;
        }
        if self.response_since.is_none() {
            if self.reach.is_none() {
                self.reach = Some(std::task::ready!(crate::native::defer_budget(
                    cx.tick.actions.begin::<Reach>(
                        ReachArgs {
                            kind: self.held.clone(),
                            op: Arc::from(self.facts.op.as_str()),
                            anchor: None,
                            radius: 1,
                            wait_if_missing: false,
                            target_tile: None,
                            reachable_only: false,
                            approach: Default::default(),
                        },
                        &mut cx.tick.cx
                    )
                ))?);
            }
            let handle = self.reach.as_ref().ok_or(ActionError::Stale)?;
            let receipt = handle
                .inspect_in(&mut cx.tick.cx, |reach, cx| {
                    cx.interaction_receipt(reach.request_id())
                        .map(|receipt| (receipt.accepted, receipt.chat_since))
                })
                .flatten();
            if let Some((accepted, chat_since)) = receipt {
                if !accepted {
                    return Poll::Ready(Err(ActionError::Failed(Arc::from(
                        "seek held operation was rejected",
                    ))));
                }
                self.response_since = Some((chat_since, tick));
            } else {
                match cx.tick.actions.poll(handle, &mut cx.tick.cx) {
                    Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
                    Poll::Ready(Ok(false)) => {
                        return Poll::Ready(Err(ActionError::Failed(Arc::from(
                            "seek held item is missing",
                        ))))
                    }
                    _ => return Poll::Pending,
                }
            }
        }
        let Some((since, observed)) = self.response_since else {
            return Poll::Pending;
        };
        let Some(lines) = cx.tick.cx.snapshot().chat_lines(since) else {
            return Poll::Pending;
        };
        match signal(&self.facts, lines.value.iter(), since) {
            Some(None) => {
                api::host_log!(
                    api::hostlog::Category::ScriptLifecycle,
                    api::hostlog::Level::Info,
                    "seek appearance signal for {} at tick={tick}; normal combat owns the fight",
                    self.facts.npc
                );
                self.reach = None;
                Poll::Ready(Ok(StepOutcome {
                    progress: None,
                    evidence: cx.tick.cx.evidence(),
                    receipt: None,
                }))
            }
            Some(Some(vector)) => {
                self.reach = None;
                self.response_since = None;
                self.direction = Some(vector);
                Poll::Pending
            }
            None if tick > observed => {
                // `draugen_locate` computes its deltas before NPC_HUNTALL
                // changes the active NPC. With zero deltas and the last
                // hunted NPC outside the reveal range, it emits no message
                // (`viking_sigil.rs2:196-236`; NpcOps.ts NPC_FINDNEXT).
                api::host_log!(
                    api::hostlog::Category::ScriptLifecycle,
                    api::hostlog::Level::Info,
                    "seek silent response for {} at tick={tick}, here={:?}; the target may be under the player or the active NPC changed; re-Locate within the same seek bound",
                    self.facts.npc,
                    cx.tick.cx.snapshot().here().map(|here| here.value)
                );
                self.reach = None;
                self.response_since = None;
                self.legs += 1;
                Poll::Pending
            }
            None => Poll::Pending,
        }
    }
    fn cancel(&mut self, _: &mut NativeActions) {
        self.reach = None;
        if let Some(walk) = self.walk.as_mut() {
            walk.cancel();
        }
        self.walk = None;
    }
}

#[cfg(test)]
mod recovery_tests {
    //! One leg of a direction seek is one walk recovery episode, driven through the real native
    //! ledger: a leg that finds no route costs only the leg, every other end is the step's.

    use super::*;
    use crate::native::WalkRefusal;
    use crate::quester::families::walk_recovery_tests::{blocked, Driver};

    const HERE: WorldTile = WorldTile {
        x: 3000,
        z: 3200,
        level: 0,
    };

    fn facts() -> DirectionSeekFacts {
        DirectionSeekFacts {
            held: "toy_sigil".into(),
            op: "Locate".into(),
            npc: "toy_wraith".into(),
            directions: Vec::new(),
            found_message: "It is close.".into(),
            spawn_centres: vec![[HERE.x, HERE.z, HERE.level]],
            placement_radius: 8,
            reveal_distance: 6,
            lifetime_ticks: 600,
        }
    }

    /// A seek that has just been told to go east, with no leg walked yet.
    fn heading_east(started: u64) -> Run {
        let facts = facts();
        Run {
            bound: Bound::new(&facts, HERE).expect("the centre is on the player's level"),
            facts: Arc::new(facts),
            npc_type: usize::MAX,
            held: ReachKind::Held {
                id: 1,
                obj: Arc::from("Sigil"),
            },
            started,
            legs: 0,
            reach: None,
            response_since: None,
            direction: Some((1, 0)),
            walk: None,
            recovery: WalkRecovery::default(),
            last_failure: None,
        }
    }

    #[test]
    fn a_leg_that_finds_no_route_costs_the_leg_and_keeps_the_last_failure_for_the_bound() {
        if !api::test_support::game_data_available() {
            return;
        }
        let mut driver = Driver::at(HERE);
        let mut run = heading_east(1);
        assert!(driver.poll(&mut run, 2).is_pending());
        assert_eq!(driver.walks().len(), 1, "the leg's first request");
        let near = driver.walks()[0]
            .candidate_goals
            .as_ref()
            .map(|goals| goals.as_slice().len());

        driver.answer(3, WalkEnd::Failed, Some("the first leg failed"));
        assert!(driver.poll(&mut run, 3).is_pending());
        assert_eq!(
            driver.walks().len(),
            1,
            "the tick of the failure sends nothing"
        );
        assert!(run.direction.is_some(), "the leg is still being recovered");
        assert!(driver.poll(&mut run, 4).is_pending());
        assert_eq!(
            driver.walks().len(),
            2,
            "one fresh plan on a later observed tick"
        );
        let wide = driver.walks()[1]
            .candidate_goals
            .as_ref()
            .map(|goals| goals.as_slice().len());
        assert!(
            wide > near,
            "the retry widens the sector: {near:?} then {wide:?}"
        );

        driver.answer(5, WalkEnd::Failed, Some("the fresh leg failed"));
        assert!(driver.poll(&mut run, 5).is_pending());
        assert_eq!(driver.walks().len(), 2, "the allowance is spent");
        assert_eq!(run.legs, 1, "the failed leg is counted against the bound");
        assert!(run.direction.is_none(), "the seek asks for a new direction");
        assert_eq!(run.last_failure.as_deref(), Some("the fresh leg failed"));
    }

    #[test]
    fn manual_input_and_typed_refusals_end_the_step_not_just_the_leg() {
        if !api::test_support::game_data_available() {
            return;
        }
        let mut driver = Driver::at(HERE);
        let mut run = heading_east(1);
        assert!(driver.poll(&mut run, 2).is_pending());
        driver.answer(3, WalkEnd::UserInput, None);
        assert!(matches!(
            driver.poll(&mut run, 3),
            Poll::Ready(Err(ActionError::UserInput))
        ));

        let mut driver = Driver::at(HERE);
        let mut run = heading_east(1);
        assert!(driver.poll(&mut run, 2).is_pending());
        driver.refuse(
            3,
            WalkRefusal::Unsurvivable,
            Some("the leg is not survivable"),
        );
        assert!(driver.poll(&mut run, 3).is_pending());
        let mut ended = None;
        for tick in 4..=8 {
            if let Poll::Ready(result) = driver.poll(&mut run, tick) {
                ended = Some(result);
                break;
            }
        }
        assert_eq!(
            ended.and_then(Result::err),
            Some(blocked("the leg is not survivable")),
            "a refusal is the step's, with its reason"
        );
        assert_eq!(run.legs, 0, "the leg was not merely lost");
    }
}
