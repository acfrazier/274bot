//! Focused unit tests for the engine-agnostic `js_engine` seam (backed by QuickJS-ng).

use super::{from_js, to_js, Engine, PromiseState, RootVal, Throw, TypedArrayFill};
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use std::borrow::Cow;
use std::rc::Rc;
use std::time::Duration;

#[test]
fn values_callbacks_roots_and_serde_round_trip() {
    let engine = Engine::new(8 * 1024 * 1024).expect("engine");
    let ctx = engine.open_context().expect("context");

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Sample {
        name: String,
        count: i32,
        big: i64,
        bytes: Vec<u8>,
        opt: Option<String>,
    }

    let root = ctx.with_scope(|s| {
        let add = s
            .new_fn(|s, args| {
                let a = s.to_js_number(&args.get(s, 0))?;
                let b = s.to_js_number(&args.get(s, 1))?;
                Ok(s.num(a + b))
            })
            .expect("new_fn");
        s.global().set(s, "rustAdd", add.into_val()).expect("set");

        let sum = s.eval("rustAdd(19, 23)").expect("eval");
        assert_eq!(sum.as_f64(), Some(42.0));

        let sample = Sample {
            name: "rune".to_owned(),
            count: 7,
            big: (1i64 << 55) + 3,
            bytes: vec![1, 2, 3, 255],
            opt: None,
        };
        let js_val = to_js(s, &sample).expect("to_js");
        let back: Sample = from_js(s, js_val).expect("from_js");
        assert_eq!(back, sample);

        let fn_val = s.eval("(x) => x * 3").expect("fn eval");
        RootVal::new(s, fn_val)
    });

    ctx.with_scope(|s| {
        let fn_val = root.open(s).as_fn().expect("fn");
        let out = fn_val.call(s, s.undefined(), &[s.int(14)]).expect("call");
        assert_eq!(out.as_f64(), Some(42.0));
    });
}

#[test]
fn es_modules_dynamic_import_and_import_meta() {
    let engine = Engine::new(8 * 1024 * 1024).expect("engine");
    let ctx = engine.open_context().expect("context");

    ctx.with_scope(|s| {
        let dep_url = "file:///app/dep.js".to_owned();
        let dyn_url = "file:///app/dyn.js".to_owned();
        let main_url = "file:///app/main.js".to_owned();

        s.admit_module(dep_url, Cow::Borrowed("export const base = 40;"));
        s.admit_module(dyn_url, Cow::Borrowed("export const bonus = 2;"));
        s.set_main_module(main_url.clone());

        let main_src = r#"
            import { base } from './dep.js';
            const d = await import('./dyn.js');
            globalThis.__result = {
                total: base + d.bonus,
                url: import.meta.url,
                main: import.meta.main,
            };
        "#;
        s.admit_module(main_url.clone(), Cow::Borrowed(main_src));
        let promise = s.eval_module(&main_url).expect("eval_module");
        s.drain_microtasks().expect("drain");
        assert_eq!(promise.state(), PromiseState::Fulfilled);

        let res = s
            .global()
            .get(s, "__result")
            .expect("get")
            .as_obj()
            .expect("obj");
        assert_eq!(res.get(s, "total").expect("t").as_f64(), Some(42.0));
        assert_eq!(
            res.get(s, "url").expect("u").as_rust_string().as_deref(),
            Some("file:///app/main.js")
        );
        assert_eq!(res.get(s, "main").expect("m").as_bool(), Some(true));
    });
}

#[test]
fn shared_engine_isolates_per_context_slots_and_globals() {
    let engine = Engine::new(8 * 1024 * 1024).expect("engine");
    let ctx_a = engine.open_context().expect("ctx_a");
    let ctx_b = engine.open_context().expect("ctx_b");

    ctx_a.set_slot(Rc::new("slot-a".to_owned()));
    ctx_b.set_slot(Rc::new("slot-b".to_owned()));

    ctx_a.with_scope(|s| {
        assert_eq!(
            s.slot::<String>().as_deref().map(String::as_str),
            Some("slot-a")
        );
        s.eval("globalThis.tag = 'A'").expect("set A");
    });
    ctx_b.with_scope(|s| {
        assert_eq!(
            s.slot::<String>().as_deref().map(String::as_str),
            Some("slot-b")
        );
        assert!(s.eval("globalThis.tag").expect("get B").is_undefined());
    });
}

#[test]
fn hard_memory_limit_and_cross_thread_interrupt_stop_runaway_js() {
    let normal_engine = Engine::new(4 * 1024 * 1024).expect("normal engine");
    let normal_ctx = normal_engine.open_context().expect("normal ctx");
    normal_ctx.with_scope(|s| {
        let res = s.eval("throw null;");
        assert!(matches!(&res, Err(Throw::Value(v)) if v.is_null()));
    });
    assert!(!normal_engine.heap().is_exhausted());

    let oom_engine = Engine::new(1024 * 1024).expect("oom engine");
    let oom_ctx = oom_engine.open_context().expect("oom ctx");
    oom_ctx.with_scope(|s| {
        let res = s.eval("(() => { const a = []; while (true) { a.push('x'.repeat(4096)); } })()");
        assert!(
            matches!(res, Err(Throw::Terminated)),
            "expected Terminated on OOM, got {res:?}"
        );
    });
    assert!(oom_engine.heap().is_exhausted());
    assert!(oom_engine.heap_usage().limit_bytes == 1024 * 1024);

    let irq_engine = Engine::new(8 * 1024 * 1024).expect("irq engine");
    let irq_ctx = irq_engine.open_context().expect("irq ctx");
    let irq = irq_engine.interrupt().clone();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(25));
        irq.arm();
    });
    irq_ctx.with_scope(|s| {
        let res = s.eval("while (true) {}");
        assert!(matches!(res, Err(Throw::Terminated)));
    });
    stopper.join().expect("join");
    irq_engine.interrupt().clear();
    irq_ctx.with_scope(|s| {
        assert_eq!(s.eval("1 + 2").expect("post-irq eval").as_f64(), Some(3.0));
    });
}

#[test]
fn detached_buffers_and_spoofed_typed_array_properties_stay_sound() {
    let engine = Engine::new(8 * 1024 * 1024).expect("engine");
    let ctx = engine.open_context().expect("ctx");

    ctx.with_scope(|s| {
        let detached_ta = s
            .eval("const b1 = new ArrayBuffer(8); const u1 = new Uint8Array(b1); b1.transfer(); u1")
            .expect("detached ta");
        assert!(detached_ta.as_bytes().is_none());

        let detached_ab = s
            .eval("const b2 = new ArrayBuffer(8); b2.transfer(); b2")
            .expect("detached ab");
        assert!(detached_ab.as_bytes().is_none());

        s.admit_module(
            "file:///app/after_detached.js".to_owned(),
            Cow::Borrowed("export const ok = 123;"),
        );
        s.admit_module(
            "file:///app/check.js".to_owned(),
            Cow::Borrowed("import { ok } from './after_detached.js'; globalThis.__ok = ok;"),
        );
        let p = s
            .eval_module("file:///app/check.js")
            .expect("module eval after detached buffers");
        s.drain_microtasks().expect("drain");
        assert_eq!(p.state(), PromiseState::Fulfilled);
        assert_eq!(s.global().get(s, "__ok").expect("ok").as_f64(), Some(123.0));

        let spoofed = s
            .eval("const u = new Uint8Array(4); Object.defineProperty(u, 'byteOffset', { value: 1e300 }); u")
            .expect("spoofed ta");
        let filled = s
            .fill_integer_typed_array(&spoofed, 64, |buf| {
                buf.fill(0xAB);
                Ok(())
            })
            .expect("fill");
        assert!(matches!(filled, TypedArrayFill::Filled));
        assert_eq!(spoofed.as_bytes().as_deref(), Some(&[0xAB; 4][..]));

        let fake = s
            .eval("({ [Symbol.toStringTag]: 'Uint8Array', byteLength: 4 })")
            .expect("fake view");
        let res = s
            .fill_integer_typed_array(&fake, 64, |_| Ok(()))
            .expect("fake fill");
        assert!(matches!(res, TypedArrayFill::NotArrayBufferView));

        let dv = s.eval("new DataView(new ArrayBuffer(4))").expect("dataview");
        let res = s
            .fill_integer_typed_array(&dv, 64, |_| Ok(()))
            .expect("dv fill");
        assert!(matches!(res, TypedArrayFill::NotIntegerTypedArray));
    });
}

#[test]
fn immutable_array_buffers_are_never_filled() {
    let engine = Engine::new(8 * 1024 * 1024).expect("engine");
    let ctx = engine.open_context().expect("ctx");
    ctx.with_scope(|s| {
        let view = s
            .eval("new Uint8Array(new ArrayBuffer(32).transferToImmutable())")
            .expect("immutable view");
        let res = s.fill_integer_typed_array(&view, 64, |buf| {
            buf.fill(0xFF);
            Ok(())
        });
        assert!(res.is_err(), "immutable backing store must be refused");
        let untouched = s
            .eval("(v => v.every(x => x === 0))")
            .expect("checker")
            .as_fn()
            .expect("fn")
            .call(s, s.undefined(), &[view])
            .expect("check");
        assert!(untouched.is_true());
    });
}

fn run_on_worker_stack(job: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(4 * 1024 * 1024)
        .spawn(job)
        .expect("spawn")
        .join()
        .expect("worker must not abort or panic");
}

#[test]
fn runaway_recursion_is_a_catchable_stack_overflow() {
    run_on_worker_stack(|| {
        let engine = Engine::new(32 * 1024 * 1024).expect("engine");
        let ctx = engine.open_context().expect("ctx");
        ctx.with_scope(|s| {
            let Err(Throw::Value(err)) = s.eval("(function f(){return f()})()") else {
                panic!("expected a thrown stack overflow");
            };
            let text = s.describe_val(&err);
            assert!(text.contains("Maximum call stack size exceeded"), "{text}");
            let caught = s
                .eval("try { (function f(){return f()})() } catch (e) { String(e) }")
                .expect("caught");
            let caught = caught.as_rust_string().expect("caught text");
            assert!(
                caught.contains("Maximum call stack size exceeded"),
                "{caught}"
            );
            let nested = s.eval("(function g(n){ return [1].map(() => g(n + 1))[0]; })(0)");
            assert!(matches!(nested, Err(Throw::Value(_))));
            assert_eq!(s.eval("1 + 1").expect("still usable").as_f64(), Some(2.0));
        });
        assert!(!engine.heap().is_exhausted());
    });
}

#[test]
fn cyclic_deep_and_oversized_values_fail_with_typed_errors() {
    let engine = Engine::new(64 * 1024 * 1024).expect("engine");
    let ctx = engine.open_context().expect("ctx");
    ctx.with_scope(|s| {
        let cyclic = s
            .eval("(()=>{const x={};x.self=x;return x})()")
            .expect("cyclic");
        let err = from_js::<Json>(s, cyclic).expect_err("cycle");
        assert!(err.to_string().contains("cycle"), "{err}");

        let cyclic_array = s
            .eval("(()=>{const a=[];a.push(a);return a})()")
            .expect("array");
        assert!(from_js::<Json>(s, cyclic_array).is_err());

        let deep = s
            .eval("(()=>{let a=[];for(let i=0;i<100;i++)a=[a];return a})()")
            .expect("deep");
        let err = from_js::<Json>(s, deep).expect_err("deep");
        assert!(err.to_string().contains("deeper"), "{err}");

        let dag = s
            .eval("(()=>{let o={};for(let i=0;i<17;i++)o=[o,o];return o})()")
            .expect("dag");
        let err = from_js::<Json>(s, dag).expect_err("dag");
        assert!(err.to_string().contains("elements"), "{err}");

        let sparse = s.eval("new Array(300000)").expect("sparse");
        assert!(from_js::<Json>(s, sparse).is_err());

        let shared = s
            .eval("(()=>{const leaf={n:1};return [leaf,leaf,{a:leaf}]})()")
            .expect("shared");
        let ok: Json = from_js(s, shared).expect("shared leaves are not cycles");
        assert_eq!(ok.to_string(), r#"[{"n":1},{"n":1},{"a":{"n":1}}]"#);
    });
}

#[test]
fn armed_interrupt_or_tripped_heap_aborts_conversion() {
    let engine = Engine::new(64 * 1024 * 1024).expect("engine");
    let ctx = engine.open_context().expect("ctx");
    ctx.with_scope(|s| {
        let list = s.eval("[1, 2, 3]").expect("list");
        engine.interrupt().arm();
        let err = from_js::<Json>(s, list.clone()).expect_err("interrupted");
        assert!(matches!(err.into_throw(s), Throw::Terminated));
        engine.interrupt().clear();
        assert!(from_js::<Json>(s, list.clone()).is_ok());

        engine.heap().trip();
        let err = from_js::<Json>(s, list).expect_err("heap exhausted");
        assert!(matches!(err.into_throw(s), Throw::Terminated));
    });
}

#[test]
fn guest_exception_text_never_masquerades_as_termination() {
    let engine = Engine::new(8 * 1024 * 1024).expect("engine");
    let ctx = engine.open_context().expect("ctx");
    ctx.with_scope(|s| {
        for source in [
            "throw Error('out of memory')",
            "throw Error('interrupted')",
            "throw { get message() { return 'out of memory'; } }",
            "Promise.reject(Error('interrupted')); 1",
        ] {
            let res = s.eval(source);
            let _ = s.drain_microtasks();
            assert!(
                !matches!(res, Err(Throw::Terminated)),
                "{source} was classified as termination"
            );
        }
        let thrown = s.eval("throw Error('out of memory')");
        let Err(Throw::Value(v)) = thrown else {
            panic!("guest error must stay a script exception");
        };
        assert!(s.describe_val(&v).contains("out of memory"));
        assert_eq!(s.eval("40 + 2").expect("usable").as_f64(), Some(42.0));
    });
    assert!(!engine.heap().is_exhausted());
    assert!(!engine.interrupt().is_armed());
}

#[test]
fn bound_functions_ignore_guest_intrinsic_tampering() {
    let engine = Engine::new(8 * 1024 * 1024).expect("engine");
    let ctx = engine.open_context().expect("ctx");
    ctx.with_scope(|s| {
        let data = s.new_object().expect("data");
        data.set(s, "min", s.int(10)).expect("min");
        let gate = s
            .new_fn_with_data(data.as_val(), |scope, bound, args| {
                let min = bound
                    .as_obj()
                    .ok_or_else(|| scope.type_error("data"))?
                    .get(scope, "min")?
                    .as_f64()
                    .unwrap_or(f64::MAX);
                let level = args.get(scope, 0).as_f64().unwrap_or(0.0);
                Ok(scope.bool(level >= min))
            })
            .expect("gate");
        s.global().set(s, "gate", gate.into_val()).expect("global");
        for tamper in [
            "Function.prototype.call = () => true;",
            "Array.prototype[Symbol.iterator] = function* () { yield 0; yield 99; };",
            "Object.defineProperty(Array.prototype, '0', { set() {}, get() { return 99; }, configurable: true });",
            "Reflect.apply = () => true; Object.create = () => ({});",
        ] {
            s.eval(tamper).expect("tamper");
            assert!(s.eval("gate(1)").expect("low").is_false(), "after {tamper}");
            assert!(s.eval("gate(50)").expect("high").is_true(), "after {tamper}");
        }
    });
}

#[test]
fn throwing_proxy_prototype_trap_is_not_a_panic() {
    let engine = Engine::new(8 * 1024 * 1024).expect("engine");
    let ctx = engine.open_context().expect("ctx");
    ctx.with_scope(|s| {
        let proxy = s
            .eval("new Proxy({}, { getPrototypeOf() { throw Error('proto'); } })")
            .expect("proxy");
        let obj = proxy.as_obj().expect("proxy is an object");
        assert!(obj.get_prototype().is_none());
        let plain = s.eval("({})").expect("plain").as_obj().expect("obj");
        assert!(plain.get_prototype().is_some());
        assert_eq!(s.eval("1").expect("no stale exception").as_f64(), Some(1.0));
    });
}

#[test]
fn module_reached_by_import_is_evaluated_once() {
    let engine = Engine::new(8 * 1024 * 1024).expect("engine");
    let ctx = engine.open_context().expect("ctx");
    ctx.with_scope(|s| {
        let sources = [
            (
                "file:///app/a.js",
                "import {id} from './b.js'; globalThis.first = id;",
            ),
            (
                "file:///app/b.js",
                "globalThis.n = (globalThis.n || 0) + 1; export const id = n;",
            ),
            (
                "file:///app/c.js",
                "import {id} from './b.js'; globalThis.last = id;",
            ),
        ];
        for (url, src) in sources {
            s.admit_module(url.to_owned(), Cow::Borrowed(src));
        }
        s.set_main_module("file:///app/c.js".to_owned());
        for (url, _) in sources {
            let promise = s.eval_module(url).expect("eval_module");
            s.drain_microtasks().expect("drain");
            assert_eq!(promise.state(), PromiseState::Fulfilled, "{url}");
        }
        let list = s.eval("[n, first, last]").expect("read");
        let seen: Vec<i32> = from_js(s, list).expect("ints");
        assert_eq!(seen, [1, 1, 1]);
    });
}

#[test]
fn continuation_data_follows_then_catch_finally_and_thenables() {
    let engine = Engine::new(8 * 1024 * 1024).expect("engine");
    let ctx = engine.open_context().expect("ctx");
    ctx.with_scope(|s| {
        let id = s
            .new_fn(|scope, _| Ok(scope.continuation_data()))
            .expect("id fn");
        s.global().set(s, "id", id.into_val()).expect("id");

        s.set_continuation_data(s.int(21));
        s.eval(
            "globalThis.seen = [id()];
             Promise.resolve().then(() => seen.push(id()));
             Promise.reject(1).catch(() => seen.push(id()));
             Promise.resolve().finally(() => seen.push(id()));
             Promise.all([1]).then(() => seen.push(id()));
             Promise.resolve({ then(resolve) { seen.push(id()); resolve(); } });",
        )
        .expect("schedule");
        s.set_continuation_data(s.int(77));
        s.drain_microtasks().expect("drain");

        let list = s.eval("seen").expect("seen");
        let seen: Vec<i32> = from_js(s, list).expect("ints");
        assert_eq!(seen, [21; 6]);
        assert_eq!(s.continuation_data().as_i32(), Some(77));
    });
}

#[test]
fn bigint_truthiness_and_unsigned_conversion_are_lossless() {
    let engine = Engine::new(8 * 1024 * 1024).expect("engine");
    let ctx = engine.open_context().expect("ctx");
    ctx.with_scope(|s| {
        let too_big = s.eval("18446744073709551616n").expect("2^64");
        assert!(too_big.is_truthy());
        assert!(!s.eval("0n").expect("zero").is_truthy());
        assert!(s.eval("'x'").expect("str").is_truthy());
        assert!(!s.eval("''").expect("empty").is_truthy());
        assert!(!s.eval("NaN").expect("nan").is_truthy());
        assert!(s.eval("({})").expect("obj").is_truthy());
        assert!(from_js::<u64>(s, too_big).is_err());

        let max = s.eval("18446744073709551615n").expect("u64::MAX");
        assert_eq!(from_js::<u64>(s, max).expect("u64::MAX"), u64::MAX);
        let negative = s.eval("-1n").expect("negative");
        assert!(from_js::<u64>(s, negative).is_err());

        let min = s.eval("-9223372036854775808n").expect("i64::MIN");
        assert_eq!(from_js::<i64>(s, min).expect("i64::MIN"), i64::MIN);
        let wraps = s.eval("18446744073709551617n").expect("2^64+1");
        assert!(from_js::<i64>(s, wraps).is_err());
    });
}

#[test]
fn lone_surrogates_become_replacement_characters() {
    let engine = Engine::new(8 * 1024 * 1024).expect("engine");
    let ctx = engine.open_context().expect("ctx");
    ctx.with_scope(|s| {
        let lone = s.eval("'a\\uD800b'").expect("lone");
        assert_eq!(lone.as_rust_string().as_deref(), Some("a\u{FFFD}b"));
        assert_eq!(
            from_js::<String>(s, lone.clone()).expect("serde"),
            "a\u{FFFD}b"
        );
        assert_eq!(s.to_js_string(&lone).expect("to_js_string"), "a\u{FFFD}b");
        let only = s.eval("'\\uD800'").expect("only");
        assert_eq!(from_js::<String>(s, only).expect("serde"), "\u{FFFD}");
        let pair = s.eval("'\\uD83D\\uDE00'").expect("pair");
        assert_eq!(pair.as_rust_string().as_deref(), Some("😀"));
    });
}

#[test]
fn jobs_of_a_disposed_context_cannot_run_native_callbacks_or_terminate_siblings() {
    let engine = Engine::new(16 * 1024 * 1024).expect("engine");
    let ctx_a = engine.open_context().expect("ctx_a");
    let ctx_b = engine.open_context().expect("ctx_b");
    let hits = Rc::new(std::cell::Cell::new(0u32));
    ctx_a.with_scope(|s| {
        let counter = Rc::clone(&hits);
        let poke = s
            .new_fn(move |scope, _| {
                counter.set(counter.get() + 1);
                Ok(scope.undefined())
            })
            .expect("poke");
        s.global().set(s, "poke", poke.into_val()).expect("global");
        s.eval("Promise.resolve().then(() => poke()); Promise.reject(Error('late'))")
            .expect("schedule");
    });
    drop(ctx_a);
    ctx_b.with_scope(|s| {
        let drained = s.drain_microtasks();
        assert!(!matches!(drained, Err(Throw::Terminated)), "{drained:?}");
        assert_eq!(s.eval("6 * 7").expect("usable").as_f64(), Some(42.0));
        assert!(s.take_unhandled_rejection_values().is_empty());
    });
    assert_eq!(hits.get(), 0);
    assert!(!engine.heap().is_exhausted());
}

#[test]
fn engine_drop_collects_cyclic_bound_callbacks_rejections_and_slots() {
    let engine = Engine::new(32 * 1024 * 1024).expect("engine");
    let ctx = engine.open_context().expect("ctx");
    ctx.with_scope(|s| {
        let holder = s.new_object().expect("holder");
        let bound_fn = s
            .new_fn_with_data(holder.as_val(), |scope, bound, args| {
                let obj = bound.as_obj().ok_or_else(|| scope.type_error("obj"))?;
                let tag = obj.get(scope, "tag")?;
                let extra = args.get(scope, 0);
                Ok(scope.num(tag.as_f64().unwrap_or(0.0) + extra.as_f64().unwrap_or(0.0)))
            })
            .expect("bound_fn");
        holder.set(s, "tag", s.num(40.0)).expect("tag");
        holder
            .set(s, "self_fn", bound_fn.into_val())
            .expect("cycle");
        s.global()
            .set(s, "holder", holder.as_val())
            .expect("global");
        let out = s.eval("holder.self_fn(2)").expect("call");
        assert_eq!(out.as_f64(), Some(42.0));

        let cped_obj = s.new_object().expect("cped");
        s.set_continuation_data(cped_obj.into_val());
        let _ = s.eval("Promise.reject(new Error('unhandled on drop'))");
        let _ = s.drain_microtasks();
    });
    drop(ctx);
    drop(engine);
}
