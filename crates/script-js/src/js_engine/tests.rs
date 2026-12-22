//! Focused unit tests for the engine-agnostic `js_engine` seam (backed by QuickJS-ng).

use super::{from_js, to_js, Engine, PromiseState, RootVal, Throw};
use serde::{Deserialize, Serialize};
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
        let promise = s.eval_module(&main_url, main_src).expect("eval_module");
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
    // 0. `throw null;` is a normal JS value throw, never misclassified as OOM
    let normal_engine = Engine::new(4 * 1024 * 1024).expect("normal engine");
    let normal_ctx = normal_engine.open_context().expect("normal ctx");
    normal_ctx.with_scope(|s| {
        let res = s.eval("throw null;");
        assert!(matches!(&res, Err(Throw::Value(v)) if v.is_null()));
    });
    assert!(!normal_engine.heap().is_exhausted());

    // 1. Hard memory ceiling trips HeapLatch even when OOM unwinds a local IIFE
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

    // 2. Cross-thread interrupt terminates infinite loop promptly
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
        // Detached Uint8Array and detached ArrayBuffer must not leave stale exceptions
        // that poison subsequent module imports.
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
        let p = s
            .eval_module(
                "file:///app/check.js",
                "import { ok } from './after_detached.js'; globalThis.__ok = ok;",
            )
            .expect("module eval after detached buffers");
        s.drain_microtasks().expect("drain");
        assert_eq!(p.state(), PromiseState::Fulfilled);
        assert_eq!(s.global().get(s, "__ok").expect("ok").as_f64(), Some(123.0));

        // Spoofed byteOffset / Symbol.toStringTag must not overflow or spoof view checks.
        let spoofed = s
            .eval("const u = new Uint8Array(4); Object.defineProperty(u, 'byteOffset', { value: 1e300 }); u")
            .expect("spoofed ta");
        let filled = s
            .fill_integer_typed_array(&spoofed, 64, |buf| {
                buf.fill(0xAB);
                Ok(())
            })
            .expect("fill");
        assert!(matches!(filled, super::TypedArrayFill::Filled));
        assert_eq!(spoofed.as_bytes().as_deref(), Some(&[0xAB; 4][..]));

        let fake = s
            .eval("({ [Symbol.toStringTag]: 'Uint8Array', byteLength: 4 })")
            .expect("fake view");
        let res = s
            .fill_integer_typed_array(&fake, 64, |_| Ok(()))
            .expect("fake fill");
        assert!(matches!(res, super::TypedArrayFill::NotArrayBufferView));

        let dv = s.eval("new DataView(new ArrayBuffer(4))").expect("dataview");
        let res = s
            .fill_integer_typed_array(&dv, 64, |_| Ok(()))
            .expect("dv fill");
        assert!(matches!(res, super::TypedArrayFill::NotIntegerTypedArray));
    });
}
