//! Script runtime lifecycle through the engines' public surfaces: fault
//! isolation, interrupt and clean teardown, and hot reload.
//!
//! Every engine promises a blast radius, and each test proves that radius. A
//! JavaScript throw or a Luau tick error belongs to one slot or run. A cut
//! belongs to one call. A heap limit belongs to one JavaScript pool or one
//! Luau VM. A reload is a fresh runtime that receives the settings the host
//! saved in the profile, never the previous runtime's state.
//!
//! No test sleeps. A cutter retries until its target call is running, and
//! every outcome asserted here holds for any interleaving of the threads.

#[cfg(feature = "luau")]
#[path = "../../script-luau/tests/support/mod.rs"]
pub mod support;

#[cfg(feature = "js")]
mod js {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use script_js::{ContextId, Interrupt, JsContextSlot, SharedJsPool, SlotError};
    use serde_json::{json, Value};
    use vault::{assignment_key, ProfileSettings};

    const HEAP: usize = 64 * 1024 * 1024;
    const SMALL_HEAP: usize = 48 * 1024 * 1024;
    const CUT_GUARD: Duration = Duration::from_secs(60);

    const COUNTER: &str = "globalThis.bumps = 0; globalThis.bump = () => ++bumps; null";
    const RUNAWAY: &str = "for (;;) {}";
    const V1: &str = "globalThis.counter = 0;
         globalThis.tick = () => `v1:${settings.quest}:${++counter}`;
         null";
    const V2: &str = "globalThis.tick = () => `v2:${settings.quest}:${settings.lootId}`; null";

    fn pool() -> SharedJsPool {
        SharedJsPool::new(Some(HEAP)).expect("create the JS runtime")
    }

    fn eval(slot: &mut JsContextSlot, source: &str) -> Value {
        slot.eval(source)
            .unwrap_or_else(|error| panic!("eval `{source}`: {error}"))
    }

    fn script_error(result: Result<Value, SlotError>) -> String {
        match result {
            Err(SlotError::Script(text)) => text,
            other => panic!("expected a script failure, found {other:?}"),
        }
    }

    fn cut(interrupt: &Interrupt, target: ContextId) -> bool {
        let deadline = Instant::now() + CUT_GUARD;
        while Instant::now() < deadline {
            if interrupt.terminate(target) {
                return true;
            }
            std::thread::yield_now();
        }
        false
    }

    fn saved_settings() -> String {
        let mut profile = ProfileSettings::default();
        let key = assignment_key("file", "/scripts/gather.js");
        let saved = json!({ "quest": "Cook's Assistant", "lootId": 1739 });
        profile.script_settings.insert(
            key.clone(),
            saved
                .as_object()
                .cloned()
                .expect("the saved settings are an object"),
        );
        serde_json::to_string(&profile.script_settings[&key]).expect("the settings serialize")
    }

    fn bind_settings(slot: &mut JsContextSlot, settings: &str) {
        eval(slot, &format!("globalThis.settings = {settings}; null"));
    }

    #[test]
    fn a_throw_in_one_runtime_is_reported_to_its_own_slot() {
        let first = pool();
        let second = pool();
        let mut a = first.open().expect("open a slot in the first runtime");
        let mut b = second.open().expect("open a slot in the second runtime");
        eval(&mut a, COUNTER);
        eval(&mut b, COUNTER);
        assert_eq!(eval(&mut a, "bump()"), json!(1));

        let thrown = script_error(a.eval("bump(); throw new RangeError('boom in a')"));
        assert!(thrown.contains("boom in a"), "{thrown}");
        assert_eq!(
            eval(&mut b, "bump()"),
            json!(1),
            "the second runtime never saw the throw"
        );
        assert_eq!(
            eval(&mut a, "bump()"),
            json!(3),
            "the first runtime keeps its own state after its own throw"
        );
        assert_eq!(eval(&mut b, "bump()"), json!(2));
        b.checkpoint()
            .expect("the second runtime has nothing uncaught");
    }

    #[test]
    fn a_heap_limit_refuses_only_the_runtime_that_hit_it() {
        let capped = SharedJsPool::new(Some(SMALL_HEAP)).expect("create the capped runtime");
        let free = pool();
        let mut hog = capped.open().expect("open the capped slot");
        let mut other = free.open().expect("open the free slot");

        assert_eq!(
            hog.eval("const hog = []; for (;;) hog.push(new Array(100000).fill(hog.length));"),
            Err(SlotError::HeapExhausted)
        );
        assert!(
            matches!(capped.open(), Err(SlotError::HeapExhausted)),
            "the exhausted runtime opens no slot"
        );
        assert_eq!(
            eval(&mut other, "[1, 2, 3].reduce((a, b) => a + b)"),
            json!(6),
            "the free runtime's slot still runs"
        );
        let mut fresh = free.open().expect("the free runtime still opens slots");
        assert_eq!(eval(&mut fresh, "[4, 5].length"), json!(2));
        assert!(
            free.heap().used_heap_size < HEAP,
            "the free runtime is inside its own limit"
        );
    }

    #[test]
    fn a_runaway_runtime_is_cut_from_another_thread_while_its_neighbour_runs() {
        let (handoff, received) = mpsc::channel();
        let runaway = std::thread::spawn(move || {
            let runaway_pool = pool();
            let mut slot = runaway_pool.open().expect("open the runaway slot");
            handoff
                .send((runaway_pool.interrupt(), slot.id()))
                .expect("the test is listening");
            slot.eval(RUNAWAY)
        });
        let (interrupt, target) = received.recv().expect("the runaway slot is open");

        let neighbour_pool = pool();
        let mut neighbour = neighbour_pool.open().expect("open the neighbour slot");
        eval(&mut neighbour, COUNTER);
        for expected in 1..=100 {
            assert_eq!(eval(&mut neighbour, "bump()"), json!(expected));
        }

        assert!(
            cut(&interrupt, target),
            "the cut landed on the runaway call"
        );
        assert_eq!(
            runaway.join().expect("the runaway thread finished"),
            Err(SlotError::Terminated)
        );
        assert_eq!(
            eval(&mut neighbour, "bump()"),
            json!(101),
            "the neighbour counted on through the cut"
        );
        assert!(
            !interrupt.terminate(target),
            "a slot outside a call has nothing to cut"
        );
    }

    #[test]
    fn a_cut_runtime_tears_down_and_leaves_the_next_runtimes_clean() {
        for cycle in 0..5 {
            let runtime = pool();
            let mut runaway = runtime.open().expect("open the runaway slot");
            eval(&mut runaway, &format!("globalThis.cycle = {cycle}; null"));
            let target = runaway.id();
            let interrupt = runtime.interrupt();
            let cutter = std::thread::spawn(move || cut(&interrupt, target));

            assert_eq!(runaway.eval(RUNAWAY), Err(SlotError::Terminated));
            assert!(
                cutter.join().expect("the cutter finished"),
                "the cut landed"
            );
            drop(runaway);
            assert_eq!(
                runtime.collect().native_contexts,
                0,
                "the cut slot's context is reclaimed (cycle {cycle})"
            );

            let mut next = runtime.open().expect("a cut runtime opens a fresh slot");
            assert_eq!(
                eval(&mut next, "typeof cycle"),
                json!("undefined"),
                "the cut slot's state does not reach a fresh slot (cycle {cycle})"
            );
            assert_eq!(eval(&mut next, "1 + 1"), json!(2));
        }
    }

    #[test]
    fn a_reload_runs_the_new_source_with_the_settings_the_host_saved() {
        let settings = saved_settings();

        let v1_runtime = pool();
        let mut v1 = v1_runtime.open().expect("open the v1 slot");
        bind_settings(&mut v1, &settings);
        eval(&mut v1, V1);
        assert_eq!(eval(&mut v1, "tick()"), json!("v1:Cook's Assistant:1"));
        assert_eq!(eval(&mut v1, "tick()"), json!("v1:Cook's Assistant:2"));
        drop(v1);
        drop(v1_runtime);

        let v2_runtime = pool();
        let mut v2 = v2_runtime.open().expect("open the v2 slot");
        bind_settings(&mut v2, &settings);
        eval(&mut v2, V2);
        assert_eq!(
            eval(&mut v2, "tick()"),
            json!("v2:Cook's Assistant:1739"),
            "the new source runs with the saved settings"
        );
        assert_eq!(
            eval(&mut v2, "typeof counter"),
            json!("undefined"),
            "the previous runtime's state does not survive the reload"
        );
    }

    #[test]
    fn a_broken_reload_fails_its_own_slot_and_the_next_reload_runs() {
        let settings = saved_settings();
        let runtime = pool();

        let mut broken = runtime.open().expect("open the broken slot");
        bind_settings(&mut broken, &settings);
        let failure = script_error(broken.eval("globalThis.tick = () => { return (;"));
        assert!(!failure.is_empty(), "the broken source names its failure");

        let mut next = runtime.open().expect("the runtime still opens slots");
        bind_settings(&mut next, &settings);
        eval(&mut next, V2);
        assert_eq!(eval(&mut next, "tick()"), json!("v2:Cook's Assistant:1739"));
    }
}

#[cfg(feature = "luau")]
mod luau {
    use super::support;
    use script::native::SettingsBag;
    use script::surface::{LentOutcome, SurfaceRun, TickOutcome};
    use serde_json::json;

    const COUNTING: &str = r#"
        local ticks = 0
        return {
            tick = function(api)
                ticks += 1
            end,
            onStop = function(reason)
                api.log("b", ticks)
            end,
        }
    "#;
    const FAULTING: &str = r#"
        local ticks = 0
        return {
            tick = function(api)
                ticks += 1
                if ticks == 3 then
                    error("boom in a")
                end
            end,
        }
    "#;
    const RUNAWAY: &str = r#"
        return {
            tick = function(api)
                while true do
                end
            end,
        }
    "#;
    const MEMORY_HOG: &str = r#"
        return {
            tick = function(api)
                local hog = {}
                while true do
                    hog[#hog + 1] = string.rep("x", 1048576)
                end
            end,
        }
    "#;
    const LOOTER_V1: &str = r#"
        local ticks = 0
        local quest = "none"
        return {
            tick = function(api)
                ticks += 1
                quest = api.settings.str("quest", "none")
            end,
            onStop = function(reason)
                api.log("v1", ticks, quest)
            end,
        }
    "#;
    const LOOTER_V2: &str = r#"
        local ticks = 0
        local quest = "none"
        local lootId = 0
        return {
            tick = function(api)
                ticks += 1
                quest = api.settings.str("quest", "none")
                lootId = api.settings.num("lootId", 0)
            end,
            onStop = function(reason)
                api.log("v2", ticks, quest, lootId)
            end,
        }
    "#;

    fn saved_settings() -> SettingsBag {
        serde_json::from_value(json!({ "quest": "Cook's Assistant", "lootId": 1739 }))
            .expect("the saved settings")
    }

    fn spawn(source: &str, settings: Option<SettingsBag>) -> Box<dyn SurfaceRun> {
        support::spawn_with(source, settings).expect("a valid Luau run")
    }

    fn tick(run: &mut dyn SurfaceRun, number: u64) -> LentOutcome {
        support::tick(run, &support::snapshot(number))
    }

    fn failure_of(outcome: LentOutcome) -> (String, String) {
        match outcome {
            LentOutcome::Failed(failure) => (failure.code.to_string(), failure.message.to_string()),
            other => panic!("expected a failed tick, found {other:?}"),
        }
    }

    fn stop_logs(run: Box<dyn SurfaceRun>) -> Vec<String> {
        support::stop(run).logs
    }

    #[test]
    fn a_tick_error_in_one_run_is_one_ticks_failure_and_the_other_run_keeps_ticking() {
        let mut faulty = spawn(FAULTING, None);
        let mut counting = spawn(COUNTING, None);
        for number in 1..=2 {
            assert_eq!(tick(faulty.as_mut(), number), LentOutcome::Accepted);
            assert_eq!(tick(counting.as_mut(), number), LentOutcome::Accepted);
        }

        assert_eq!(
            tick(faulty.as_mut(), 3),
            LentOutcome::Accepted,
            "an ordinary tick error does not end the run"
        );
        let outcomes = faulty.drain_tick_outcomes();
        assert!(
            matches!(
                outcomes.last(),
                Some(TickOutcome::Error { tick: 3, message, .. }) if message.contains("boom in a")
            ),
            "tick 3 reports its own error: {outcomes:?}"
        );
        assert_eq!(
            tick(faulty.as_mut(), 4),
            LentOutcome::Accepted,
            "the run continues past its own tick error"
        );
        for number in 3..=5 {
            assert_eq!(
                tick(counting.as_mut(), number),
                LentOutcome::Accepted,
                "the other run keeps ticking"
            );
        }
        assert_eq!(stop_logs(counting), ["b\t5".to_owned()]);
        assert!(
            support::stop(faulty).hook_failure.is_none(),
            "the faulted run stops cleanly"
        );
    }

    #[test]
    fn a_runaway_tick_is_cut_by_the_deadline_and_the_other_run_continues() {
        let mut runaway = spawn(RUNAWAY, None);
        let mut counting = spawn(COUNTING, None);

        let (code, message) = failure_of(tick(runaway.as_mut(), 1));
        assert_eq!(code, "luau-watchdog", "{message}");
        for number in 1..=3 {
            assert_eq!(tick(counting.as_mut(), number), LentOutcome::Accepted);
        }
        assert_eq!(stop_logs(counting), ["b\t3".to_owned()]);
        assert!(
            support::stop(runaway).hook_failure.is_none(),
            "the cut run stops cleanly"
        );
    }

    #[test]
    fn a_memory_hog_is_refused_by_its_own_vm_and_the_other_run_continues() {
        let mut hog = spawn(MEMORY_HOG, None);
        let mut counting = spawn(COUNTING, None);

        let (code, message) = failure_of(tick(hog.as_mut(), 1));
        assert_eq!(code, "luau-memory", "{message}");
        assert_eq!(tick(counting.as_mut(), 1), LentOutcome::Accepted);
        assert_eq!(stop_logs(counting), ["b\t1".to_owned()]);
    }

    #[test]
    fn a_stopped_failed_run_leaves_the_next_run_with_clean_state() {
        let mut runaway = spawn(RUNAWAY, None);
        let (code, message) = failure_of(tick(runaway.as_mut(), 1));
        assert_eq!(code, "luau-watchdog", "{message}");
        assert!(support::stop(runaway).hook_failure.is_none());

        let mut next = spawn(COUNTING, None);
        assert_eq!(tick(next.as_mut(), 1), LentOutcome::Accepted);
        assert_eq!(
            stop_logs(next),
            ["b\t1".to_owned()],
            "a new run starts from its own state, not the failed run's"
        );
    }

    #[test]
    fn a_reloaded_script_runs_its_new_source_with_the_settings_it_saved() {
        let mut v1 = spawn(LOOTER_V1, Some(saved_settings()));
        for number in 1..=3 {
            assert_eq!(tick(v1.as_mut(), number), LentOutcome::Accepted);
        }
        assert_eq!(
            stop_logs(v1),
            ["v1\t3\tCook's Assistant".to_owned()],
            "v1 reads the saved quest"
        );

        let mut v2 = spawn(LOOTER_V2, Some(saved_settings()));
        for number in 1..=2 {
            assert_eq!(tick(v2.as_mut(), number), LentOutcome::Accepted);
        }
        assert_eq!(
            stop_logs(v2),
            ["v2\t2\tCook's Assistant\t1739".to_owned()],
            "v2 runs its new source with the same saved settings, from a fresh count"
        );
    }

    #[test]
    fn a_broken_reload_is_refused_and_the_next_reload_runs() {
        let refused =
            support::spawn_with("return { tick = function(api) end", Some(saved_settings()));
        assert!(
            refused.is_err(),
            "a source that does not parse is refused at load"
        );

        let mut next = spawn(COUNTING, Some(saved_settings()));
        assert_eq!(tick(next.as_mut(), 1), LentOutcome::Accepted);
        assert_eq!(stop_logs(next), ["b\t1".to_owned()]);
    }
}
