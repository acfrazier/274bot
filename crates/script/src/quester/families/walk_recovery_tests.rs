//! The Quester's bounded walk recovery, driven through the real native ledger.
//!
//! Every owner of the shared walk step asks one `ApproachRecovery` episode for each request after
//! the first. The host's answers are scripted receipts, so each case names one way the policy can
//! fail: a request spent without being sent, a retry that runs on the tick of the failure it
//! answers, a failure that is lost or replaced, a terminal that is retried, an episode that
//! survives its step, a target that is chosen after a failure and never sent.

use super::tests::{local_player, post_walk_receipt_with, with_tick};
use super::*;
use crate::native::{
    ledger, HostEffect, NativeTick, WalkEnd, WalkRefusal, WalkRelocation, WalkRequest,
};
use api::prereq_knowledge::{CatalogRef, Fact, FactSource, RefusalObservation};
use api::prereq_steps::{ActionableGate, CrossingId, CrossingKind};
use api::selected::{InclusiveRange, QuestGate};
use api::snapshot::{GameSnapshot, LocLayer, LocView};

const START: WorldTile = WorldTile {
    x: 3000,
    z: 3200,
    level: 0,
};
const GOAL: WorldTile = WorldTile {
    x: 3030,
    z: 3200,
    level: 0,
};
const OTHER_GOAL: WorldTile = WorldTile {
    x: 3060,
    z: 3200,
    level: 0,
};
const MOVED: WorldTile = WorldTile {
    x: 3001,
    z: 3200,
    level: 0,
};

fn walk_plan(tile: WorldTile) -> WalkPlan {
    WalkPlan {
        tile,
        radius: 1,
        options: WalkOptions::default(),
        cross: Arc::from([]),
        protect: false,
        dialogue_prefer: None,
    }
}

fn talk_plan(tile: WorldTile) -> TalkPlan {
    TalkPlan {
        target: dialogue::DialogueTarget::Npc {
            id: 1,
            name: Arc::from("Guide"),
        },
        tile: Some(tile),
        leash: 3,
        options: dialogue::DialogueOptions::default(),
        expect_combat: None,
    }
}

struct Constant(Truth);

impl PredicatePlan for Constant {
    fn evaluate(&self, _: &PredicateContext<'_, '_>) -> Truth {
        self.0
    }
}

fn recipe_of(plans: [Arc<dyn StepPlan>; 2]) -> AcquirePlan {
    let steps = plans
        .into_iter()
        .enumerate()
        .map(|(index, plan)| CompiledAcquireStep {
            id: api::selected::FactKey::new(&format!("walk-{index}")),
            advances: false,
            skip_if: Arc::new(Constant(Truth::False)),
            skip_if_summary: Arc::from("never skipped"),
            settle: Arc::new(Constant(Truth::True)),
            plan,
            incoming: None,
        })
        .collect::<Vec<_>>();
    AcquirePlan {
        recipe: Arc::from("two-walks"),
        steps: Arc::from(steps),
        goal: None,
        max_restarts: 0,
    }
}

fn gate_refusal() -> Arc<RefusalObservation> {
    let quest = api::selected::FactKey::new("quest");
    let crossing = CrossingId {
        loc_id: 1,
        option: 1,
        at: START,
        takeoff: START,
        to: MOVED,
        kind: CrossingKind::Door,
    };
    let possible = InclusiveRange {
        min: Some(0),
        max: Some(0),
    };
    Arc::new(RefusalObservation {
        crossing,
        leg: 0,
        gates: Arc::from([ActionableGate {
            gate: QuestGate::Complete(quest.clone()),
            truth: Truth::False,
            leg: 0,
            crossing,
        }]),
        matched: CatalogRef { row: 0, entry: 0 },
        fact: Fact {
            quest,
            signal: api::selected::FactKey::new("stage"),
            possible,
            after: possible,
            refused: None,
            source: FactSource::Refusal { row: 0, entry: 0 },
            observed: api::quest_progress::EvidenceStamp {
                run: api::selected::RunKey {
                    slot: 1,
                    run: 1,
                    session: 1,
                },
                tick: 1,
                sequence: 1,
            },
        },
    })
}

pub(super) fn with_step<R>(
    tick: &mut NativeTick<'_>,
    f: impl FnOnce(&mut StepContext<'_, '_>) -> R,
) -> R {
    let quests = api::quest_facts::QuestCatalog::empty();
    let banks = Arc::new(api::named_banks::NamedBankFacts::empty());
    let choices = crate::quester::choices::QuestChoices::default();
    let required_after = tick.cx.evidence();
    f(&mut StepContext {
        tick,
        quests: &quests,
        progress: &[],
        required_after,
        banks: &banks,
        choices: &choices,
    })
}

/// One account driven tick by tick, as the Quester runner drives its step.
pub(super) struct Driver {
    pub(super) snapshot: GameSnapshot,
    ledger: Option<Box<ledger::Ledger>>,
    /// Every walk the step has sent, in order. The ledger forgets a request once its owner is
    /// revoked, so the outbox alone cannot count them.
    sent: Vec<WalkRequest>,
    last_id: u64,
}

pub(super) type StepPoll = Poll<Result<StepOutcome, ActionError>>;

impl Driver {
    pub(super) fn at(tile: WorldTile) -> Self {
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        snapshot.seed_local_player(local_player(tile));
        Self {
            snapshot,
            ledger: None,
            sent: Vec::new(),
            last_id: 0,
        }
    }

    pub(super) fn stand(&mut self, tile: WorldTile) {
        self.snapshot.seed_local_player(local_player(tile));
    }

    pub(super) fn begin(&mut self, plan: &dyn StepPlan, tick: u64) -> Box<dyn StepRun> {
        let run = with_tick(&self.snapshot, &mut self.ledger, tick, |native| {
            with_step(native, |cx| plan.begin(cx))
        })
        .unwrap_or_else(|error| panic!("the step begins: {error:?}"));
        self.record();
        run
    }

    pub(super) fn poll(&mut self, run: &mut dyn StepRun, tick: u64) -> StepPoll {
        self.poll_with(run, tick, |_| {})
    }

    pub(super) fn poll_with(
        &mut self,
        run: &mut dyn StepRun,
        tick: u64,
        setup: impl FnOnce(&mut NativeTick<'_>),
    ) -> StepPoll {
        let polled = with_tick(&self.snapshot, &mut self.ledger, tick, |native| {
            setup(native);
            with_step(native, |cx| run.poll(cx))
        });
        self.record();
        polled
    }

    /// Run `f` against the step context of `tick`, as a step's own begin or poll would see it.
    pub(super) fn with_cx<R>(
        &mut self,
        tick: u64,
        f: impl FnOnce(&mut StepContext<'_, '_>) -> R,
    ) -> R {
        let result = with_tick(&self.snapshot, &mut self.ledger, tick, |native| {
            with_step(native, f)
        });
        self.record();
        result
    }

    /// Poll on each tick in turn until the step ends; panics if it is still running after `last`.
    pub(super) fn run_to_end(
        &mut self,
        run: &mut dyn StepRun,
        first: u64,
        last: u64,
        label: &str,
    ) -> Result<StepOutcome, ActionError> {
        for tick in first..=last {
            if let Poll::Ready(result) = self.poll(run, tick) {
                return result;
            }
        }
        panic!("{label}: the step was still running at tick {last}");
    }

    fn record(&mut self) {
        let Some(ledger) = self.ledger.as_ref() else {
            return;
        };
        for action in &ledger.outbox {
            if let HostEffect::Walk(request) = &action.effect {
                if action.request_id.get() > self.last_id {
                    self.last_id = action.request_id.get();
                    self.sent.push(request.clone());
                }
            }
        }
    }

    /// The host answers the newest walk request.
    pub(super) fn answer(&mut self, tick: u64, end: WalkEnd, detail: Option<&str>) {
        post_walk_receipt_with(&mut self.ledger, tick, end, detail, None, None);
    }

    pub(super) fn refuse(&mut self, tick: u64, refusal: WalkRefusal, detail: Option<&str>) {
        post_walk_receipt_with(
            &mut self.ledger,
            tick,
            WalkEnd::Refused,
            detail,
            Some(refusal),
            None,
        );
    }

    pub(super) fn walks(&self) -> &[WalkRequest] {
        &self.sent
    }
}

pub(super) fn blocked(detail: &str) -> ActionError {
    ActionError::Blocked(Arc::from(detail))
}

/// Both a `walk` step and a `talk` step reach the shared episode: the first sends its walk when it
/// begins, the second when it is first polled.
fn owners() -> Vec<(&'static str, Arc<dyn StepPlan>)> {
    vec![
        ("walk", Arc::new(walk_plan(GOAL)) as Arc<dyn StepPlan>),
        ("talk", Arc::new(talk_plan(GOAL))),
    ]
}

#[test]
fn a_failed_approach_gets_one_fresh_plan_on_a_later_tick_then_ends_with_the_last_failure() {
    if !api::test_support::game_data_available() {
        return;
    }
    for (name, plan) in owners() {
        let mut driver = Driver::at(START);
        let mut run = driver.begin(plan.as_ref(), 1);
        assert!(driver.poll(run.as_mut(), 1).is_pending(), "{name}");
        assert_eq!(driver.walks().len(), 1, "{name}: the initial request");

        driver.answer(2, WalkEnd::Failed, Some("the first route failed"));
        assert!(driver.poll(run.as_mut(), 2).is_pending(), "{name}");
        assert!(driver.poll(run.as_mut(), 2).is_pending(), "{name}");
        assert_eq!(
            driver.walks().len(),
            1,
            "{name}: the tick of the failure sends nothing"
        );
        assert!(driver.poll(run.as_mut(), 3).is_pending(), "{name}");
        let walks = driver.walks();
        assert_eq!(walks.len(), 2, "{name}: one fresh plan on the next tick");
        assert_eq!(walks[1].target, walks[0].target, "{name}");
        assert_eq!(walks[1].required_after.tick, 3, "{name}");

        driver.answer(4, WalkEnd::Failed, Some("the fresh route failed"));
        let result = driver.run_to_end(run.as_mut(), 4, 8, name);
        assert_eq!(
            result.err(),
            Some(blocked("the fresh route failed")),
            "{name}: the last failure ends the step"
        );
        assert_eq!(driver.walks().len(), 2, "{name}: no third request");
    }
}

#[test]
fn the_fresh_plan_that_arrives_completes_the_step_and_spends_nothing_more() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut driver = Driver::at(START);
    let mut run = driver.begin(&walk_plan(GOAL), 1);
    driver.answer(2, WalkEnd::Blocked, Some("a closed gate"));
    assert!(driver.poll(run.as_mut(), 2).is_pending());
    assert!(driver.poll(run.as_mut(), 3).is_pending());
    assert_eq!(driver.walks().len(), 2);
    driver.stand(GOAL);
    driver.answer(4, WalkEnd::Arrived, None);
    assert!(matches!(driver.poll(run.as_mut(), 4), Poll::Ready(Ok(_))));
    assert_eq!(driver.walks().len(), 2);
}

#[test]
fn manual_input_death_and_gates_end_the_approach_without_a_retry() {
    if !api::test_support::game_data_available() {
        return;
    }
    let gates: Arc<[QuestGate]> = Arc::from([]);
    let steps: Arc<[ActionableGate]> = Arc::from([]);
    let refusal = gate_refusal();
    let prerequisite = Arc::new(crate::native::PrereqRefusal::NoRow {
        gate: QuestGate::Complete(api::selected::FactKey::new("quest")),
    });
    let relocation = Arc::new(WalkRelocation {
        from: START,
        at: MOVED,
    });
    type Case = (
        &'static str,
        WalkEnd,
        Option<WalkRefusal>,
        Option<&'static str>,
        ActionError,
    );
    let cases: Vec<Case> = vec![
        (
            "manual input",
            WalkEnd::UserInput,
            None,
            None,
            ActionError::UserInput,
        ),
        (
            "death",
            WalkEnd::Failed,
            None,
            Some("died at (3000, 3200, 0)"),
            blocked("died at (3000, 3200, 0)"),
        ),
        (
            "missing quest evidence",
            WalkEnd::NeedsEvidence(Arc::clone(&gates)),
            None,
            None,
            ActionError::NeedsEvidence(Arc::clone(&gates)),
        ),
        (
            "a navigation prerequisite nothing can satisfy",
            WalkEnd::NeedsStep(Arc::clone(&steps)),
            None,
            None,
            ActionError::NeedsEvidence(Arc::clone(&gates)),
        ),
        (
            "a refused crossing nothing can resolve",
            WalkEnd::GateRefused(Arc::clone(&refusal)),
            None,
            None,
            ActionError::NeedsEvidence(Arc::from([QuestGate::Complete(
                api::selected::FactKey::new("quest"),
            )])),
        ),
        (
            "a prerequisite refusal parks the step with its reason",
            WalkEnd::Refused,
            Some(WalkRefusal::Prerequisite(Arc::clone(&prerequisite))),
            None,
            blocked(&prerequisite.to_string()),
        ),
        (
            "a server relocation returns to the runner",
            WalkEnd::Relocated(Arc::clone(&relocation)),
            None,
            None,
            ActionError::Relocated(Arc::clone(&relocation)),
        ),
    ];
    for (name, end, refusal, detail, expected) in cases {
        for (owner, plan) in owners() {
            let mut driver = Driver::at(START);
            let mut run = driver.begin(plan.as_ref(), 1);
            assert!(driver.poll(run.as_mut(), 1).is_pending());
            post_walk_receipt_with(
                &mut driver.ledger,
                2,
                end.clone(),
                detail,
                refusal.clone(),
                None,
            );
            let result = driver.run_to_end(run.as_mut(), 2, 6, &format!("{owner}: {name}"));
            assert_eq!(result.err(), Some(expected.clone()), "{owner}: {name}");
            assert_eq!(driver.walks().len(), 1, "{owner}: {name} is never retried");
        }
    }
}

#[test]
fn a_typed_refusal_parks_with_its_reason_and_is_replanned_only_from_a_changed_position() {
    if !api::test_support::game_data_available() {
        return;
    }
    for (moved, expected_walks) in [(false, 1), (true, 2)] {
        let mut driver = Driver::at(START);
        let mut run = driver.begin(&walk_plan(GOAL), 1);
        driver.refuse(
            2,
            WalkRefusal::Unsurvivable,
            Some("the route is not survivable"),
        );
        assert!(driver.poll(run.as_mut(), 2).is_pending());
        if moved {
            driver.stand(MOVED);
        }
        let mut result = None;
        for tick in 3..=6 {
            if let Poll::Ready(ended) = driver.poll(run.as_mut(), tick) {
                result = Some(ended);
                break;
            }
        }
        assert_eq!(driver.walks().len(), expected_walks, "moved: {moved}");
        match (moved, result) {
            (false, Some(ended)) => assert_eq!(
                ended.err(),
                Some(blocked("the route is not survivable")),
                "an unchanged observation ends with the typed reason"
            ),
            (true, None) => {}
            (moved, _) => panic!("moved: {moved} ended or kept waiting unexpectedly"),
        }
    }
}

#[test]
fn a_hold_or_pause_waits_without_spending_the_fresh_plan() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut driver = Driver::at(START);
    let mut run = driver.begin(&walk_plan(GOAL), 1);
    driver.answer(
        2,
        WalkEnd::Stalled(Arc::new(crate::native::WalkStall {
            at: START,
            aiming: GOAL,
            why: crate::native::WalkStallReason::Dropped,
            tries: 1,
        })),
        None,
    );
    assert!(driver.poll(run.as_mut(), 2).is_pending());
    for tick in 3..=12 {
        let held = driver.poll_with(run.as_mut(), tick, |native| native.cx.eligible = false);
        assert!(held.is_pending(), "tick {tick}");
    }
    assert_eq!(driver.walks().len(), 1, "an ineligible slot sends nothing");

    assert!(driver.poll(run.as_mut(), 13).is_pending());
    assert_eq!(driver.walks().len(), 2, "the fresh plan is still available");
    driver.answer(14, WalkEnd::Failed, Some("the fresh route failed"));
    let result = driver.run_to_end(run.as_mut(), 14, 18, "after the hold");
    assert_eq!(result.err(), Some(blocked("the fresh route failed")));
    assert_eq!(driver.walks().len(), 2);
}

#[test]
fn an_event_spent_tick_defers_the_fresh_plan_without_spending_it() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut driver = Driver::at(START);
    let mut run = driver.begin(&walk_plan(GOAL), 1);
    driver.answer(2, WalkEnd::Failed, Some("the first route failed"));
    assert!(driver.poll(run.as_mut(), 2).is_pending());
    let deferred = driver.poll_with(run.as_mut(), 3, |native| {
        assert!(
            native.cx.budget.batch(),
            "the tick's event allowance is spent"
        );
    });
    assert!(deferred.is_pending());
    assert_eq!(
        driver.walks().len(),
        1,
        "the begin that found no event sent nothing"
    );
    assert!(driver.poll(run.as_mut(), 4).is_pending());
    assert_eq!(
        driver.walks().len(),
        2,
        "the deferred plan is sent once, next tick"
    );
    driver.answer(5, WalkEnd::Failed, Some("the fresh route failed"));
    let result = driver.run_to_end(run.as_mut(), 5, 9, "after the deferral");
    assert_eq!(result.err(), Some(blocked("the fresh route failed")));
    assert_eq!(
        driver.walks().len(),
        2,
        "a deferral did not cost the second request"
    );
}

#[test]
fn each_step_of_a_recipe_begins_with_a_clean_allowance() {
    if !api::test_support::game_data_available() {
        return;
    }
    let recipe = recipe_of([
        Arc::new(walk_plan(GOAL)) as Arc<dyn StepPlan>,
        Arc::new(walk_plan(OTHER_GOAL)),
    ]);
    let mut driver = Driver::at(START);
    let mut run = driver.begin(&recipe, 1);
    assert!(driver.poll(run.as_mut(), 1).is_pending());
    assert_eq!(driver.walks().len(), 1, "the first child's initial request");

    // The first child spends its fresh plan and then arrives.
    driver.answer(2, WalkEnd::Failed, Some("a failed first leg"));
    assert!(driver.poll(run.as_mut(), 2).is_pending());
    assert!(driver.poll(run.as_mut(), 3).is_pending());
    assert_eq!(driver.walks().len(), 2);
    assert_eq!(driver.walks()[1].target, GOAL);
    driver.stand(GOAL);
    driver.answer(4, WalkEnd::Arrived, None);
    assert!(driver.poll(run.as_mut(), 4).is_pending());
    let walks = driver.walks();
    assert_eq!(walks.len(), 3, "the second child begins in the same poll");
    assert_eq!(walks[2].target, OTHER_GOAL);

    // The second child has the whole allowance again, not what the first left over.
    driver.answer(5, WalkEnd::Failed, Some("a failed second leg"));
    assert!(driver.poll(run.as_mut(), 5).is_pending());
    assert!(driver.poll(run.as_mut(), 6).is_pending());
    assert_eq!(driver.walks().len(), 4, "the second child's own fresh plan");
    driver.answer(7, WalkEnd::Failed, Some("the last failed leg"));
    let result = driver.run_to_end(run.as_mut(), 7, 12, "second child");
    assert_eq!(result.err(), Some(blocked("the last failed leg")));
    assert_eq!(
        driver.walks().len(),
        4,
        "two requests for each child, none shared"
    );
}

#[test]
fn a_step_that_ended_in_failure_leaves_no_episode_for_the_next_one() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut driver = Driver::at(START);
    let mut first = driver.begin(&walk_plan(GOAL), 1);
    driver.answer(2, WalkEnd::Failed, Some("one"));
    assert!(driver.poll(first.as_mut(), 2).is_pending());
    assert!(driver.poll(first.as_mut(), 3).is_pending());
    driver.answer(4, WalkEnd::Failed, Some("two"));
    assert_eq!(
        driver.run_to_end(first.as_mut(), 4, 8, "first run").err(),
        Some(blocked("two"))
    );
    assert_eq!(driver.walks().len(), 2);

    // The runner retries the step: a new run owns a new episode with the full allowance.
    let mut again = driver.begin(&walk_plan(GOAL), 10);
    assert_eq!(driver.walks().len(), 3);
    driver.answer(11, WalkEnd::Failed, Some("three"));
    assert!(driver.poll(again.as_mut(), 11).is_pending());
    assert!(driver.poll(again.as_mut(), 12).is_pending());
    assert_eq!(
        driver.walks().len(),
        4,
        "the retried step has its own fresh plan"
    );
}

const DOOR: WorldTile = WorldTile {
    x: 3010,
    z: 3200,
    level: 0,
};

/// A closed door in a straight wall: its approach walks to the facing tile, and may probe the wall
/// tile itself when that finds no route.
fn wall_door() -> LocView {
    LocView {
        id: 1530,
        name: Some("Door".into()),
        actions: vec![Some("Open".into())],
        tile: DOOR,
        distance: 10,
        typecode: 0,
        info: 0,
        description: None,
        layer: LocLayer::Wall,
        shape: 0,
        angle: 0,
        width: 1,
        length: 1,
        footprint_width: 1,
        footprint_length: 1,
        block_walk: true,
        block_range: false,
        active: true,
        animation: -1,
        map_function: -1,
        map_scene: -1,
        force_approach: 0,
    }
}

fn open_the_door() -> InteractPlan {
    InteractPlan {
        kind: reach::ReachKind::Loc {
            id: Some(1530),
            name: None,
        },
        op: Arc::from("Open"),
        modal_root: None,
        tile: Some(DOOR),
        radius: 1,
        wait_if_missing: false,
        settle_ms: None,
        ambiguous: false,
        default_dialogue: false,
        dialogue_options: None,
        until: None,
        wait_until: None,
        target_tile: None,
        reachable_only: false,
        approach: reach::ApproachMode::Never,
    }
}

/// A driver whose account stands far from the door, and the run that has sent its approach.
fn door_approach() -> (Driver, Box<dyn StepRun>, WorldTile) {
    let mut driver = Driver::at(START);
    driver.snapshot.seed_locs(vec![wall_door()]);
    let mut run = driver.begin(&open_the_door(), 1);
    assert!(driver.poll(run.as_mut(), 2).is_pending());
    let walks = driver.walks();
    assert_eq!(walks.len(), 1, "the approach's initial request");
    assert_eq!(walks[0].radius, 0);
    let facing = walks[0].target;
    assert_ne!(
        facing, DOOR,
        "the approach goes to the tile that faces the wall"
    );
    (driver, run, facing)
}

#[test]
fn a_wall_approach_with_no_path_probes_from_the_wall_tile_before_any_fresh_plan() {
    if !api::test_support::game_data_available() {
        return;
    }
    let (mut driver, mut run, _) = door_approach();
    driver.answer(3, WalkEnd::NoPath, Some("no route to the facing tile"));
    assert!(driver.poll(run.as_mut(), 3).is_pending());
    assert_eq!(
        driver.walks().len(),
        1,
        "the tick of the failure sends nothing"
    );
    assert!(driver.poll(run.as_mut(), 4).is_pending());
    let walks = driver.walks();
    assert_eq!(walks.len(), 2, "the probe is the next request");
    assert_eq!(walks[1].target, DOOR, "from the wall's own tile");
    assert_eq!(walks[1].radius, 0);

    // The probe found no path from the same tile either: nowhere else to try.
    driver.answer(5, WalkEnd::NoPath, Some("no route to the wall tile"));
    let result = driver.run_to_end(run.as_mut(), 5, 9, "after the probe");
    assert_eq!(result.err(), Some(blocked("no route to the wall tile")));
    assert_eq!(driver.walks().len(), 2, "a wall's probe is made once");
}

#[test]
fn an_incomplete_search_is_a_route_failure_and_probes_the_wall_tile() {
    if !api::test_support::game_data_available() {
        return;
    }
    let (mut driver, mut run, _) = door_approach();
    driver.refuse(
        3,
        WalkRefusal::SearchIncomplete {
            nodes_settled: Some(1_000),
        },
        None,
    );
    assert!(driver.poll(run.as_mut(), 3).is_pending());
    assert!(driver.poll(run.as_mut(), 4).is_pending());
    let walks = driver.walks();
    assert_eq!(walks.len(), 2);
    assert_eq!(walks[1].target, DOOR);

    driver.answer(5, WalkEnd::NoPath, Some("no route to the wall tile"));
    let result = driver.run_to_end(run.as_mut(), 5, 9, "after the probe");
    assert_eq!(result.err(), Some(blocked("no route to the wall tile")));
    assert_eq!(driver.walks().len(), 2);
}

#[test]
fn a_no_path_that_names_blocked_zones_ends_the_approach_without_a_probe() {
    if !api::test_support::game_data_available() {
        return;
    }
    let (mut driver, mut run, _) = door_approach();
    let zones: Arc<[nav_planner::contract::ZoneKey]> =
        Arc::from([nav_planner::contract::ZoneKey::Zone(7)]);
    post_walk_receipt_with(
        &mut driver.ledger,
        3,
        WalkEnd::NoPath,
        Some("the route is blocked by a zone"),
        None,
        Some(zones),
    );
    let result = driver.run_to_end(run.as_mut(), 3, 7, "blocked zones");
    assert_eq!(
        result.err(),
        Some(blocked("the route is blocked by a zone"))
    );
    assert_eq!(
        driver.walks().len(),
        1,
        "blocked zones are no route to probe"
    );
}

#[test]
fn a_failure_that_is_not_a_route_failure_replans_the_approach_and_never_probes() {
    if !api::test_support::game_data_available() {
        return;
    }
    let (mut driver, mut run, facing) = door_approach();
    driver.answer(3, WalkEnd::Failed, Some("the first approach failed"));
    assert!(driver.poll(run.as_mut(), 3).is_pending());
    assert!(driver.poll(run.as_mut(), 4).is_pending());
    let walks = driver.walks();
    assert_eq!(walks.len(), 2);
    assert_eq!(
        walks[1].target, facing,
        "the fresh plan is the same approach"
    );

    driver.answer(5, WalkEnd::Failed, Some("the fresh approach failed"));
    let result = driver.run_to_end(run.as_mut(), 5, 9, "after the fresh plan");
    assert_eq!(result.err(), Some(blocked("the fresh approach failed")));
    assert_eq!(
        driver.walks().len(),
        2,
        "only a route failure sends the probe"
    );
}

/// The same closed door in the same straight wall, on another tile.
fn wall_door_at(tile: WorldTile) -> LocView {
    LocView {
        tile,
        ..wall_door()
    }
}

/// A driver whose account stands far from a door it cannot see yet, and the run that has sent its
/// approach to the door's anchor.
fn anchor_approach() -> (Driver, Box<dyn StepRun>) {
    let mut driver = Driver::at(START);
    let mut run = driver.begin(&open_the_door(), 1);
    assert!(driver.poll(run.as_mut(), 2).is_pending());
    let walks = driver.walks();
    assert_eq!(walks.len(), 1, "the anchor approach's initial request");
    assert_eq!(walks[0].target, DOOR, "the unseen door's anchor");
    assert_eq!(walks[0].radius, 1);
    (driver, run)
}

#[test]
fn a_wall_approach_that_follows_a_failed_anchor_approach_still_probes_the_wall_tile() {
    if !api::test_support::game_data_available() {
        return;
    }
    let (mut driver, mut run) = anchor_approach();
    driver.answer(3, WalkEnd::Failed, Some("the anchor approach failed"));
    assert!(driver.poll(run.as_mut(), 3).is_pending());
    assert_eq!(
        driver.walks().len(),
        1,
        "the tick of the failure sends nothing"
    );

    // The door comes into view while the anchor approach recovers: its approach is a new target
    // with the wall tile's probe of its own, not the anchor's replan.
    driver.snapshot.seed_locs(vec![wall_door()]);
    assert!(driver.poll(run.as_mut(), 4).is_pending());
    let walks = driver.walks();
    assert_eq!(walks.len(), 2, "the door's approach is the next request");
    assert_ne!(walks[1].target, DOOR, "the tile that faces the wall");
    assert_eq!(walks[1].radius, 0);

    driver.answer(5, WalkEnd::NoPath, Some("no route to the facing tile"));
    assert!(driver.poll(run.as_mut(), 5).is_pending());
    assert!(driver.poll(run.as_mut(), 6).is_pending());
    let walks = driver.walks();
    assert_eq!(walks.len(), 3, "the wall approach is entitled to its probe");
    assert_eq!(walks[2].target, DOOR, "from the wall's own tile");
    assert_eq!(walks[2].radius, 0);

    driver.answer(7, WalkEnd::NoPath, Some("no route to the wall tile"));
    let result = driver.run_to_end(run.as_mut(), 7, 11, "after the probe");
    assert_eq!(result.err(), Some(blocked("no route to the wall tile")));
    assert_eq!(driver.walks().len(), 3, "a wall's probe is made once");
}

#[test]
fn a_new_approach_target_is_not_withheld_by_the_old_targets_no_path() {
    if !api::test_support::game_data_available() {
        return;
    }
    let (mut driver, mut run) = anchor_approach();
    driver.answer(3, WalkEnd::NoPath, Some("no route to the anchor"));
    assert!(driver.poll(run.as_mut(), 3).is_pending());

    // The player has not moved, so the anchor approach has nothing to replan from. The door that
    // comes into view is another target, and its first request is sent.
    driver.snapshot.seed_locs(vec![wall_door()]);
    assert!(
        driver.poll(run.as_mut(), 4).is_pending(),
        "the door's approach is in flight"
    );
    let walks = driver.walks();
    assert_eq!(walks.len(), 2, "the door's approach is the next request");
    let facing = walks[1].target;
    assert_ne!(facing, DOOR, "the tile that faces the wall");
    assert_eq!(walks[1].radius, 0);

    // The new target has the whole allowance of its own, and ends with its own last failure.
    driver.answer(5, WalkEnd::Failed, Some("the door approach failed"));
    assert!(driver.poll(run.as_mut(), 5).is_pending());
    assert!(driver.poll(run.as_mut(), 6).is_pending());
    let walks = driver.walks();
    assert_eq!(walks.len(), 3, "the door's fresh plan");
    assert_eq!(walks[2].target, facing);

    driver.answer(7, WalkEnd::Failed, Some("the fresh door approach failed"));
    let result = driver.run_to_end(run.as_mut(), 7, 11, "after the fresh plan");
    assert_eq!(
        result.err(),
        Some(blocked("the fresh door approach failed"))
    );
    assert_eq!(driver.walks().len(), 3);
}

#[test]
fn a_step_that_keeps_choosing_new_approach_targets_ends_once_its_restarts_are_spent() {
    if !api::test_support::game_data_available() {
        return;
    }
    // Each round the newest approach finds no route and the step then sees the door on another
    // tile of the anchor's area: always a target it has not tried.
    let doors = [
        DOOR,
        WorldTile {
            z: DOOR.z + 1,
            ..DOOR
        },
        WorldTile {
            z: DOOR.z - 1,
            ..DOOR
        },
        WorldTile {
            x: DOOR.x + 1,
            ..DOOR
        },
        WorldTile {
            x: DOOR.x - 1,
            ..DOOR
        },
    ];
    let (mut driver, mut run) = anchor_approach();
    let mut ended = None;
    for (round, door) in doors.into_iter().enumerate() {
        let failed_at = 3 + 2 * round as u64;
        driver.answer(failed_at, WalkEnd::NoPath, Some("no route"));
        assert!(driver.poll(run.as_mut(), failed_at).is_pending());
        driver.snapshot.seed_locs(vec![wall_door_at(door)]);
        if let Poll::Ready(result) = driver.poll(run.as_mut(), failed_at + 1) {
            ended = Some(result);
            break;
        }
    }
    let result = ended.expect("the step went on choosing new targets for ever");
    assert_eq!(result.err(), Some(blocked("no route")));
    // The anchor, its restarts, and the last episode's own allowance: never one request per target.
    assert!(
        driver.walks().len() <= 1 + usize::from(APPROACH_RETARGETS) + 1,
        "{} requests",
        driver.walks().len()
    );
}
