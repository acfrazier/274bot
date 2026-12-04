//! A script's own stop retires its run as rs2b0t's `ScriptRunner.stop` does
//! (`ScriptRunner.ts:275-294`): the run reads `stopping`, its waits reject, its
//! `finally` blocks run, and the native operations they start reach the host
//! before the isolate tears down. A fail-closed ending keeps its immediate
//! teardown and forwards nothing of the tick that reached it.

pub mod common;

use api::identity::ExecutionId;
use api::script_contract::ChildOrigin;
use api::selected::RunKey;
use script::bank::request::BankSeatOperation;
use script::native::request::NativeKind;
use script::native::seat::{SeatEntry, SeatResult, SeatTerminal};
use script::native::seat_rows::{SeatLiveDetails, SeatPageInput, SeatResultValue, SeatStartArgs};
use script::native::snapshot_source::NativeFactsInput;
use script::native::NativePhase;
use script::surface::{RuntimeRunState, ScriptRuntimeContext, ScriptStopReceipt};
use script_js::wire::IsolateBuf;
use script_js::{LoadIsolate, LoadShape};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A loop parked in `try` whose `finally` closes the bank, then waits once more.
const FINALLY_CLOSES_THE_BANK: &str = r#"
import { Bank } from '../../api/bank/Bank.js';
import { Execution } from '../../api/execution/Execution.js';
import { ScriptRunner } from '../../runtime/ScriptRunner.js';
export default class T extends LoopingBot {
    onStart() {
        globalThis.__loops = 0;
        globalThis.__stop = () => ScriptRunner.stop('clean stop proof');
    }
    async loop() {
        globalThis.__loops += 1;
        try {
            await Execution.delayTicks(1000);
        } finally {
            globalThis.__closed = await Bank.close();
            globalThis.__late = await Execution.delayTicks(1).then(
                () => 'resolved',
                (error) => error.name,
            );
        }
    }
    onStop() { this.log('ON_STOP'); }
}
"#;

/// A statement that allocates until the isolate's heap cap ends the script.
const FILL_THE_HEAP: &str =
    "{ const held = []; for (;;) held.push(new Array(100000).fill(held.length)); }";

/// Post tick `tick` with one native seat page, as the host does on a game tick.
fn post_tick(
    iso: &LoadIsolate,
    buffer: &mut IsolateBuf,
    tick: u64,
    page: (&[SeatEntry], &[SeatResult], &[SeatLiveDetails<'_>]),
    values: &[SeatResultValue<'_>],
) {
    let (live, results, details) = page;
    let mut snapshot = common::ingame_snapshot();
    snapshot.tick = tick;
    let page = SeatPageInput::new(live, results, details, 0)
        .expect("valid native seat page")
        .with_result_values(values)
        .expect("valid native seat result values");
    let bytes = buffer.encode_snapshot_with_native(
        &snapshot,
        NativeFactsInput {
            seat_page: Some(page),
            ..Default::default()
        },
    );
    iso.post_snapshot(bytes);
    iso.on_game_tick(tick);
}

fn wait_for_stop_receipt(iso: &LoadIsolate) -> Option<ScriptStopReceipt> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while iso.script_stop_receipt().is_none() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    iso.script_stop_receipt()
}

#[test]
fn a_clean_stop_runs_finally_and_retires_after_the_host_closed_the_bank() {
    let execution = ExecutionId::first(RunKey {
        slot: 4,
        run: 9,
        session: 1,
    });
    let iso = LoadIsolate::spawn_with_execution(
        FINALLY_CLOSES_THE_BANK.to_owned(),
        LoadShape::CompatClass,
        vec![],
        execution,
    )
    .expect("compat isolate with a native execution starts");
    let context = Arc::new(ScriptRuntimeContext::new(9));
    context.set_state(RuntimeRunState::Running);
    iso.bind_runtime_context(context);
    let mut buffer = IsolateBuf::new();
    let idle = (&[][..], &[][..], &[][..]);

    post_tick(&iso, &mut buffer, 1, idle, &[]);
    assert_eq!(
        iso.probe("__loops").expect("first loop"),
        json!(1),
        "tick 1 parks the loop in its try block"
    );
    let _ = iso.drain_seat_batches();

    iso.probe("__stop()").expect("ScriptRunner.stop");
    assert_eq!(
        iso.probe("globalThis.__rs2b0t_script_runtime('state')")
            .expect("runtime state"),
        json!("stopping"),
        "the run reads stopping as soon as the script asked"
    );

    post_tick(&iso, &mut buffer, 2, idle, &[]);
    assert_eq!(
        iso.probe("[globalThis.__closed ?? null, __loops]")
            .expect("finally entered"),
        json!([null, 1]),
        "the stop rejected the try's wait, so finally runs, and no loop starts again"
    );
    let starts: Vec<_> = iso
        .drain_seat_batches()
        .into_iter()
        .flat_map(|batch| batch.batch.starts)
        .collect();
    assert_eq!(
        starts.len(),
        1,
        "finally's Bank.close starts one native seat"
    );
    let close = &starts[0];
    assert_eq!(close.kind, NativeKind::BankPlan);
    assert!(
        matches!(&close.args, SeatStartArgs::Bank(args) if args.operation() == BankSeatOperation::Close),
        "the native start is the bank close: {:?}",
        close.args
    );
    assert_eq!(
        iso.script_stop_receipt(),
        None,
        "the run does not retire while the close it started is pending"
    );

    let live = [SeatEntry {
        id: close.id,
        parent: None,
        kind: NativeKind::BankPlan,
        origin: ChildOrigin::Started,
        depth: 1,
        decisions_consumed: 0,
        prompt: None,
    }];
    let details = [SeatLiveDetails {
        id: close.id,
        phase: NativePhase::Working,
        prompt: None,
    }];
    post_tick(&iso, &mut buffer, 3, (&live, &[], &details), &[]);
    assert_eq!(
        iso.probe("globalThis.__closed ?? null")
            .expect("close pending"),
        Value::Null
    );
    assert_eq!(iso.script_stop_receipt(), None);

    let terminal = [SeatResult {
        id: close.id,
        seq: 1,
        outcome: SeatTerminal::Done,
        prior_parent: None,
        session: Some(close.id),
        authority_revoked: false,
    }];
    let closed = script::channel::encode(&Value::Bool(true)).expect("encoded close result");
    let values = [SeatResultValue {
        id: close.id,
        value: &closed,
    }];
    post_tick(&iso, &mut buffer, 4, (&[], &terminal, &[]), &values);
    assert_eq!(
        iso.probe("[__closed, __late, __loops]")
            .expect("finally finished"),
        json!([true, "ScriptAborted", 1]),
        "the close completed, and a new wait in the stopping run rejects at once"
    );
    assert_eq!(
        iso.script_stop_receipt(),
        None,
        "the settled loop's last output gets a tick boundary before teardown"
    );

    post_tick(&iso, &mut buffer, 5, idle, &[]);
    assert_eq!(
        wait_for_stop_receipt(&iso),
        Some(ScriptStopReceipt {
            tick: 5,
            reason: "clean stop proof".into(),
            failure: None,
        })
    );
    assert_eq!(
        iso.pending_tick_error_count(),
        0,
        "the stopping run reports no error for what its stop aborted"
    );
    let logs = iso.join();
    assert!(
        logs.iter().any(|line| line == "ON_STOP"),
        "onStop runs once the run retires: {logs:?}"
    );
}

#[test]
fn a_stopping_run_at_the_heap_cap_forwards_nothing_and_skips_on_stop() {
    let src = format!(
        r#"
import {{ Execution }} from '../../api/execution/Execution.js';
import {{ ScriptRunner }} from '../../runtime/ScriptRunner.js';
export default class T extends LoopingBot {{
    onStart() {{
        globalThis.__stop = () => ScriptRunner.stop('heap stop');
    }}
    async loop() {{
        if (globalThis.__entered) return;
        globalThis.__entered = true;
        try {{
            await Execution.delayTicks(1000);
        }} finally {{
            new BroadcastChannel('queued in finally');
            {FILL_THE_HEAP}
        }}
    }}
    onStop() {{ this.log('ON_STOP'); }}
}}
"#
    );
    let iso = LoadIsolate::spawn(src, LoadShape::CompatClass, vec![])
        .expect("spawn compatibility runtime test isolate");
    iso.on_game_tick(1);
    iso.probe("__stop()")
        .expect("ScriptRunner.stop below the cap");
    let _ = iso.drain_logs();
    let _ = iso.take_interact_wire_for_test();

    iso.on_game_tick(2);
    iso.probe("true")
        .expect_err("a runtime at its heap cap serves no command");
    assert_eq!(
        iso.script_stop_receipt(),
        Some(ScriptStopReceipt {
            tick: 2,
            reason: "the script used more than 64 MiB of JavaScript heap".into(),
            failure: Some("js-memory"),
        }),
        "the cap outranks the clean stop the script asked for"
    );
    assert!(iso.stopped(), "the isolate ended its run");
    assert_eq!(
        iso.take_interact_wire_for_test(),
        Vec::<Vec<u8>>::new(),
        "the request finally queued before the cap is not forwarded"
    );
    assert_eq!(iso.pending_tick_error_count(), 0);
    assert_eq!(
        iso.drain_logs(),
        ["JavaScript heap limit reached on tick 2; isolate stopping"],
        "the capped stopping tick reports its stop and nothing else"
    );
    assert_eq!(
        iso.join(),
        Vec::<String>::new(),
        "onStop does not run on a runtime at its heap cap"
    );
}
