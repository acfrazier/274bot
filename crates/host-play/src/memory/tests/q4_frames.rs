use super::*;

struct FrameDeliveryGuard;

impl Drop for FrameDeliveryGuard {
    fn drop(&mut self) {
        clear_frame_delivery();
    }
}

#[test]
fn q4_arm_requires_an_explicit_active_listener_choice() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _env = EnvGuard::clear(&["BOT_MEMORY_Q4_LISTENER", "BOT_MEMORY_Q4_CELL"]);

    assert_eq!(
        Q4FrameArm::from_env("thiever", Workload::Active).unwrap(),
        None
    );
    assert!(Q4FrameArm::from_env("accountleveler_listener_probe", Workload::SeededIdle).is_err());
    assert!(Q4FrameArm::from_env("accountleveler_listener_probe", Workload::Active).is_err());

    std::env::set_var("BOT_MEMORY_Q4_LISTENER", "1");
    let listener = Q4FrameArm::from_env("accountleveler_listener_probe", Workload::Active)
        .unwrap()
        .expect("listener arm");
    assert_eq!(
        Q4FrameCell::from_env(listener).unwrap(),
        Q4FrameCell::BusyFullBankSampling
    );
    assert_eq!(
        Q4FrameCell::BusyFullBankSampling.as_str(),
        "busy_bank_65_row_sampling"
    );
    std::env::set_var("BOT_MEMORY_Q4_CELL", "pause");
    assert_eq!(Q4FrameCell::from_env(listener).unwrap(), Q4FrameCell::Pause);
    std::env::set_var("BOT_MEMORY_Q4_CELL", "zero_listeners");
    assert!(Q4FrameCell::from_env(listener).is_err());
    std::env::set_var("BOT_MEMORY_Q4_LISTENER", "0");
    let zero = Q4FrameArm::from_env("accountleveler_listener_probe", Workload::Active)
        .unwrap()
        .expect("zero-listener arm");
    assert_eq!(
        Q4FrameCell::from_env(zero).unwrap(),
        Q4FrameCell::ZeroListeners
    );
    std::env::set_var("BOT_MEMORY_Q4_CELL", "busy_bank_65_row_sampling");
    assert!(Q4FrameCell::from_env(zero).is_err());
    std::env::set_var("BOT_MEMORY_Q4_CELL", "unknown");
    assert!(Q4FrameCell::from_env(zero).is_err());
    std::env::set_var("BOT_MEMORY_Q4_LISTENER", "invalid");
    assert!(Q4FrameArm::from_env("accountleveler_listener_probe", Workload::Active).is_err());
}

#[test]
fn q4_expected_active_tracks_pause_resume_and_stop_confirmations() {
    let n = 3;
    let expected = Run::q4_expected_active_for;
    assert_eq!(
        expected(None, n, false, false, false, false, false),
        Some(n)
    );
    assert_eq!(
        expected(
            Some(Q4FrameCell::Pause),
            n,
            false,
            false,
            false,
            false,
            false
        ),
        Some(n)
    );
    assert_eq!(
        expected(Some(Q4FrameCell::Pause), n, true, true, false, false, false),
        Some(0)
    );
    assert_eq!(
        expected(Some(Q4FrameCell::Pause), n, true, true, true, false, false),
        None
    );
    assert_eq!(
        expected(Some(Q4FrameCell::Pause), n, true, true, true, true, false),
        Some(n)
    );
    assert_eq!(
        expected(Some(Q4FrameCell::Stop), n, false, false, false, false, true),
        Some(0)
    );
    assert_eq!(
        expected(
            Some(Q4FrameCell::Stop),
            n,
            false,
            false,
            false,
            false,
            false
        ),
        Some(n)
    );
}

#[cfg(feature = "js")]
#[test]
fn q4_probe_variants_start_through_the_normal_compat_load_path() {
    use crate::script_runtime::{script_slot_or_insert, ScriptWall, SettledStart};

    let cases = [
        (Q4FrameArm::NoListener, Q4FrameCell::ZeroListeners),
        (Q4FrameArm::Listener, Q4FrameCell::OneListener),
        (Q4FrameArm::Listener, Q4FrameCell::Removal),
        (Q4FrameArm::Listener, Q4FrameCell::Pause),
        (Q4FrameArm::Listener, Q4FrameCell::Stop),
        (Q4FrameArm::Listener, Q4FrameCell::BusyFullBankSampling),
    ];
    // A compat-class card has no catalog globals, and a missing one fails
    // only when the body runs (the first guest pilot: "Bank is not
    // defined" at tick 16), so check the imports the probe body needs.
    for name in ["Bank", "Game", "BotHost", "ScriptRunner"] {
        assert!(
            Q4_ACCOUNTLEVELER_PROBE_SOURCE.contains(&format!("import {{ {name} }} from ")),
            "Q4 probe must import {name}"
        );
    }
    for (index, (arm, cell)) in cases.into_iter().enumerate() {
        let card = q4_accountleveler_probe_card(arm, cell)
            .unwrap_or_else(|error| panic!("construct {cell:?} Q4 probe: {error}"));
        let start = card
            .catalog
            .expect("Q4 probe must use the normal compat-class Load card");
        let scripts: ScriptWall = Arc::new(Mutex::new(HashMap::new()));
        script_slot_or_insert(&scripts, &format!("memab-q4-{index}"))
            .lock()
            .unwrap()
            .start_load_settled(
                start.source.to_string(),
                start.checked.shape(),
                start.siblings.as_ref().to_vec(),
            )
            .unwrap_or_else(|error| panic!("start {cell:?} Q4 probe: {error}"));
    }
}

#[test]
fn q4_scenario_keeps_live_seed_steps_and_proves_an_open_bank() {
    let thiever = scenario::thiever_sustained_scenario();
    let seed_step = thiever
        .steps
        .iter()
        .position(|step| step.name == "seed stats, food, and tele to the guard stand")
        .expect("Thiever seed step");
    let q4 = q4_accountleveler_probe_scenario();
    assert_eq!(q4.name, "accountleveler_listener_probe");

    assert_eq!(q4.steps.len(), seed_step + 3);
    for (actual, expected) in q4.steps.iter().zip(&thiever.steps).take(seed_step) {
        assert_eq!(actual.name, expected.name);
    }
    assert_eq!(
        q4.steps[seed_step].name,
        "seed and open this account's full bank"
    );
    assert_eq!(
        q4.steps[seed_step + 1].name,
        "start the AccountLeveler-listener probe on the full bank"
    );
    assert_eq!(q4.proof, scenario::Proof::BankOpen);
    assert_eq!(
        q4.settings.start_script,
        Some("AccountLevelerListenerProbe")
    );
}

#[test]
fn q4_bank_state_counts_nonempty_rows_in_the_withdraw_grid() {
    let mut client = Client::new(client::client::ClientConfig {
        host: "127.0.0.1".into(),
        port: 43594,
        cache_dir: "/tmp".into(),
        members: true,
        lowmem: false,
    });
    client.main_modal_id = 600;
    client.set_iface(
        600,
        IfType {
            id: 600,
            layer_id: 600,
            r#type: ComponentType::TYPE_LAYER,
            children: Some(vec![601]),
            ..Default::default()
        },
    );
    client.set_iface(
        601,
        IfType {
            id: 601,
            layer_id: 600,
            r#type: ComponentType::TYPE_INV,
            iop: [
                Some("Withdraw 1".into()),
                Some("Withdraw 5".into()),
                Some("Withdraw 10".into()),
                Some("Withdraw All".into()),
                Some("Withdraw X".into()),
            ],
            ..Default::default()
        },
    );
    client.set_iface_mut(
        601,
        IfTypeMut {
            link_obj_type: Some(vec![2, 0, 3, 0]),
            link_obj_number: Some(vec![10, 0, 1, 0]),
            ..Default::default()
        },
    );
    assert_eq!(accountleveler_bank_state(&client), (2, true));

    client.set_iface_mut(
        601,
        IfTypeMut {
            link_obj_type: Some(vec![0, 0]),
            link_obj_number: Some(vec![0, 0]),
            ..Default::default()
        },
    );
    assert_eq!(accountleveler_bank_state(&client), (0, false));
    client.main_modal_id = -1;
    assert_eq!(accountleveler_bank_state(&client), (0, false));
}

#[test]
fn q4_frame_counters_capture_listener_delivery_and_bank_qualification() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _guard = FrameDeliveryGuard;
    let names = vec!["alice".to_string()];
    configure_frame_delivery(&names);

    frame_dispatch_begin("alice");
    frame_dispatch_end("alice", true);
    let start_at = Instant::now();
    let start = frame_delivery_qualification(start_at, true);
    assert_eq!(start[0]["pending_frame_work_start"], 0);

    frame_dispatch_begin("alice");
    assert!(!frame_delivery_pending_zero());
    frame_dispatch_end("alice", true);
    frame_dispatch_begin("alice");
    frame_dispatch_end("alice", false);
    assert!(frame_delivery_pending_zero());

    let end = frame_delivery_qualification(start_at + Duration::from_secs(1), false);
    assert_eq!(end[0]["observation_attempted_frames"], 2);
    assert_eq!(end[0]["observation_delivered_frames"], 1);
    assert_eq!(end[0]["pending_frame_work"], 0);
    assert_eq!(end[0]["pending_frame_work_high_water"], 1);
    assert_eq!(end[0]["pending_frame_work_total_high_water"], 1);

    {
        let mut delivery = FRAME_DELIVERY.lock().unwrap();
        let counters = delivery
            .as_mut()
            .and_then(|slots| slots.get_mut("alice"))
            .expect("configured account counters");
        counters.visible_bank_rows = Some(2);
        counters.bank_ready = true;
        counters.bank_rows_from_script = Some(27);
        counters.script_bank_ready = true;
    }
    assert_eq!(frame_delivery_bank_rows(&names), Some(27));
    {
        let mut delivery = FRAME_DELIVERY.lock().unwrap();
        delivery
            .as_mut()
            .and_then(|slots| slots.get_mut("alice"))
            .expect("configured account counters")
            .bank_rows_from_script = Some(26);
    }
    assert_eq!(frame_delivery_bank_rows(&names), Some(26));

    let sample = frame_delivery_samples(start_at + Duration::from_secs(2));
    assert_eq!(sample[0]["attempted_frames"], 2);
    assert_eq!(sample[0]["delivered_frames"], 1);
    assert_eq!(sample[0]["pending_frame_work"], 0);
    {
        let mut delivery = FRAME_DELIVERY.lock().unwrap();
        let counters = delivery
            .as_mut()
            .and_then(|slots| slots.get_mut("alice"))
            .expect("configured account counters");
        // Removed before the observation window: 0 frames delivered in
        // the window, 1 over the bot's lifetime, none after removal.
        counters.delivered = 1;
        counters.listener_removed_delivered = Some(1);
        counters.observation_delivered = 0;
    }
    assert_eq!(frame_delivery_removal_stable(&names), Some(true));
    {
        let mut delivery = FRAME_DELIVERY.lock().unwrap();
        delivery
            .as_mut()
            .and_then(|slots| slots.get_mut("alice"))
            .expect("configured account counters")
            .delivered = 2;
    }
    assert_eq!(frame_delivery_removal_stable(&names), Some(false));
    {
        let mut delivery = FRAME_DELIVERY.lock().unwrap();
        let counters = delivery
            .as_mut()
            .and_then(|slots| slots.get_mut("alice"))
            .expect("configured account counters");
        // Removed before any delivery: the listener was never proven live.
        counters.delivered = 0;
        counters.listener_removed_delivered = Some(0);
    }
    assert_eq!(frame_delivery_removal_stable(&names), Some(false));
}

#[test]
fn q4_bank_rows_require_a_matching_full_array_from_every_account() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _guard = FrameDeliveryGuard;
    let names = vec!["alice".to_string(), "bob".to_string()];
    configure_frame_delivery(&names);
    {
        let mut delivery = FRAME_DELIVERY.lock().unwrap();
        let slots = delivery.as_mut().expect("configured account counters");
        for counters in slots.values_mut() {
            counters.visible_bank_rows = Some(2);
            counters.bank_ready = true;
            counters.bank_rows_from_script = Some(27);
            counters.script_bank_ready = true;
        }
    }
    assert_eq!(frame_delivery_bank_rows(&names), Some(27));
    {
        let mut delivery = FRAME_DELIVERY.lock().unwrap();
        delivery
            .as_mut()
            .and_then(|slots| slots.get_mut("bob"))
            .expect("bob's account counters")
            .bank_rows_from_script = Some(26);
    }
    assert_eq!(frame_delivery_bank_rows(&names), None);
}

/// The run reads the probe's markers from the frontend's copy of each
/// poll's script lines, with whatever prefix the log line carries.
#[test]
fn q4_script_markers_record_bank_rows_and_listener_removal() {
    let _lock = ENV_LOCK.lock().unwrap();
    let _guard = FrameDeliveryGuard;
    let names = vec!["alice".to_string()];
    configure_frame_delivery(&names);
    collect_script_bank_row("alice", "unrelated line");
    collect_script_bank_row("bob", "MEMAB_BANK_ROWS:1:27");
    collect_script_bank_row("alice", "[script] MEMAB_BANK_ROWS:1:27");
    collect_script_bank_row("alice", "MEMAB_LISTENER_REMOVED");
    let delivery = FRAME_DELIVERY.lock().unwrap();
    let counters = delivery
        .as_ref()
        .and_then(|slots| slots.get("alice"))
        .expect("configured account counters");
    assert_eq!(counters.bank_rows_from_script, Some(27));
    assert!(counters.script_bank_ready);
    assert_eq!(counters.listener_removed_delivered, Some(0));
}

#[test]
fn benchmark_poll_deadline_advances_without_continuous_ui_frames() {
    let _lock = ENV_LOCK.lock().unwrap();
    let mut run = Run::prepare_unseeded(unit_config(1, Workload::Idle), "unit").unwrap();
    let now = Instant::now();
    assert_eq!(run.next_poll_deadline(now), now + SAMPLE_INTERVAL);
    run.last_sample = Some(
        now.checked_sub(Duration::from_millis(100))
            .expect("instant arithmetic stays in the clock range"),
    );
    assert_eq!(
        run.next_poll_deadline(now),
        now + Duration::from_millis(900)
    );
    run.last_sample = Some(
        now.checked_sub(Duration::from_secs(2))
            .expect("instant arithmetic stays in the clock range"),
    );
    assert_eq!(run.next_poll_deadline(now), now);
}

#[test]
#[cfg(any(unix, windows))]
fn process_cpu_time_is_available_and_monotonic() {
    let before = process_cpu_seconds().expect("process cpu sample");
    let after = process_cpu_seconds().expect("process cpu sample");
    assert!(before.0 >= 0.0 && before.1 >= 0.0);
    assert!(after.0 >= before.0 && after.1 >= before.1);
}

#[test]
fn stable_readiness_discards_the_pre_hop_ready_pulse() {
    let base = Instant::now();
    let mut since = None;
    let mut ready = None;
    update_stable_all_ingame(&mut since, &mut ready, 1, 1, base);
    update_stable_all_ingame(&mut since, &mut ready, 1, 1, base + Duration::from_secs(1));
    assert!(ready.is_none(), "one-second ready pulse must not latch");
    update_stable_all_ingame(
        &mut since,
        &mut ready,
        0,
        1,
        base + Duration::from_millis(1100),
    );
    let settled = base + Duration::from_secs(3);
    update_stable_all_ingame(&mut since, &mut ready, 1, 1, settled);
    update_stable_all_ingame(&mut since, &mut ready, 1, 1, settled + READY_SETTLE);
    assert_eq!(ready, Some(settled));
}

#[test]
fn seeded_idle_qualification_records_seed_completion_not_ingame_readiness() {
    let all_ingame = Instant::now();
    let seeded = all_ingame + Duration::from_secs(7);
    assert_eq!(
        qualification_timestamp(Workload::SeededIdle, all_ingame, seeded),
        seeded
    );
    assert_eq!(
        qualification_timestamp(Workload::Idle, all_ingame, seeded),
        all_ingame
    );
}

#[test]
fn panel_frame_interval_max_resets_at_each_sample() {
    PANEL_FRAME_INTERVAL_MAX_NS.store(0, Relaxed);
    PANEL_FRAME_INTERVAL_MAX_NS.fetch_max(12, Relaxed);
    PANEL_FRAME_INTERVAL_MAX_NS.fetch_max(7, Relaxed);
    assert_eq!(take_panel_frame_interval_max_ns(), 12);
    assert_eq!(take_panel_frame_interval_max_ns(), 0);
}
