//! Catalog validation on the process's warm validation isolate.
//!
//! A refresh checks its cards one after another on one V8 isolate, a context per
//! card. What must hold is what a fresh isolate per card gave: a card's verdict
//! depends on that card alone, whatever the cards before it did. Each test sends
//! one batch through the public coordinator (`LoadIsolate::validate_prepared_batch`)
//! and reads the verdicts back in order.

#![cfg(feature = "test-hooks")]

use script::{ScriptKind, ScriptSource};
use script_js::{CardValidation, JsCard, LoadIsolate, LoadShape, PreparedCard};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A card that loads: the shim's `LoopingBot` with a sibling module of its own.
const GOOD: &str = r#"
import { tally } from './tally.js';
export default class Good extends LoopingBot {
    async loop() { tally.seen.push(1); }
}
"#;
const TALLY: &str = "export const tally = { seen: [] };";

/// Throws while its module evaluates.
const THROWS: &str = r#"
throw new Error('card boom');
export default class Throws extends LoopingBot { async loop() {} }
"#;

/// Never leaves its module's top level.
const SPINS: &str = r#"
while (true) {}
export default class Spins extends LoopingBot { async loop() {} }
"#;

/// Allocates until V8's heap limit cuts it.
const HOARDS: &str = r#"
const keep = [];
for (;;) keep.push(new Array(100000).fill(1.5));
export default class Hoards extends LoopingBot { async loop() {} }
"#;

/// Leaves state behind in its context and in the thread's native bot state:
/// each `__rs2b0t_attack_clock_new()` takes the next slot of a per-thread table.
const LEAVES: &str = r#"
globalThis.__previous_card_global = 'left behind';
Object.prototype.__previous_card_prototype = 'left behind';
globalThis.__rs2b0t_attack_clock_new();
globalThis.__rs2b0t_attack_clock_new();
globalThis.__rs2b0t_attack_clock_new();
export default class Leaves extends LoopingBot { async loop() {} }
"#;

/// Fails when anything an earlier card left is visible to it.
const WATCHES: &str = r#"
if (globalThis.__previous_card_global !== undefined
    || ({}).__previous_card_prototype !== undefined) {
    throw new Error('a previous card leaked into this context');
}
const slot = globalThis.__rs2b0t_attack_clock_new();
if (slot !== 0) {
    throw new Error('a previous card leaked native bot state: attack clock slot ' + slot);
}
export default class Watches extends LoopingBot { async loop() {} }
"#;

fn prepared(name: &str, origin: &str) -> PreparedCard {
    let siblings = vec![(
        "/rs2b0t/bot/scripts/bot/tally.js".to_string(),
        TALLY.to_string(),
    )];
    let test = script_js::prepare_raw_origin_for_test("bot.js", origin, &siblings)
        .unwrap_or_else(|error| panic!("prepare {name}: {error}"));
    assert_eq!(test.checked.shape(), LoadShape::CompatClass);
    PreparedCard {
        card: JsCard {
            name: name.to_string(),
            path: format!("/rs2b0t/bot/scripts/bot/{name}.js").into(),
            checked: test.checked,
            origin: origin.to_string(),
            js: test.js,
            kind: ScriptKind::Compat,
            source: ScriptSource::Catalog,
            sha256: format!("sha-{name}"),
            description: String::new(),
            category: String::new(),
            tags: Vec::new(),
            settings_schema: Vec::new(),
            unloadable: None,
        },
        siblings,
        fingerprint: format!("fp-{name}"),
    }
}

/// One verdict per card, in the order the cards were sent.
fn validate(cards: Vec<PreparedCard>) -> Vec<(String, Result<(), String>)> {
    let sent = cards.len();
    let receipt = LoadIsolate::validate_prepared_batch(
        cards,
        game_data(),
        Arc::new(api::named_banks::NamedBankFacts::empty()),
    )
    .expect("queue the validation batch");
    let deadline = Instant::now() + Duration::from_secs(120);
    let rows = loop {
        match receipt.try_recv() {
            Ok(rows) => break rows,
            Err(std::sync::mpsc::TryRecvError::Empty) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => panic!("the validation batch did not answer: {error:?}"),
        }
    };
    assert_eq!(rows.len(), sent, "one verdict per card");
    rows.into_iter()
        .map(|(card, verdict)| {
            let verdict = match verdict {
                CardValidation::Validated => Ok(()),
                CardValidation::NotChecked => panic!("{} was not checked", card.card.name),
                CardValidation::Failed(error) => Err(error),
            };
            (card.card.name, verdict)
        })
        .collect()
}

fn game_data() -> Arc<api::game_data::SelectedGameData> {
    api::game_data::for_revision(api::ClientRevision::R289).expect("selected game data")
}

fn verdict<'a>(rows: &'a [(String, Result<(), String>)], name: &str) -> &'a Result<(), String> {
    &rows
        .iter()
        .find(|(card, _)| card == name)
        .unwrap_or_else(|| panic!("no verdict for {name}"))
        .1
}

/// Every kind of failed card, between cards that load. The verdict texts are what
/// a fresh isolate per card reported; a second batch after the faults gets the same
/// verdicts from the coordinator's next isolate.
#[test]
fn a_failing_card_fails_alone_and_never_changes_the_next_cards_verdict() {
    if !api::test_support::game_data_available() {
        return;
    }
    let rows = validate(vec![
        prepared("good_a", GOOD),
        prepared("throws", THROWS),
        prepared("good_b", GOOD),
        prepared("spins", SPINS),
        prepared("good_c", GOOD),
        prepared("hoards", HOARDS),
        prepared("good_d", GOOD),
    ]);
    for name in ["good_a", "good_b", "good_c", "good_d"] {
        assert_eq!(verdict(&rows, name), &Ok(()), "{name} must validate");
    }
    assert_eq!(
        verdict(&rows, "throws"),
        &Err(
            "prepare throws: load: Error: card boom\n    at <anonymous> (file:///rs2b0t/bot/scripts/bot/bot.js:2:11)"
                .to_string()
        )
    );
    assert_eq!(
        verdict(&rows, "spins"),
        &Err("prepare spins: isolate init: timed out waiting on channel".to_string())
    );
    assert_eq!(
        verdict(&rows, "hoards"),
        &Err("prepare hoards: load: Heap exhausted".to_string())
    );

    let again = validate(vec![prepared("good_e", GOOD), prepared("throws", THROWS)]);
    assert_eq!(verdict(&again, "good_e"), &Ok(()));
    assert_eq!(verdict(&again, "throws"), verdict(&rows, "throws"));
}

#[test]
fn a_card_never_sees_what_an_earlier_card_left_in_its_context_or_the_thread() {
    if !api::test_support::game_data_available() {
        return;
    }
    let rows = validate(vec![
        prepared("leaves", LEAVES),
        prepared("watches", WATCHES),
        prepared("watches_again", WATCHES),
    ]);
    assert_eq!(verdict(&rows, "leaves"), &Ok(()));
    assert_eq!(verdict(&rows, "watches"), &Ok(()));
    assert_eq!(verdict(&rows, "watches_again"), &Ok(()));
}
