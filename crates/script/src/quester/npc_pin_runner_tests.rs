//! The Quester's NPC pin through the runner's tick. The pin follows its NPC
//! while the scope stays, and is cleared when the NPC is gone or replaced.
//! Every scope change (a settle or a progress read that moves to another
//! sequence, a prelude step selected or left, a relog, a queued Path start)
//! clears it inside the tick, before a step of the new scope begins.
use super::tests::status_fixture;
use super::*;
use crate::quester::compile::{PredicateContext, PredicatePlan, StepContext, StepPlan};
use crate::quester::families::tests::{local_player, with_tick_output};
use crate::quester::npc_pin::tests::{at, npc};
use crate::quester::npc_pin::{NpcPin, NpcScope, NpcSighting};
use api::snapshot::GameSnapshot;
use std::sync::Mutex;

struct Sink;

impl NativeOutput for Sink {
    fn status(&mut self, _: ScriptStatus) {}
    fn paint(&mut self, _: Arc<crate::paint::ScriptPaint>) {}
    fn log(&mut self, _: api::hostlog::Level, _: &str) {}
    fn settings_applied(&mut self, _: u64) {}
}

/// The Quester of Cook's Assistant, and a snapshot with the player standing
/// at (2600, 3390) and one sheep, index 7 of type 100, standing beside them.
fn fixture() -> (Quester, GameSnapshot) {
    let (script, mut snapshot) = status_fixture(crate::quester::compile::decode_cook().unwrap());
    snapshot.seed_local_player(local_player(at(2600, 3391)));
    snapshot.seed_npcs(vec![npc(7, 100, at(2600, 3390))]);
    (script, snapshot)
}

/// One Quester tick over `snapshot`. The slot's retained cell is new for
/// every test tick, so the pin is carried in and out.
fn tick(script: &mut Quester, snapshot: &GameSnapshot, tick: u64, pin: &mut NpcPin) {
    let mut ledger = None;
    with_tick_output(snapshot, &mut ledger, tick, &mut Sink, |native| {
        native.cx.retained().quester().npc_pin = *pin;
        script.tick(native).unwrap();
        *pin = native.cx.retained().quester().npc_pin;
    });
}

/// The pinned index that the Quester's current scope admits.
fn pinned_index(script: &Quester, pin: &NpcPin) -> Option<usize> {
    pin.sighting(script.npc_scope)
        .map(|sighting| sighting.index())
}

/// A click pins `sheep` in the Quester's current scope, as `Reach::act` does.
fn click(script: &Quester, pin: &mut NpcPin, sheep: &api::snapshot::NpcView) {
    pin.set(script.npc_scope, NpcSighting::of(sheep));
}

fn sheep() -> api::snapshot::NpcView {
    npc(7, 100, at(2600, 3390))
}

/// A predicate with a fixed answer.
struct Fixed(Truth);

impl PredicatePlan for Fixed {
    fn evaluate(&self, _: &PredicateContext<'_, '_>) -> Truth {
        self.0
    }
}

fn fixed(truth: Truth) -> Arc<dyn PredicatePlan> {
    Arc::new(Fixed(truth))
}

/// What a step saw of the NPC pin at `begin`: the index the frame admitted,
/// and the slot's retained pin itself.
type Seen = Arc<Mutex<Vec<(Option<usize>, NpcPin)>>>;

/// A step plan that records what its `begin` saw of the pin, then fails.
struct Probe(Seen);

impl StepPlan for Probe {
    fn begin(&self, cx: &mut StepContext<'_, '_>) -> Result<Box<dyn StepRun>, ActionError> {
        let admitted = cx
            .tick
            .cx
            .quester_npc_pin()
            .map(|sighting| sighting.index());
        let held = cx.tick.cx.retained().quester().npc_pin;
        self.0.lock().unwrap().push((admitted, held));
        Err(ActionError::Failed(Arc::from(
            "probe step recorded the pin",
        )))
    }
}

fn probe_step(seen: &Seen, skip_if: Truth) -> CompiledStep {
    CompiledStep {
        id: FactKey::new("pin-probe"),
        kind: Arc::from("probe"),
        comment: None,
        loadout: None,
        tactic: None,
        advances: false,
        attempt_budget: None,
        failure_signal: None,
        incoming: None,
        skip_if: fixed(skip_if),
        skip_if_summary: Arc::from("fixed"),
        settle: fixed(Truth::Unknown),
        plan: Arc::new(Probe(Arc::clone(seen))),
        hazard: None,
        hazard_source: None,
    }
}

fn path_mut(script: &mut Quester) -> &mut CompiledPath {
    Arc::get_mut(&mut script.path).expect("unshared test path")
}

/// The one `begin` the tick ran saw no pin: the frame admitted none, and the
/// slot's cell was already cleared (not only filtered by its scope).
fn assert_begin_saw_no_pin(seen: &Seen, why: &str) {
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "{why}: one step began in the tick");
    assert_eq!(
        seen[0].0, None,
        "{why}: the new scope's step was offered the old pin"
    );
    assert_eq!(
        seen[0].1,
        NpcPin::default(),
        "{why}: the old pin was not cleared"
    );
}

#[test]
fn the_pin_follows_its_npc_across_ticks_of_one_scope() {
    if !api::test_support::game_data_available() {
        return;
    }
    let (mut script, mut snapshot) = fixture();
    let mut pin = NpcPin::default();
    tick(&mut script, &snapshot, 1, &mut pin);
    click(&script, &mut pin, &sheep());
    // The sheep walks two tiles a tick for twelve ticks, 24 tiles in all:
    // far past the follow radius, but never past it between two ticks.
    for step in 1..=12 {
        snapshot.seed_npcs(vec![npc(7, 100, at(2600 + 2 * step, 3390))]);
        tick(&mut script, &snapshot, 1 + step as u64, &mut pin);
        assert_eq!(pinned_index(&script, &pin), Some(7), "step {step}");
    }
}

#[test]
fn the_pin_is_cleared_when_its_npc_is_gone_or_its_index_was_reused() {
    if !api::test_support::game_data_available() {
        return;
    }
    for (why, after) in [
        ("gone", vec![]),
        (
            "another type at the index",
            vec![npc(7, 101, at(2600, 3390))],
        ),
        ("a new sheep far away", vec![npc(7, 100, at(2640, 3390))]),
    ] {
        let (mut script, mut snapshot) = fixture();
        let mut pin = NpcPin::default();
        tick(&mut script, &snapshot, 1, &mut pin);
        click(&script, &mut pin, &sheep());
        snapshot.seed_npcs(after);
        tick(&mut script, &snapshot, 2, &mut pin);
        assert_eq!(pinned_index(&script, &pin), None, "{why}");
    }
}

/// `retarget_after_settle`: a settle whose stage names another sequence
/// moves the Quester there and begins its first step in the same tick. That
/// step must not see the pin of the sequence that settled (review A round 2,
/// R2-H1: the scope was checked only at the start of the tick).
#[test]
fn a_settle_into_another_sequence_clears_the_pin_before_its_first_step_begins() {
    if !api::test_support::game_data_available() {
        return;
    }
    let (mut script, mut snapshot) = fixture();
    let mut pin = NpcPin::default();
    tick(&mut script, &snapshot, 1, &mut pin);
    click(&script, &mut pin, &sheep());
    let previous = script.seq_index;
    let next = (previous + 1) % script.path.sequences.len();
    assert_ne!(previous, next, "Cook has several sequences");
    let next_stage = script.path.sequences[next].stage.clone();
    let seen = Seen::default();
    {
        let path = path_mut(&mut script);
        path.sequences[previous].steps[0].settle = fixed(Truth::True);
        let steps = &mut path.sequences[next].steps;
        steps.clear();
        steps.push(probe_step(&seen, Truth::False));
    }
    script.step = None;
    script.step_index = 0;
    script.settling = true;
    script.advances = false;
    script.needs_read = false;
    script.stage = Some(next_stage);
    snapshot.seed_quest_statuses(
        vec![api::snapshot::QuestStatusView {
            name: "Cook's Assistant".into(),
            component_id: 42,
            colour: 0xf8f800,
        }],
        true,
    );
    tick(&mut script, &snapshot, 2, &mut pin);
    assert_eq!(
        script.seq_index, next,
        "the settle selected the next sequence"
    );
    assert_begin_saw_no_pin(&seen, "settle into another sequence");
}

/// The counterpart: a settle that stays in its sequence keeps the scope, so
/// the next step of the loop still prefers the NPC the loop clicked.
#[test]
fn a_settle_in_the_same_sequence_keeps_the_pin_for_the_next_step() {
    if !api::test_support::game_data_available() {
        return;
    }
    let (mut script, snapshot) = fixture();
    let mut pin = NpcPin::default();
    tick(&mut script, &snapshot, 1, &mut pin);
    click(&script, &mut pin, &sheep());
    let current = script.seq_index;
    let seen = Seen::default();
    {
        let steps = &mut path_mut(&mut script).sequences[current].steps;
        steps.truncate(1);
        steps[0].settle = fixed(Truth::True);
        steps[0].skip_if = fixed(Truth::True);
        steps.push(probe_step(&seen, Truth::False));
    }
    script.step = None;
    script.step_index = 0;
    script.settling = true;
    script.advances = false;
    script.needs_read = false;
    tick(&mut script, &snapshot, 2, &mut pin);
    assert_eq!(script.seq_index, current);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "the next step began in the settle's tick");
    assert_eq!(seen[0].0, Some(7), "the loop's next step keeps its NPC");
}

/// `adopt_progress`: a progress read that names another sequence moves the
/// Quester there; one that names the current sequence keeps the scope.
#[test]
fn a_progress_read_into_another_sequence_clears_the_pin_before_its_first_step_begins() {
    if !api::test_support::game_data_available() {
        return;
    }
    for moves in [true, false] {
        let (mut script, snapshot) = fixture();
        let mut pin = NpcPin::default();
        tick(&mut script, &snapshot, 1, &mut pin);
        // The status fixture reads "not started"; the read selects its sequence.
        let target = script.seq_index;
        let seen = Seen::default();
        {
            let steps = &mut path_mut(&mut script).sequences[target].steps;
            steps.clear();
            steps.push(probe_step(&seen, Truth::False));
        }
        if moves {
            script.seq_index = (target + 1) % script.path.sequences.len();
            assert_ne!(script.seq_index, target);
        }
        click(&script, &mut pin, &sheep());
        script.step = None;
        script.step_index = 0;
        script.needs_read = true;
        script.progress = None;
        tick(&mut script, &snapshot, 2, &mut pin);
        assert_eq!(script.seq_index, target, "the read selected the sequence");
        if moves {
            assert_begin_saw_no_pin(&seen, "progress read into another sequence");
        } else {
            let seen = seen.lock().unwrap();
            assert_eq!(seen.len(), 1);
            assert_eq!(
                seen[0].0,
                Some(7),
                "a re-read of the same sequence keeps the pin"
            );
        }
    }
}

/// Prelude selection: a prelude step selected from a sequence, and a sequence
/// step selected after the prelude, are each a new scope.
#[test]
fn selecting_into_or_out_of_the_prelude_clears_the_pin_before_the_step_begins() {
    if !api::test_support::game_data_available() {
        return;
    }
    for into_prelude in [true, false] {
        let (mut script, snapshot) = fixture();
        let mut pin = NpcPin::default();
        tick(&mut script, &snapshot, 1, &mut pin);
        let current = script.seq_index;
        let seen = Seen::default();
        {
            let path = path_mut(&mut script);
            path.prelude.clear();
            // Into the prelude: its step is due. Out of it: its step is done
            // and the sequence's probe step is next.
            let prelude_skip = if into_prelude {
                Truth::False
            } else {
                Truth::True
            };
            path.prelude.push(probe_step(&seen, prelude_skip));
            let steps = &mut path.sequences[current].steps;
            steps.clear();
            steps.push(probe_step(&seen, Truth::False));
        }
        script.in_prelude = !into_prelude;
        click(&script, &mut pin, &sheep());
        script.step = None;
        script.step_index = 0;
        script.needs_read = false;
        tick(&mut script, &snapshot, 2, &mut pin);
        assert_eq!(script.in_prelude, into_prelude);
        assert_begin_saw_no_pin(
            &seen,
            if into_prelude {
                "into the prelude"
            } else {
                "out of the prelude"
            },
        );
    }
}

/// An empty selection that parks the Quester leaves the prelude: a new scope.
#[test]
fn an_empty_selection_that_leaves_the_prelude_clears_the_pin() {
    if !api::test_support::game_data_available() {
        return;
    }
    let (mut script, snapshot) = fixture();
    let mut pin = NpcPin::default();
    tick(&mut script, &snapshot, 1, &mut pin);
    let current = script.seq_index;
    let seen = Seen::default();
    {
        let path = path_mut(&mut script);
        path.prelude.clear();
        path.prelude.push(probe_step(&seen, Truth::True));
        let steps = &mut path.sequences[current].steps;
        steps.clear();
        steps.push(probe_step(&seen, Truth::True));
    }
    script.in_prelude = true;
    click(&script, &mut pin, &sheep());
    script.step = None;
    script.step_index = 0;
    script.needs_read = false;
    script.empty_reads = 1;
    tick(&mut script, &snapshot, 2, &mut pin);
    assert!(script.parked, "the second empty selection parks");
    assert!(!script.in_prelude);
    assert!(seen.lock().unwrap().is_empty(), "no step began");
    assert_eq!(
        pin,
        NpcPin::default(),
        "leaving the prelude cleared the pin"
    );
}

/// A relog (a new run key) is a new scope: the first step after it does not
/// see the old session's pin, even with the same sheep at the same tile.
#[test]
fn a_relog_clears_the_pin_before_the_next_step_begins() {
    if !api::test_support::game_data_available() {
        return;
    }
    let (mut script, snapshot) = fixture();
    let mut pin = NpcPin::default();
    tick(&mut script, &snapshot, 1, &mut pin);
    let current = script.seq_index;
    let seen = Seen::default();
    {
        let steps = &mut path_mut(&mut script).sequences[current].steps;
        steps.clear();
        steps.push(probe_step(&seen, Truth::False));
    }
    click(&script, &mut pin, &sheep());
    script.step = None;
    script.step_index = 0;
    // The next frame comes from a new login session: the script still holds
    // the old run key.
    script.run.session += 1;
    tick(&mut script, &snapshot, 2, &mut pin);
    assert_eq!(
        script.seq_index, current,
        "the relog's read kept the sequence"
    );
    assert_begin_saw_no_pin(&seen, "relog");
}

/// A queued Path start is a new scope. The new Path's Quester counts its
/// scopes from the start again, so a pin that the previous Path's Quester
/// left in the slot's retained cell could carry that same scope; the start
/// must clear it.
#[test]
fn a_queued_path_start_clears_the_previous_paths_pin() {
    if !api::test_support::game_data_available() {
        return;
    }
    use crate::quester::queue::{Queue, QueueSettings, ReleaseIndex};

    let (script, snapshot) = fixture();
    let index: ReleaseIndex = serde_json::from_str(crate::quester::compile::INDEX_JSON).unwrap();
    let queue = Queue::from_index(
        &index,
        QueueSettings {
            quests: vec!["cook".into()],
            order_override: vec!["cook".into()],
            ..QueueSettings::default()
        },
    )
    .unwrap();
    let mut queued = QueuedQuester::new(
        script.run,
        Arc::clone(&script.selected),
        Arc::clone(&script.quests),
        Arc::clone(&script.banks),
        queue,
    );
    queued.active_index = queued.queue.next_candidate();
    // The previous Path's Quester clicked in its first scope, the scope a
    // new Quester also starts in.
    let mut stale = NpcPin::default();
    stale.set(NpcScope::default().next(), NpcSighting::of(&sheep()));
    let mut held = stale;
    let mut ledger = None;
    with_tick_output(&snapshot, &mut ledger, 1, &mut Sink, |native| {
        native.cx.retained().quester().npc_pin = held;
        queued.activate(native, Arc::clone(&script.path));
        held = native.cx.retained().quester().npc_pin;
    });
    assert!(queued.active.is_some(), "the queued Path started");
    assert_eq!(held, NpcPin::default(), "the Path start cleared the pin");
    // Without that clear, a new Quester that stayed in its first scope would
    // admit the stale pin.
    assert_eq!(
        stale
            .sighting(NpcScope::default().next())
            .map(|s| s.index()),
        Some(7)
    );
}
