use script_js::{JsContextSlot, LoadIsolate, LoadShape, SharedJsPool, SlotError, TestCard};
use serde_json::{json, Value};
use std::sync::Arc;

fn pool() -> SharedJsPool {
    SharedJsPool::new(Some(64 * 1024 * 1024)).expect("open pool")
}

fn wired(pool: &SharedJsPool) -> JsContextSlot {
    let card = TestCard::prepare(
        "export default class Probe extends LoopingBot { loop() {} }",
        LoadShape::CompatClass,
        vec![],
        None,
        Arc::new(api::named_banks::NamedBankFacts::empty()),
    )
    .expect("prepare card");
    pool.load_test_card(&card).expect("wire card")
}

fn eval(slot: &mut JsContextSlot, source: &str) -> Value {
    slot.eval(source)
        .unwrap_or_else(|error| panic!("{source}: {error}"))
}

#[test]
fn retained_collection_predicates_work_and_their_cycles_are_collectible() {
    let pool = pool();
    let mut slot = wired(&pool);
    let result = eval(
        &mut slot,
        r#"(() => {
            const mark = {valueOf() {return 0}};
            const pattern = /hello/;
            const {filter, some} = Array.prototype;
            try {
                Array.prototype.filter = f => { mark.filter = f; return [] };
                Array.prototype.some = f => { pattern.some = f; return false };
                __rs2b0t_game_messages(2, mark);
                __rs2b0t_game_messages(3, mark, pattern);
            } finally {
                Array.prototype.filter = filter;
                Array.prototype.some = some;
            }
            const p = globalThis.predicates = {mark, pattern};
            __rs2b0t_pack_rules(1, {filter(f) {p.pack = f; return []}}, []);
            const tile = {x:1, z:2, level:0};
            __rs2b0t_gathering_locations(6, 'Auto', tile, {filter(f) {p.local = f; return []}});
            __rs2b0t_gathering_locations(6, 'test', tile, {find(f) {p.named = f; return null}});
            __rs2b0t_find_cook_location({find(f) {p.cook = f; return null}}, 'test');
            __rs2b0t_flax_pocket(1, '', '', 1, 2, 0, {
                query() {return this}, name() {return this}, action() {return this},
                where(f) {p.flax = f; return this}, nearest() {return 1}
            });
            return [mark.filter({seq:1}), pattern.some({seq:1, text:'hello'}),
                p.pack({name:'Fish'}), p.local({spot:tile}), p.named({name:'Test'}),
                p.cook({name:'Test'}), p.flax({tile:() => tile})];
        })()"#,
    );
    assert_eq!(result, json!([true, true, false, true, true, true, true]));
    let before = pool.collect().used_heap_size;
    drop(slot);
    assert!(pool.collect().used_heap_size < before / 2);
}

const FAIL_MACHINE: &str = r#"
    globalThis.failed = __rs2b0t_machine_start('arm_autocast_task', {operation:'validate'}, {
        enabled() {throw new Error('kept')}
    });
    JSON.parse(__rs2b0t_test_machine_host()).settled[0].kind
"#;

#[test]
fn terminal_drop_releases_untaken_exceptions_and_pending_machine_promises() {
    let pool = pool();
    let mut slot = wired(&pool);
    assert_eq!(eval(&mut slot, FAIL_MACHINE), "failed");
    assert_eq!(
        eval(
            &mut slot,
            r#"__rs2b0t_machine_start('bank_magic', {op:'bank_truly_out_of', names:['Fish']}, {
                waitReady: () => new Promise(() => {})
            });
            JSON.parse(__rs2b0t_test_machine_host()).rows[0].pending"#,
        ),
        true
    );
    let before = pool.collect().used_heap_size;
    drop(slot);
    assert!(pool.collect().used_heap_size < before / 2);
}

const TICK: &str = "__rs2b0t_native_event_batch_dispatch([{type:'tick'}]); hits";

#[test]
fn sibling_dispatch_take_and_drop_cannot_touch_another_slots_roots() {
    let pool = pool();
    let mut a = wired(&pool);
    let mut b = wired(&pool);
    for slot in [&mut a, &mut b] {
        eval(
            slot,
            "globalThis.hits = 0; __rs2b0t_native_event_on('tick', () => ++hits)",
        );
    }
    assert_eq!(eval(&mut a, FAIL_MACHINE), "failed");
    assert_eq!(eval(&mut b, TICK), 1);
    assert_eq!(eval(&mut a, "hits"), 0);
    assert_eq!(
        eval(&mut b, "__rs2b0t_machine_take(1)?.error?.message ?? null"),
        Value::Null
    );
    assert_eq!(eval(&mut b, FAIL_MACHINE), "failed");
    drop(b);
    assert_eq!(eval(&mut a, TICK), 1);
    assert_eq!(
        eval(&mut a, "__rs2b0t_machine_take(failed.handle).error.message"),
        "kept"
    );
}

#[test]
fn failed_turn_cannot_retain_retired_listeners_or_rejections() {
    let pool = pool();
    let mut b = wired(&pool);
    let baseline = pool.collect().used_heap_size;
    let mut a = wired(&pool);
    let failure = a.eval(
        r#"Promise.resolve().then(() => __rs2b0t_native_event_on('tick', () => {}));
           Promise.resolve().then(() => {throw new ArrayBuffer(1024 * 1024)});
           throw Error('failed turn')"#,
    );
    assert!(matches!(failure, Err(SlotError::Script(message)) if message.contains("failed turn")));
    drop(a);
    b.checkpoint().expect("unaffected sibling");
    assert!(pool.collect().used_heap_size < baseline + 256 * 1024);
}

#[test]
fn jobs_scheduled_by_result_getters_cannot_reenter_a_retired_context() {
    let pool = pool();
    let mut b = wired(&pool);
    let baseline = pool.collect().used_heap_size;
    let mut a = wired(&pool);
    assert!(matches!(
        a.eval(
            r#"({get value() {
                Promise.resolve().then(() => __rs2b0t_native_event_on('tick', () => {}));
                Promise.resolve().then(() => {throw new ArrayBuffer(1024 * 1024)});
                return 7;
            }})"#,
        ),
        Err(SlotError::Script(_))
    ));
    drop(a);
    b.checkpoint()
        .expect("retired jobs must not terminate a sibling");
    assert!(pool.collect().used_heap_size < baseline + 256 * 1024);
}

#[test]
fn native_output_arrays_bypass_inherited_setters() {
    let pool = pool();
    let mut slot = wired(&pool);
    let result = eval(
        &mut slot,
        r#"(() => {
            const messages = __rs2b0t_game_messages, registry = __rs2b0t_script_registry;
            messages(0, 'hello');
            registry('register', {name:'first'});
            let hits = 0;
            Object.defineProperty(Array.prototype, '0', {configurable:true, set() {
                ++hits;
                messages(6);
                registry('register', {name:'reentrant'});
            }});
            try {
                const rows = messages(2, 0), list = registry('list');
                return [rows[0].text, list.some(x => x.name === 'first'), hits];
            } finally { delete Array.prototype[0] }
        })()"#,
    );
    assert_eq!(result, json!(["hello", true, 0]));
}

#[test]
fn death_latches_do_not_keep_unreachable_tasks_alive() {
    let pool = pool();
    let mut slot = wired(&pool);
    let before = pool.collect().used_heap_size;
    let due = eval(
        &mut slot,
        r#"(() => {
            let due = 0;
            for (let i = 0; i < 256; ++i) {
                const task = Object.freeze({data:new ArrayBuffer(4096)});
                if (__rs2b0t_death_recovery_validate(task, {})) ++due;
                if (__rs2b0t_death_recovery_validate(task, {})) ++due;
            }
            return due;
        })()"#,
    );
    assert_eq!(due, 0);
    assert!(pool.collect().used_heap_size < before + 256 * 1024);
}

#[test]
fn zero_arity_factory_keeps_its_original_instance_at_start() {
    let source = r#"
        let created = 0;
        export default defineBot({name: 'Counter', create() {
            return {id: ++created, onStart() {globalThis.started = this.id}, loop() {}};
        }});
    "#;
    let iso = LoadIsolate::spawn(source.into(), LoadShape::CompatDefineBot, vec![])
        .expect("create counter");
    iso.on_game_tick(1);
    let result = iso.probe("[__rs_bot.id, started]");
    iso.join();
    assert_eq!(result.expect("original counter"), json!([1, 1]));
}

#[test]
fn create_receives_the_posted_settings_before_start_and_loop() {
    let source = r#"
        import { SettingsBag } from '../../runtime/Settings.js';
        export default defineBot({name: 'Dragons', create(settings) {
            if (!(settings instanceof SettingsBag)) throw Error('missing SettingsBag');
            const site = settings.str('site', 'taverley');
            return {
                site,
                onStart() {globalThis.started = this.site},
                loop() {globalThis.looped = this.site}
            };
        }});
    "#;
    let iso = LoadIsolate::spawn(source.into(), LoadShape::CompatDefineBot, vec![])
        .expect("create at module load");
    assert_eq!(iso.probe("__rs_bot.site").expect("initial bot"), "taverley");
    let mut settings = serde_json::Map::new();
    settings.insert("site".into(), json!("wilderness-green"));
    iso.post_settings_bag(&settings);
    iso.on_game_tick(1);
    let result = iso.probe("[__rs_bot.site, started, looped]");
    iso.join();
    assert_eq!(
        result.expect("started bot"),
        json!(["wilderness-green", "wilderness-green", "wilderness-green"])
    );
}

#[test]
fn default_param_create_receives_posted_settings() {
    let source = r#"
        export default defineBot({name: 'DefaultParam', create(settings = null) {
            const site = settings ? settings.str('site', 'fallback') : 'fallback';
            return {
                site,
                onStart() {globalThis.started = this.site},
                loop() {globalThis.looped = this.site}
            };
        }});
    "#;
    let iso = LoadIsolate::spawn(source.into(), LoadShape::CompatDefineBot, vec![])
        .expect("create with default param");
    let mut settings = serde_json::Map::new();
    settings.insert("site".into(), json!("custom-site"));
    iso.post_settings_bag(&settings);
    iso.on_game_tick(1);
    let result = iso.probe("[__rs_bot.site, started, looped]");
    iso.join();
    assert_eq!(
        result.expect("default param settings"),
        json!(["custom-site", "custom-site", "custom-site"])
    );
}

#[test]
fn from_js_heap_exhaustion_returns_heap_exhausted_and_caps_copied_bytes() {
    let pool = SharedJsPool::new(Some(4 * 1024 * 1024)).expect("4 MiB pool");
    let mut slot = pool.open().expect("slot");
    let err = slot
        .eval("({ get a() { globalThis.hog = new ArrayBuffer(5 * 1024 * 1024); return 1; } })")
        .expect_err("heap exhaustion during from_js");
    assert!(
        matches!(err, SlotError::HeapExhausted),
        "expected HeapExhausted, got {err:?}"
    );
    drop(slot);
    drop(pool);

    let big_pool = SharedJsPool::new(Some(64 * 1024 * 1024)).expect("64 MiB pool");
    let mut big_slot = big_pool.open().expect("big slot");
    let amp = big_slot
        .eval("(() => { const s = 'a'.repeat(1024 * 1024); return Array(32).fill(s); })()")
        .expect_err("byte cap rejects 32 MiB Rust amplification");
    assert!(
        amp.to_string().contains("conversion limit"),
        "expected conversion limit error, got {amp:?}"
    );
}

#[test]
fn getter_scheduled_microtasks_drain_before_slot_exit() {
    let pool = SharedJsPool::new(Some(32 * 1024 * 1024)).expect("pool");
    let mut a = pool.open().expect("slot a");
    let mut b = pool.open().expect("slot b");
    a.eval("globalThis.ran = 0; 1").expect("init");
    let out = a
        .eval("({ get v() { Promise.resolve().then(() => { globalThis.ran += 1; }); return 1; } })")
        .expect("getter eval");
    assert_eq!(out, json!({"v": 1}));
    assert_eq!(a.eval("globalThis.ran").expect("ran after eval"), json!(1));
    b.checkpoint().expect("b checkpoint clean");
    assert_eq!(
        a.eval("globalThis.ran").expect("ran unchanged by b"),
        json!(1)
    );
}
