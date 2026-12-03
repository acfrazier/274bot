use super::*;

#[test]
fn presenting_callbacks_are_not_diluted_by_skipped_callbacks() {
    let counters = PanelCallbackCounters::new();
    for _ in 0..1000 {
        counters.record(Duration::ZERO, false);
    }
    for _ in 0..20 {
        counters.record(Duration::from_millis(30), true);
    }
    let mut receipt = serde_json::json!({});
    counters.write_snapshot(&mut receipt);
    let all: Vec<u64> =
        serde_json::from_value(receipt["panel_frame_histogram_ms"].clone()).unwrap();
    let presenting: Vec<u64> =
        serde_json::from_value(receipt["presenting_callback_ms"].clone()).unwrap();
    let p95 = |histogram: &[u64]| {
        let target = (histogram.iter().sum::<u64>() * 95).div_ceil(100);
        let mut cumulative = 0;
        histogram
            .iter()
            .position(|count| {
                cumulative += count;
                cumulative >= target
            })
            .unwrap()
    };
    assert_eq!(all[0], 1000);
    assert_eq!(all[30], 20);
    assert_eq!(all.iter().sum::<u64>(), 1020);
    assert_eq!(p95(&all), 0);
    assert_eq!(p95(&presenting), 30);
    assert_eq!(presenting.iter().sum::<u64>(), 20);
    assert_eq!(receipt["nonpresenting_callback_count"], 1000);
}

#[test]
fn presenting_callback_receipt_serializes_bounded_populations() {
    let counters = PanelCallbackCounters::new();
    counters.record(Duration::from_nanos(8_000_001), true);
    counters.record(Duration::from_millis(300), false);
    let mut receipt = serde_json::json!({});
    counters.write_snapshot(&mut receipt);
    let encoded = serde_json::to_string(&receipt).unwrap();
    let decoded: serde_json::Value = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded["presenting_callback_ms"][9], 1);
    assert_eq!(decoded["presenting_callback_ms"][250], 0);
    assert_eq!(decoded["panel_frame_histogram_ms"][250], 1);
    assert_eq!(decoded["panel_frame_histogram_ms"][8], 1);
    assert_eq!(decoded["nonpresenting_callback_count"], 1);
    assert_eq!(
        decoded["presenting_callback_ms"].as_array().unwrap().len(),
        PANEL_FRAME_BUCKETS
    );
}
#[cfg(feature = "memory-profile")]
#[test]
fn threshold_capture_receipt_keeps_each_account_identity() {
    use script_js::runtime::memory_profile::{
        capture_eat_threshold, eat_threshold_capture, registered, CurrentCountersScope,
    };
    let accounts = vec!["receipt-alice".to_owned(), "receipt-bob".to_owned()];
    let counters = accounts
        .iter()
        .map(|account| registered(Some(Arc::from(account.as_str()))))
        .collect::<Vec<_>>();
    for (counter, returned_hp) in counters.iter().zip([80.0, 70.0]) {
        let _current = CurrentCountersScope::enter(Arc::clone(counter));
        capture_eat_threshold(Some(100.0), Some(10.0), Some(20.0), Some(returned_hp));
    }
    let captures = close_work_observation(&accounts);
    drop(counters);
    assert!(eat_threshold_capture(&accounts[0]).is_none());
    assert!(eat_threshold_capture(&accounts[1]).is_none());
    assert_eq!(captures[&accounts[0]]["returned_hp"], 80.0);
    assert_eq!(captures[&accounts[1]]["returned_hp"], 70.0);
    assert_eq!(captures[&accounts[0]]["captured"], true);
    assert_eq!(captures[&accounts[1]]["captured"], true);
}

#[cfg(feature = "memory-profile")]
#[test]
fn threshold_capture_receipt_attributes_shared_card_isolates_by_account() {
    use script::native::recovery_hints::RecoveryHintsCell;
    use script::surface::{SurfaceFactory, SurfaceReady};
    use script_js::runtime::memory_profile::eat_threshold_capture;
    use script_js::surface::JsSurfaceFactory;

    let source = r#"
import { eatAtHpThreshold } from '../../api/combat/food.js';
export default class Thiever extends LoopingBot {
    loop() {
        globalThis.__probe = eatAtHpThreshold(globalThis.__maxHp, 12, 5);
    }
}
"#;
    let prepared = script_js::prepare_raw_origin_for_test("Thiever.js", source, &[])
        .expect("prepare compat card");
    let shared_card =
        crate::script_runtime::js_start_card("Thiever", prepared.js, prepared.checked, Vec::new());
    let factory = JsSurfaceFactory;
    let accounts = vec!["thiever-alice".to_owned(), "thiever-bob".to_owned()];
    let mut runs = Vec::new();
    for (idx, (account, max_hp)) in accounts.iter().zip([99_i64, 50_i64]).enumerate() {
        let mut bag = script::native::SettingsBag::new();
        bag.insert("maxHp".to_owned(), serde_json::json!(max_hp));
        let start = crate::script_runtime::js_surface_start_for_account(
            Arc::clone(&shared_card),
            account,
            Some(Arc::new(bag)),
            None,
            Arc::default(),
            Arc::from([]),
            script::surface::no_wilderness(),
        );
        let run = factory
            .spawn(
                &start,
                api::identity::ExecutionId::first(api::selected::RunKey {
                    slot: (idx as u64) + 1,
                    run: 1,
                    session: 1,
                }),
                Arc::new(RecoveryHintsCell::new()),
                api::selected::Truth::Unknown,
            )
            .expect("spawn shared-card isolate");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match run.poll_ready() {
                SurfaceReady::Ready => break,
                SurfaceReady::Failed(err) => panic!("isolate setup failed: {err}"),
                SurfaceReady::Pending => {
                    assert!(Instant::now() < deadline, "isolate setup timed out");
                    std::thread::yield_now();
                }
            }
        }
        run.probe(&format!("globalThis.__maxHp = {max_hp}; true"))
            .expect("seed per-isolate maxHp");
        run.on_game_tick_at(1, 1);
        let probed = run
            .probe("globalThis.__probe")
            .expect("probe shared-card eatAtHpThreshold result");
        assert_eq!(
            probed,
            serde_json::json!(max_hp - 12),
            "unexpected eatAtHpThreshold return for {account}"
        );
        runs.push(run);
    }
    assert!(
        eat_threshold_capture("Thiever").is_none(),
        "shared card name must not overwrite per-account profiling identity"
    );
    let captures = close_work_observation(&accounts);
    for run in runs {
        let (tx, rx) = std::sync::mpsc::channel();
        run.stop(tx);
        rx.recv_timeout(Duration::from_secs(10))
            .expect("isolate retirement");
    }
    assert!(eat_threshold_capture(&accounts[0]).is_none());
    assert!(eat_threshold_capture(&accounts[1]).is_none());
    assert_eq!(captures[&accounts[0]]["captured"], true);
    assert_eq!(captures[&accounts[0]]["max_hp"], 99.0);
    assert_eq!(captures[&accounts[0]]["returned_hp"], 87.0);
    assert_eq!(captures[&accounts[1]]["captured"], true);
    assert_eq!(captures[&accounts[1]]["max_hp"], 50.0);
    assert_eq!(captures[&accounts[1]]["returned_hp"], 38.0);
}
