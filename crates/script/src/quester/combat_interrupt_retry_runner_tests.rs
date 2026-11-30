//! A real attack that ends a conversation does not end the step. The step is
//! dropped, selection runs again (a combat step that `in_combat` selects fights
//! first), the step begins again, and a step that keeps being interrupted fails
//! after its attempts with the last detail. A conversation that ends without
//! an attack keeps its old outcome.
use super::tests::status_fixture;
use super::*;
use crate::quester::families::tests::{
    seed_dialogue_attacker, seed_dialogue_combat, with_tick_output,
};
use api::snapshot::{ActorKind, GameSnapshot};

#[derive(Default)]
struct Capture(Vec<String>);

impl NativeOutput for Capture {
    fn status(&mut self, _: ScriptStatus) {}
    fn paint(&mut self, _: Arc<crate::paint::ScriptPaint>) {}
    fn log(&mut self, _: api::hostlog::Level, message: &str) {
        self.0.push(message.to_owned());
    }
    fn settings_applied(&mut self, _: u64) {}
}

type TestLedger = Option<Box<crate::native::ledger::Ledger>>;

/// A Path of one fight guard and one talk step, as Mort'ton authors its
/// shade guards: the guard is skipped unless the player is in combat. The
/// talk settles as soon as it ends.
fn document(max_attempts: Option<u32>) -> super::super::path::PathDocument {
    use super::super::path::{PredicateDocument, StepDocument};

    let not_in_combat: PredicateDocument = serde_json::from_value(serde_json::json!(
        {"Not": {"Fact": {"kind": "in_combat", "version": 1, "args": {}}}}
    ))
    .unwrap();
    let mut document = super::super::compile::decode_cook().unwrap();
    document.roles[0].sequences[0].steps = vec![
        StepDocument {
            id: FactKey::new("fight-guard"),
            kind: "wait".to_owned(),
            version: 1,
            args: serde_json::json!({
                "until": not_in_combat,
                "max_ticks": 50
            }),
            comment: None,
            advances: Some(false),
            max_attempts: None,
            stop: None,
            failure_signal: None,
            skip_if: not_in_combat.clone(),
            settle: PredicateDocument::All(vec![]),
            hazard: None,
        },
        StepDocument {
            id: FactKey::new("talk-cook"),
            kind: "talk".to_owned(),
            version: 1,
            args: serde_json::json!({"npc": "cook"}),
            comment: None,
            advances: Some(false),
            max_attempts,
            stop: max_attempts.map(|_| "talk-stop".to_owned()),
            failure_signal: None,
            skip_if: PredicateDocument::Any(vec![]),
            settle: PredicateDocument::All(vec![]),
            hazard: None,
        },
    ];
    document
}

struct Fixture {
    script: Quester,
    snapshot: GameSnapshot,
    ledger: TestLedger,
    output: Capture,
    tick: u64,
}

impl Fixture {
    fn new(max_attempts: Option<u32>) -> Self {
        let (script, mut snapshot) = status_fixture(document(max_attempts));
        seed_dialogue_combat(&mut snapshot, false);
        Self {
            script,
            snapshot,
            ledger: None,
            output: Capture::default(),
            tick: 0,
        }
    }

    fn tick(&mut self) -> ScriptFlow {
        self.tick += 1;
        with_tick_output(
            &self.snapshot,
            &mut self.ledger,
            self.tick,
            &mut self.output,
            |native| self.script.tick(native).unwrap(),
        )
    }

    /// The talk's chat page is open and nothing attacks.
    fn page_open(&mut self) {
        seed_dialogue_combat(&mut self.snapshot, false);
        self.snapshot.seed_npcs(vec![]);
        self.snapshot.seed_chat_modal(4882, vec![]);
    }

    /// The chat closes in the cycle of an attack: the player is in combat and
    /// an NPC that targets it plays an attack.
    fn attack_closes_chat(&mut self) {
        self.snapshot.seed_chat_modal(-1, vec![]);
        seed_dialogue_combat(&mut self.snapshot, true);
        seed_dialogue_attacker(&mut self.snapshot, ActorKind::Npc);
    }

    fn begun(&self, step: &str) -> usize {
        self.script
            .begun
            .iter()
            .filter(|id| id.as_ref() == step)
            .count()
    }

    /// Opens the page, begins the talk, then closes the chat with an attack.
    /// Returns the flow of the tick that sees the attack.
    fn interrupted_conversation(&mut self) -> ScriptFlow {
        self.page_open();
        for _ in 0..3 {
            assert!(matches!(self.tick(), ScriptFlow::Continue));
        }
        self.attack_closes_chat();
        self.tick()
    }

    fn slot(&self) -> StepSlot {
        StepSlot {
            in_prelude: false,
            seq_index: self.script.seq_index,
            step_index: 1,
        }
    }
}

#[test]
fn an_interrupted_talk_is_retried_after_the_fight_and_succeeds() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut fixture = Fixture::new(None);
    let flow = fixture.interrupted_conversation();
    assert!(
        matches!(flow, ScriptFlow::Continue),
        "the first interruption is not terminal: {flow:?} {:?}",
        fixture.output.0
    );
    assert!(!fixture.script.parked);
    assert_eq!(fixture.begun("talk-cook"), 1);
    assert_eq!(
        fixture.script.combat_interrupts,
        Some(InterruptedStep::new(fixture.slot(), 1)),
        "{:?}",
        fixture.output.0
    );
    assert!(fixture
        .script
        .last_error
        .as_deref()
        .is_some_and(|error| error.starts_with("dialogue interrupted by combat (attempt 1 of 5")));

    // While the player is in combat the guard, not the talk, is selected.
    for _ in 0..3 {
        assert!(matches!(fixture.tick(), ScriptFlow::Continue));
    }
    assert!(
        fixture.begun("fight-guard") >= 1,
        "the guard fights first: {:?}",
        fixture.script.begun
    );
    assert_eq!(fixture.begun("talk-cook"), 1, "no talk during the fight");

    // The fight is over: the talk begins again and its conversation ends.
    fixture.page_open();
    for _ in 0..3 {
        fixture.tick();
    }
    assert_eq!(
        fixture.begun("talk-cook"),
        2,
        "the talk begins again: {:?}",
        fixture.script.begun
    );
    // The server closes the chat; no attack, so the conversation completes.
    fixture.snapshot.seed_chat_modal(-1, vec![]);
    for _ in 0..20 {
        assert!(!fixture.script.parked, "{:?}", fixture.output.0);
        fixture.tick();
        if fixture.script.combat_interrupts.is_none() {
            break;
        }
    }
    assert!(
        fixture.begun("talk-cook") >= 2,
        "{:?}",
        fixture.script.begun
    );
    assert!(
        fixture.script.combat_interrupts.is_none(),
        "the count ends when the step settles: {:?}",
        fixture.output.0
    );
    assert!(!fixture.script.parked);
}

#[test]
fn a_talk_interrupted_more_often_than_its_bound_fails_with_the_detail() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut fixture = Fixture::new(None);
    for attempt in 1..DIALOGUE_COMBAT_ATTEMPTS {
        let flow = fixture.interrupted_conversation();
        assert!(
            matches!(flow, ScriptFlow::Continue),
            "interruption {attempt} retries: {flow:?}"
        );
        // The guard fights, then the player is free again.
        fixture.page_open();
        for _ in 0..2 {
            fixture.tick();
        }
    }
    let flow = fixture.interrupted_conversation();
    let expected = format!(
        "dialogue interrupted by combat (attempt {n} of {n})",
        n = DIALOGUE_COMBAT_ATTEMPTS
    );
    assert!(
        matches!(&flow, ScriptFlow::Blocked(failure) if failure.message.as_ref() == expected),
        "the last interruption fails the step with its count: {flow:?}"
    );
    assert!(fixture.script.parked);
    assert_eq!(
        fixture.script.last_error.as_deref(),
        Some(expected.as_str())
    );
}

#[test]
fn a_declared_max_attempts_bounds_the_interruptions() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut fixture = Fixture::new(Some(2));
    assert!(matches!(
        fixture.interrupted_conversation(),
        ScriptFlow::Continue
    ));
    fixture.page_open();
    for _ in 0..2 {
        fixture.tick();
    }
    let flow = fixture.interrupted_conversation();
    assert!(
        matches!(&flow, ScriptFlow::Blocked(failure)
            if failure.message.as_ref() == "dialogue interrupted by combat (attempt 2 of 2)"),
        "{flow:?}"
    );
    assert!(fixture.script.parked);
}

#[test]
fn a_conversation_that_ends_without_an_attack_is_not_counted() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut fixture = Fixture::new(None);
    fixture.page_open();
    for _ in 0..3 {
        fixture.tick();
    }
    // The server closes the chat; nothing attacks, nothing is in combat.
    fixture.snapshot.seed_chat_modal(-1, vec![]);
    for _ in 0..20 {
        fixture.tick();
        if fixture.script.combat_interrupts.is_some() || fixture.script.parked {
            break;
        }
    }
    assert!(fixture.script.combat_interrupts.is_none());
    assert!(!fixture.script.parked, "{:?}", fixture.output.0);
    assert_eq!(fixture.begun("fight-guard"), 0);
}
