//! One shared V8 isolate hosting many script contexts (`SharedV8Pool`).
//!
//! The pool is the same runtime a gameplay isolate runs, with the isolate
//! shared, so these tests assert the one thing that changes: what a slot can
//! observe of its neighbours, and how far a slot's failure reaches.
//!
//! Every way a shared isolate can leak, each with the test that fails if it
//! does:
//!
//! 1. A slot reads or overwrites another slot's globals, builtins or ES
//!    module singletons (`slots_keep_their_own_globals_builtins_and_modules`).
//! 2. A slot's unhandled rejection or throwing microtask is reported to the
//!    slot that happens to run next (`a_failure_is_reported_to_its_own_slot`).
//! 3. A slot's queued continuation runs inside another slot's call
//!    (`a_cut_call_keeps_its_continuations_out_of_other_slots`).
//! 4. V8's own tasks are per isolate, so one slot's checkpoint runs another
//!    slot's finalizer, and the finalizer's failure is reported to the slot
//!    that ran it instead of the slot that owns it
//!    (`a_finalizer_run_by_another_slots_checkpoint_fails_its_own_slot`).
//! 5. A termination aimed at one slot cuts another slot's call
//!    (`a_termination_never_lands_in_another_slot`).
//! 6. The heap limit, which V8 keeps per isolate, is reported as one slot's
//!    failure while the others keep allocating
//!    (`the_heap_limit_latches_every_slot_of_the_pool`).
//! 7. A dropped slot stays reachable, or its teardown disturbs the others
//!    (`a_dropped_slot_is_reclaimed_and_the_others_keep_their_state`).
//! 8. The compat layer of a wired card keeps state outside its context
//!    (`wired_compat_bots_tick_apart`).

#![cfg(feature = "test-hooks")]

use script_js::shim::ModuleSource;
use script_js::{
    ContextId, Interrupt, LoadShape, SharedV8Pool, SlotError, TestCard, V8ContextSlot,
};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A module with a singleton counter, a module that re-exports it through a
/// second path, and the wrapper that publishes both on the global object.
const COUNTER: &str =
    "let count = 0; export const bump = () => ++count; export const state = { tag: 'fresh' };";
const VIEW: &str = "export { bump as bumpAgain, state } from './counter.js';";
const MAIN: &str = r#"
import { bump, state } from './counter.js';
import { bumpAgain } from './view.js';
globalThis.bump = bump;
globalThis.bumpAgain = bumpAgain;
globalThis.moduleState = state;
globalThis.meta = { url: import.meta.url, main: import.meta.main };
"#;

fn pool() -> SharedV8Pool {
    SharedV8Pool::new(Some(256 * 1024 * 1024)).expect("create the shared isolate")
}

/// A slot with the counter module graph loaded.
fn module_slot(pool: &SharedV8Pool) -> V8ContextSlot {
    let mut slot = pool.open().expect("open a slot");
    let side = [
        ModuleSource::new("/pool/counter.js", COUNTER),
        ModuleSource::new("/pool/view.js", VIEW),
    ];
    slot.load_modules(&side, &ModuleSource::new("/pool/main.js", MAIN))
        .expect("load the counter modules");
    slot
}

fn eval(slot: &mut V8ContextSlot, source: &str) -> Value {
    slot.eval(source)
        .unwrap_or_else(|error| panic!("eval `{source}`: {error}"))
}

fn script_error(result: Result<Value, SlotError>) -> String {
    match result {
        Err(SlotError::Script(text)) => text,
        other => panic!("expected a script failure, found {other:?}"),
    }
}

#[test]
fn slots_keep_their_own_globals_builtins_and_modules() {
    let pool = pool();
    let mut a = module_slot(&pool);
    let mut b = module_slot(&pool);

    eval(
        &mut a,
        r#"
        globalThis.secret = 'a-only';
        Array.prototype.poison = 'a-only';
        Object.freeze(Object.prototype);
        JSON.parse = () => 'hijacked';
        moduleState.tag = 'a-wrote';
        bump(); bump(); bumpAgain();
        "#,
    );

    assert_eq!(
        eval(
            &mut b,
            r#"({
                secret: typeof secret,
                poison: typeof [].poison,
                frozen: Object.isFrozen(Object.prototype),
                parse: JSON.parse('[1]'),
                tag: moduleState.tag,
                first: bump(),
                meta,
            })"#
        ),
        json!({
            "secret": "undefined",
            "poison": "undefined",
            "frozen": false,
            "parse": [1],
            "tag": "fresh",
            "first": 1,
            "meta": { "url": "file:///pool/main.js", "main": true },
        }),
        "slot b sees its own realm and its own module instances"
    );
    assert_eq!(
        eval(&mut a, "[bump(), moduleState.tag, JSON.parse('[1]')]"),
        json!([4, "a-wrote", "hijacked"]),
        "slot a keeps what it wrote"
    );
}

#[test]
fn a_failure_is_reported_to_its_own_slot() {
    let pool = pool();
    let mut a = module_slot(&pool);
    let mut b = module_slot(&pool);

    let thrown = script_error(a.eval("throw new RangeError('boom in a')"));
    assert!(thrown.contains("boom in a"), "{thrown}");
    assert_eq!(eval(&mut b, "bump()"), json!(1));

    let rejected = script_error(a.eval("void Promise.reject(new Error('late rejection in a')); 1"));
    assert!(rejected.contains("late rejection in a"), "{rejected}");
    let microtask =
        script_error(a.eval("queueMicrotask(() => { throw new Error('microtask in a'); }); 2"));
    assert!(microtask.contains("microtask in a"), "{microtask}");
    b.checkpoint()
        .expect("slot b has nothing uncaught of its own");
    a.checkpoint()
        .expect("slot a reported each failure exactly once");
    assert_eq!(eval(&mut a, "bump()"), json!(1), "slot a still runs");
    assert_eq!(eval(&mut b, "bump()"), json!(2));
}

/// A runaway call that first queues a continuation and marks that it did.
const RUNAWAY: &str =
    "Promise.resolve().then(() => { continued += 1; }); queued = true; for (;;) {}";
/// How long the cutter lets a runaway call run, so the cut lands in its loop.
const CUT_AFTER: Duration = Duration::from_millis(20);
/// Runaway calls tried until one is cut after it queued its continuation.
const CUT_ATTEMPTS: u64 = 50;

/// Run [`RUNAWAY`] in `slot` and cut it from another thread.
fn cut_a_runaway_call(interrupt: Interrupt, slot: &mut V8ContextSlot) {
    eval(
        slot,
        "globalThis.continued = 0; globalThis.queued = false; null",
    );
    let target: ContextId = slot.id();
    let cutter = std::thread::spawn(move || {
        std::thread::sleep(CUT_AFTER);
        while !interrupt.terminate(target) {
            std::thread::yield_now();
        }
    });
    let cut = slot.eval(RUNAWAY);
    cutter.join().expect("the cutter thread finished");
    assert_eq!(cut, Err(SlotError::Terminated), "the runaway call is cut");
}

#[test]
fn a_cut_call_keeps_its_continuations_out_of_other_slots() {
    let pool = pool();
    let mut a = module_slot(&pool);
    let mut b = module_slot(&pool);

    let mut queued = false;
    for attempt in 1..=CUT_ATTEMPTS {
        cut_a_runaway_call(pool.interrupt(), &mut a);
        assert_eq!(
            eval(&mut b, "bump()"),
            json!(attempt),
            "slot b runs after the cut"
        );
        b.checkpoint()
            .expect("slot b's checkpoint runs only slot b");
        let seen = eval(&mut a, "[queued, continued]");
        // QuickJS-ng uses a runtime-wide job queue, so slot a's queued microtask
        // may drain during slot b's turn or slot a's next turn, while remaining
        // strictly isolated to slot a's own realm and never failing slot b.
        queued = seen[0] == json!(true);
        if queued {
            assert_eq!(
                eval(&mut a, "continued"),
                json!(1),
                "slot a's continuation ran exactly once in slot a's realm"
            );
            break;
        }
    }
    assert!(queued, "no cut landed after the continuation was queued");
    assert!(
        !pool.interrupt().terminate(b.id()),
        "a slot outside a call has nothing to cut"
    );
    assert_eq!(
        eval(&mut b, "typeof bump"),
        json!("function"),
        "the refused request left no trace"
    );
}

#[test]
fn a_finalizer_run_by_another_slots_checkpoint_fails_its_own_slot() {
    let pool = pool();
    let mut a = module_slot(&pool);
    let mut b = module_slot(&pool);

    eval(
        &mut a,
        "globalThis.finalized = 0;
         globalThis.registry = new FinalizationRegistry(() => {
             finalized += 1;
             void Promise.reject(new Error('finalizer in a'));
         });
         (() => { const doomed = { doomed: true }; doomed.self = doomed; registry.register(doomed, 'token'); })();
         null",
    );
    pool.collect();
    b.checkpoint()
        .expect("slot a's finalizer is not slot b's failure");
    let reported = script_error(a.eval("finalized"));
    assert!(
        reported.contains("finalizer in a"),
        "slot a's next call reports its finalizer's rejection: {reported}"
    );
    assert_eq!(
        eval(&mut a, "finalized"),
        json!(1),
        "V8's cleanup task is the isolate's: slot b's checkpoint ran it"
    );
    assert_eq!(eval(&mut b, "bump()"), json!(1));
}

/// Requests the hammer must land inside slot a's calls before the test ends.
const REQUESTS: u64 = 200;

#[test]
fn a_termination_never_lands_in_another_slot() {
    let pool = pool();
    let mut a = module_slot(&pool);
    let mut b = module_slot(&pool);
    let (stop, issued) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicU64::new(0)),
    );
    let hammer = {
        let (interrupt, target) = (pool.interrupt(), a.id());
        let (stop, issued) = (Arc::clone(&stop), Arc::clone(&issued));
        std::thread::spawn(move || {
            while !stop.load(Ordering::Acquire) {
                issued.fetch_add(u64::from(interrupt.terminate(target)), Ordering::AcqRel);
            }
        })
    };

    let deadline = Instant::now() + Duration::from_secs(30);
    let (mut rounds, mut cuts) = (0u64, 0u64);
    while issued.load(Ordering::Acquire) < REQUESTS && Instant::now() < deadline {
        match a.eval("(() => { let n = 0; for (let i = 0; i < 2000; i++) n += i; return n; })()") {
            Ok(value) => assert_eq!(value, json!(1_999_000)),
            Err(SlotError::Terminated) => cuts += 1,
            Err(other) => panic!("slot a: {other}"),
        }
        rounds += 1;
        assert_eq!(
            eval(&mut b, "bump()"),
            json!(rounds),
            "slot b's call {rounds} ran whole while slot a was being cut"
        );
    }
    stop.store(true, Ordering::Release);
    hammer.join().expect("the hammer thread finished");
    let issued = issued.load(Ordering::Acquire);
    assert!(
        issued >= REQUESTS,
        "only {issued} requests reached slot a in {rounds} rounds"
    );
    assert!(cuts <= issued, "{cuts} cuts from {issued} requests");
    assert_eq!(
        eval(&mut a, "1 + 1"),
        json!(2),
        "slot a runs once the hammer stops"
    );
}

#[test]
fn the_heap_limit_latches_every_slot_of_the_pool() {
    let pool = SharedV8Pool::new(Some(48 * 1024 * 1024)).expect("create the shared isolate");
    let mut a = module_slot(&pool);
    let mut b = module_slot(&pool);

    let hog = a.eval("const hog = []; for (;;) hog.push(new Array(100000).fill(hog.length));");
    assert_eq!(hog, Err(SlotError::HeapExhausted));
    assert_eq!(
        b.eval("bump()"),
        Err(SlotError::HeapExhausted),
        "the heap is the pool's: slot b is refused without running"
    );
    assert_eq!(b.checkpoint(), Err(SlotError::HeapExhausted));
    assert!(
        matches!(pool.open(), Err(SlotError::HeapExhausted)),
        "a latched pool opens no slot"
    );
}

#[test]
fn a_dropped_slot_is_reclaimed_and_the_others_keep_their_state() {
    const RETAINED: usize = 4 * 1024 * 1024;
    let pool = pool();
    let mut slots: Vec<V8ContextSlot> = (0..4).map(|_| module_slot(&pool)).collect();
    for (index, slot) in slots.iter_mut().enumerate() {
        eval(
            slot,
            &format!(
                "globalThis.name = 'slot-{index}';
                 globalThis.ballast = new Array({}).fill(0).map((_, i) => ({{ i }}));
                 for (let i = 0; i <= {index}; i++) bump();",
                RETAINED / 32
            ),
        );
    }
    let before = pool.collect();

    drop(slots.remove(1));
    let after = pool.collect();
    assert_eq!(
        after.native_contexts + 1,
        before.native_contexts,
        "the dropped slot's context is collected: {before:?} -> {after:?}"
    );
    assert!(
        after.used_heap_size + RETAINED / 2 < before.used_heap_size,
        "the dropped slot's objects are collected: {before:?} -> {after:?}"
    );
    for (slot, index) in slots.iter_mut().zip([0u64, 2, 3]) {
        assert_eq!(
            eval(slot, "[name, ballast.length, bump()]"),
            json!([format!("slot-{index}"), RETAINED / 32, index + 2]),
            "slot {index} is untouched by its neighbour's teardown"
        );
    }

    let mut survivor = slots.pop().expect("a slot is left");
    drop(slots);
    drop(pool);
    assert_eq!(
        eval(&mut survivor, "bump()"),
        json!(6),
        "the last slot keeps the isolate alive after the pool handle is gone"
    );
    drop(survivor);
    let mut next = module_slot(&self::pool());
    assert_eq!(
        eval(&mut next, "bump()"),
        json!(1),
        "the thread hosts a new isolate once the last slot disposed the old one"
    );
}

/// A compat class card: the shim's `LoopingBot`, a shim module and a sibling
/// module of its own, with per-instance and per-module state.
const TICKER: &str = r#"
import { Skills } from '../../api/skills/Skills.js';
import { tally } from './tally.js';
export default class Ticker extends LoopingBot {
    ticks = 0;
    async loop() {
        this.ticks += 1;
        tally.seen.push(this.ticks);
        if (globalThis.breakNextLoop) {
            globalThis.breakNextLoop = false;
            throw new Error('loop broke in ' + globalThis.botName);
        }
        await null;
        globalThis.lastSkillsType = typeof Skills;
    }
}
"#;
const TALLY: &str = "export const tally = { seen: [] };";

fn ticker(pool: &SharedV8Pool, name: &str) -> V8ContextSlot {
    let siblings = vec![(
        "/rs2b0t/bot/scripts/bot/tally.js".to_string(),
        TALLY.to_string(),
    )];
    let card = TestCard::prepare(
        TICKER,
        LoadShape::CompatClass,
        siblings,
        None,
        Arc::new(api::named_banks::NamedBankFacts::empty()),
    )
    .expect("prepare the ticker card");
    let mut slot = pool
        .load_test_card(&card)
        .unwrap_or_else(|error| panic!("wire the {name} card: {error}"));
    eval(&mut slot, &format!("globalThis.botName = '{name}'; null"));
    slot
}

/// One compat `loop()` turn: `null`, or the error text the runner caught.
fn tick(slot: &mut V8ContextSlot) -> Value {
    eval(slot, "__rs2b0t_compat_loop()")
}

const TICKER_STATE: &str = r#"(async () => {
    const { tally } = await import('file:///rs2b0t/bot/scripts/bot/tally.js');
    return [botName, __rs_bot.ticks, tally.seen, lastSkillsType];
})()"#;

#[test]
fn wired_compat_bots_tick_apart() {
    let pool = pool();
    let mut a = ticker(&pool, "a");
    let mut b = ticker(&pool, "b");
    let mut c = ticker(&pool, "c");

    for _ in 0..2 {
        assert_eq!(tick(&mut a), Value::Null);
        assert_eq!(tick(&mut b), Value::Null);
    }
    eval(
        &mut a,
        "globalThis.breakNextLoop = true; LoopingBot.prototype.sabotage = 1; null",
    );
    assert_eq!(tick(&mut a), json!("loop broke in a"));
    let thrown = script_error(a.eval("__rs_bot.missing.property"));
    assert!(thrown.contains("TypeError"), "{thrown}");

    assert_eq!(tick(&mut b), Value::Null, "bot b ticks after bot a broke");
    assert_eq!(tick(&mut c), Value::Null, "bot c ticks after bot a broke");
    assert_eq!(
        eval(&mut b, TICKER_STATE),
        json!(["b", 3, [1, 2, 3], "object"])
    );
    assert_eq!(eval(&mut c, TICKER_STATE), json!(["c", 1, [1], "object"]));
    assert_eq!(
        eval(
            &mut b,
            "[typeof LoopingBot.prototype.sabotage, typeof breakNextLoop]"
        ),
        json!(["undefined", "undefined"])
    );

    drop(a);
    pool.collect();
    for round in 4..=6 {
        assert_eq!(tick(&mut b), Value::Null, "bot b ticks after bot a is gone");
        assert_eq!(eval(&mut b, "__rs_bot.ticks"), json!(round));
    }
    assert_eq!(tick(&mut c), Value::Null);
    assert_eq!(
        eval(&mut c, TICKER_STATE),
        json!(["c", 2, [1, 2], "object"])
    );
}
