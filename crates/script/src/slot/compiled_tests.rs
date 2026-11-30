use super::*;
use crate::ctx::test_support::NullDriver;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

fn selected() -> Arc<api::game_data::SelectedGameData> {
    api::game_data::for_revision(api::selected::ClientRevision::R289).unwrap()
}

#[test]
fn compiled_runs_select_each_supported_game_data_revision() {
    use api::selected::ClientRevision;

    let has_local_legacy_data = api::test_support::game_data_available();
    for revision in [
        ClientRevision::R274,
        ClientRevision::R289,
        ClientRevision::R377,
    ] {
        if revision == ClientRevision::R377
            && !crate::native::has_local_game_data_for_test(revision)
        {
            continue;
        }
        if revision != ClientRevision::R377 && !has_local_legacy_data {
            continue;
        }
        let selected = api::game_data::for_revision(revision).expect("selected revision game data");
        assert_eq!(compiled::selected_revision(&selected).unwrap(), revision);
    }
}

#[test]
fn work_scope_requires_the_bound_slot_lifetime() {
    let mut slot = SlotScript::new();
    assert_eq!(slot.work_scope(), None);
    slot.bind_incarnation(42);
    assert_eq!(
        slot.work_scope(),
        Some(api::identity::Scope::Slot(
            api::identity::SlotKey::from_incarnation(42).unwrap(),
        )),
    );
}
fn start(slot: &mut SlotScript, bag: SettingsBag) {
    slot.start_compiled(
        "account",
        crate::CompiledId("Gatherer"),
        Arc::new(bag),
        selected(),
        Arc::default(),
        None,
    )
    .unwrap();
}

fn settle(slot: &mut SlotScript) -> StartOutcome {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match slot.poll_start() {
            StartPoll::Settled(outcome) => return outcome,
            StartPoll::Pending => {
                assert!(Instant::now() < deadline, "native preparation stalled");
                std::thread::yield_now();
            }
            StartPoll::NotOwed => panic!("no pending native start"),
        }
    }
}

fn tick_at(slot: &mut SlotScript, tick: u64) {
    slot.on_game_tick(&mut ScriptCtx {
        driver: &mut NullDriver::default(),
        tick,
        here: None,
        walk: None,
        walk_with: None,
        inv: None,
        snapshot: None,
        obj_names: None,
        compiled: crate::CompiledTick::default(),
    });
}

fn tick(slot: &mut SlotScript) {
    tick_at(slot, 1);
}

struct PolicyProbeArgs {
    requests: Arc<std::sync::Mutex<Vec<u64>>>,
    raw_refused: Option<Arc<AtomicBool>>,
}

struct PolicyProbeMachine {
    requests: Arc<std::sync::Mutex<Vec<u64>>>,
    raw_refused: Option<Arc<AtomicBool>>,
}

impl crate::native::NativeMachine for PolicyProbeMachine {
    type Args = PolicyProbeArgs;
    type Output = ();

    fn begin(
        args: Self::Args,
        _: &mut crate::native::ActionContext<'_>,
    ) -> Result<Self, crate::native::ActionError> {
        Ok(Self {
            requests: args.requests,
            raw_refused: args.raw_refused,
        })
    }

    fn poll(
        &mut self,
        cx: &mut crate::native::ActionContext<'_>,
    ) -> std::task::Poll<Result<(), crate::native::ActionError>> {
        if let Some(raw_refused) = &self.raw_refused {
            let result = cx.emit(crate::interact::InteractReq::RunPolicyOverride {
                policy: Some(api::run_policy::RunPolicyOverride {
                    run_auto: Some(false),
                    energy_min: None,
                }),
            });
            raw_refused.store(
                matches!(result, Err(crate::native::ActionError::Unavailable(_))),
                Ordering::Release,
            );
        }
        match cx.emit(crate::interact::InteractReq::CloseModal) {
            Ok(request_id) => {
                self.requests.lock().unwrap().push(request_id);
                std::task::Poll::Pending
            }
            Err(error) => std::task::Poll::Ready(Err(error)),
        }
    }
}

struct PolicyLeaseStepRun {
    policies: Vec<api::run_policy::RunPolicyOverride>,
    deadline: crate::native::WaitDeadline,
    lease: Option<crate::native::RunPolicyLease>,
    acquisitions: usize,
    reacquire: Arc<AtomicBool>,
    release_at: Option<u64>,
    requests: Arc<std::sync::Mutex<Vec<u64>>>,
    raw_refused: Option<Arc<AtomicBool>>,
}

impl PolicyLeaseStepRun {
    fn poll(&mut self, tick: &mut crate::native::NativeTick<'_>) {
        if self.lease.is_none() || self.reacquire.swap(false, Ordering::AcqRel) {
            let policy = *self
                .policies
                .get(self.acquisitions)
                .expect("policy test has a replacement value");
            self.acquisitions += 1;
            let next = tick
                .cx
                .hold_run_policy(policy, self.deadline)
                .expect("native policy lease is admitted");
            if let Some(stale) = self.lease.replace(next) {
                drop(stale);
            }
        }

        let handle = tick
            .actions
            .begin::<PolicyProbeMachine>(
                PolicyProbeArgs {
                    requests: Arc::clone(&self.requests),
                    raw_refused: self.raw_refused.as_ref().map(Arc::clone),
                },
                &mut tick.cx,
            )
            .expect("foreground machine begins after the policy lease");
        assert!(matches!(
            tick.actions.poll(&handle, &mut tick.cx),
            std::task::Poll::Pending
        ));
        drop(handle);

        if self.release_at == Some(tick.cx.evidence().tick) {
            self.lease = None;
        }
    }
}

struct PolicyLeaseScript {
    step: PolicyLeaseStepRun,
    complete_at: Option<u64>,
}

impl crate::native::Script for PolicyLeaseScript {
    fn tick(
        &mut self,
        tick: &mut crate::native::NativeTick<'_>,
    ) -> Result<crate::native::ScriptFlow, crate::native::ScriptFailure> {
        self.step.poll(tick);
        if self.complete_at == Some(tick.cx.evidence().tick) {
            Ok(crate::native::ScriptFlow::Complete)
        } else {
            Ok(crate::native::ScriptFlow::Continue)
        }
    }
}
struct AwaitingPolicyRejectScript {
    rejected: Arc<AtomicBool>,
}

impl crate::native::Script for AwaitingPolicyRejectScript {
    fn tick(
        &mut self,
        tick: &mut crate::native::NativeTick<'_>,
    ) -> Result<crate::native::ScriptFlow, crate::native::ScriptFailure> {
        let result = tick.cx.hold_run_policy(
            run_policy(Some(false), None),
            crate::native::WaitDeadline::AwaitingDispatch,
        );
        let rejected = matches!(
            result,
            Err(crate::native::ActionError::Unavailable(detail))
                if detail.as_ref() == "a run-policy lease requires a finite deadline"
        );
        self.rejected.store(rejected, Ordering::Release);
        Ok(crate::native::ScriptFlow::Continue)
    }
}

struct PolicyLeaseFixture {
    script: Box<dyn Script>,
    reacquire: Arc<AtomicBool>,
    requests: Arc<std::sync::Mutex<Vec<u64>>>,
    raw_refused: Arc<AtomicBool>,
}

fn policy_lease_script(
    policies: Vec<api::run_policy::RunPolicyOverride>,
    deadline: crate::native::WaitDeadline,
    release_at: Option<u64>,
    complete_at: Option<u64>,
    raw_policy: bool,
) -> PolicyLeaseFixture {
    let reacquire = Arc::new(AtomicBool::new(false));
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let raw_refused = Arc::new(AtomicBool::new(false));
    PolicyLeaseFixture {
        script: Box::new(PolicyLeaseScript {
            step: PolicyLeaseStepRun {
                policies,
                deadline,
                lease: None,
                acquisitions: 0,
                reacquire: Arc::clone(&reacquire),
                release_at,
                requests: Arc::clone(&requests),
                raw_refused: raw_policy.then(|| Arc::clone(&raw_refused)),
            },
            complete_at,
        }),
        reacquire,
        requests,
        raw_refused,
    }
}

fn run_policy(
    run_auto: Option<bool>,
    energy_min: Option<api::run_policy::RunEnergyMin>,
) -> api::run_policy::RunPolicyOverride {
    api::run_policy::RunPolicyOverride {
        run_auto,
        energy_min,
    }
}

fn queue_compat_policy(slot: &mut SlotScript, policy: Option<api::run_policy::RunPolicyOverride>) {
    slot.restore_interacts(vec![crate::interact::InteractReq::RunPolicyOverride {
        policy,
    }]);
}

fn install_policy_lease_script(
    slot: &mut SlotScript,
    policies: Vec<api::run_policy::RunPolicyOverride>,
    deadline: crate::native::WaitDeadline,
    release_at: Option<u64>,
    complete_at: Option<u64>,
    raw_policy: bool,
) -> (
    Arc<AtomicBool>,
    Arc<std::sync::Mutex<Vec<u64>>>,
    Arc<AtomicBool>,
) {
    let PolicyLeaseFixture {
        script,
        reacquire,
        requests,
        raw_refused,
    } = policy_lease_script(policies, deadline, release_at, complete_at, raw_policy);
    slot.start_test_script(script, Some(selected())).unwrap();
    (reacquire, requests, raw_refused)
}

#[cfg(target_pointer_width = "64")]
#[test]
fn native_policy_per_bot_layouts_and_unchanged_polls_are_bounded() {
    let mut runtime = crate::native::ledger::Runtime::default();
    let runtime_before_policy = std::mem::size_of_val(&runtime.ledger)
        + std::mem::size_of_val(&runtime.budget)
        + std::mem::size_of_val(&runtime.clock)
        + std::mem::size_of_val(&runtime.eligible_ticks)
        + std::mem::size_of_val(&runtime.observed_walk_outcome)
        + std::mem::size_of_val(&runtime.takeover_consumed_seq)
        + std::mem::size_of_val(&runtime.pending_note_progress);
    let runtime_bytes = std::mem::size_of_val(&runtime);
    let policy_handle = std::mem::size_of_val(&runtime.run_policy);
    let ledger_bytes = std::mem::size_of::<crate::native::ledger::Ledger>();
    let ledger_ceiling = 1_072 + 64;
    let mut slot = SlotScript::new();
    let slot_bytes = std::mem::size_of_val(&slot);
    println!("NativePolicy Runtime={runtime_bytes} Ledger={ledger_bytes} SlotScript={slot_bytes}");
    assert_eq!(policy_handle, 8);
    assert_eq!(runtime_bytes, runtime_before_policy + policy_handle);
    // Measured modern 64-bit layouts retain one cache line of headroom.
    assert!(ledger_bytes <= ledger_ceiling, "Ledger={ledger_bytes}");
    assert!(runtime_bytes <= 136 + 64, "Runtime={runtime_bytes}");
    assert!(slot_bytes <= 1_688 + 64, "SlotScript={slot_bytes}");
    assert!(runtime.run_policy.is_none());
    assert!(slot.run_policy_output.is_none());
    let idle = allocation_counter::measure(|| {
        for tick in 1..1001 {
            runtime.observe_run_policy_tick(tick);
            assert!(runtime
                .run_policy_override(None, std::time::Instant::now())
                .is_none());
        }
    });
    assert_eq!(idle.count_total, 0);
    let run = api::selected::RunKey {
        slot: 1,
        run: 1,
        session: 1,
    };
    let policy = run_policy(Some(false), None);
    let lease = runtime
        .run_policy
        .get_or_insert_with(Default::default)
        .hold(run, 1001, policy, crate::native::WaitDeadline::Tick(1002))
        .unwrap();
    assert_eq!(
        slot.update_run_policy_output(None, Some(policy)),
        Some(Some(policy))
    );
    let unchanged = allocation_counter::measure(|| {
        for _ in 0..1000 {
            let native = runtime.run_policy_override(Some(run), std::time::Instant::now());
            assert_eq!(native, Some(policy));
            assert_eq!(slot.update_run_policy_output(None, native), None);
        }
    });
    assert_eq!(unchanged.count_total, 0);
    drop(lease);
    let native = runtime.run_policy_override(Some(run), std::time::Instant::now());
    assert_eq!(native, None);
    assert_eq!(slot.update_run_policy_output(None, native), Some(None));
    println!(
        "native-policy-layout os={} arch={} runtime_before_policy={} runtime={} runtime_tripwire={} ledger={} ledger_ceiling={} slot={} native_policy_state={} policy_output={} lease_guard={} idle_allocations={} unchanged_allocations={}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        runtime_before_policy,
        runtime_bytes,
        runtime_before_policy + policy_handle,
        ledger_bytes,
        ledger_ceiling,
        slot_bytes,
        std::mem::size_of::<crate::native::run_policy::NativeRunPolicyState>(),
        std::mem::size_of::<RunPolicyOutput>(),
        std::mem::size_of::<crate::native::RunPolicyLease>(),
        idle.count_total,
        unchanged.count_total,
    );
}

#[test]
fn native_policy_lease_layers_over_compat_and_spans_ephemeral_native_machines() {
    if !api::test_support::game_data_available() {
        return;
    }
    let native = run_policy(Some(false), None);
    let compatibility = run_policy(Some(true), Some(api::run_policy::RunEnergyMin::Floor(35)));
    let newest_compatibility =
        run_policy(Some(true), Some(api::run_policy::RunEnergyMin::Floor(60)));
    let effective = run_policy(Some(false), Some(api::run_policy::RunEnergyMin::Floor(35)));
    let newest_effective = run_policy(Some(false), Some(api::run_policy::RunEnergyMin::Floor(60)));
    let mut slot = SlotScript::new();
    slot.bind_incarnation(700_110);
    let (_, requests, _) = install_policy_lease_script(
        &mut slot,
        vec![native],
        crate::native::WaitDeadline::Tick(20),
        Some(3),
        None,
        false,
    );

    assert_eq!(
        slot.drain_host_interacts(None).0,
        None,
        "host defaults are untouched"
    );
    queue_compat_policy(&mut slot, Some(compatibility));
    assert_eq!(
        slot.drain_host_interacts(None).0,
        Some(Some(compatibility)),
        "compatibility policy still uses the existing route"
    );

    tick_at(&mut slot, 1);
    assert_eq!(slot.drain_host_interacts(None).0, Some(Some(effective)));
    tick_at(&mut slot, 2);
    assert_eq!(
        slot.drain_host_interacts(None).0,
        None,
        "the same lease remains published while foreground machines are dropped"
    );
    assert_eq!(
        &*requests.lock().unwrap(),
        &[2, 4],
        "lease acquisition consumes neither a native request id nor a gameplay event"
    );

    queue_compat_policy(&mut slot, Some(newest_compatibility));
    assert_eq!(
        slot.drain_host_interacts(None).0,
        Some(Some(newest_effective)),
        "the newest compat snapshot updates underneath explicit native fields"
    );
    tick_at(&mut slot, 3);
    assert_eq!(
        slot.drain_host_interacts(None).0,
        Some(Some(newest_compatibility)),
        "dropping the StepRun lease promptly restores the newest compat baseline"
    );

    queue_compat_policy(&mut slot, None);
    assert_eq!(
        slot.drain_host_interacts(None).0,
        Some(None),
        "clearing compat restores the host's own defaults"
    );
}

#[test]
fn native_policy_session_reset_restores_compat_without_another_native_tick() {
    if !api::test_support::game_data_available() {
        return;
    }
    let native = run_policy(Some(false), None);
    let compatibility = run_policy(Some(true), Some(api::run_policy::RunEnergyMin::Floor(55)));
    let effective = run_policy(Some(false), Some(api::run_policy::RunEnergyMin::Floor(55)));
    let mut slot = SlotScript::new();
    slot.bind_incarnation(700_111);
    install_policy_lease_script(
        &mut slot,
        vec![native],
        crate::native::WaitDeadline::Tick(20),
        None,
        None,
        false,
    );
    queue_compat_policy(&mut slot, Some(compatibility));
    assert_eq!(slot.drain_host_interacts(None).0, Some(Some(compatibility)));
    tick_at(&mut slot, 1);
    assert_eq!(slot.drain_host_interacts(None).0, Some(Some(effective)));

    slot.reset_session_work();
    assert_eq!(
        slot.drain_host_interacts(None).0,
        Some(Some(compatibility)),
        "session revocation restores the baseline in the same drain without polling the script"
    );
}

#[test]
fn native_policy_step_end_stop_and_new_generation_release_without_a_tick() {
    if !api::test_support::game_data_available() {
        return;
    }
    let native = run_policy(Some(false), None);
    let compatibility = run_policy(Some(true), Some(api::run_policy::RunEnergyMin::Floor(55)));
    let effective = run_policy(Some(false), Some(api::run_policy::RunEnergyMin::Floor(55)));
    let mut completed = SlotScript::new();
    completed.bind_incarnation(700_112);
    install_policy_lease_script(
        &mut completed,
        vec![native],
        crate::native::WaitDeadline::Tick(20),
        None,
        Some(2),
        false,
    );
    queue_compat_policy(&mut completed, Some(compatibility));
    assert_eq!(
        completed.drain_host_interacts(None).0,
        Some(Some(compatibility))
    );
    tick_at(&mut completed, 1);
    assert_eq!(
        completed.drain_host_interacts(None).0,
        Some(Some(effective))
    );
    tick_at(&mut completed, 2);
    assert_eq!(
        completed.drain_host_interacts(None).0,
        Some(Some(compatibility)),
        "completed StepRun destruction releases its lease before the host drain"
    );

    let mut stopped = SlotScript::new();
    stopped.bind_incarnation(700_113);
    install_policy_lease_script(
        &mut stopped,
        vec![native],
        crate::native::WaitDeadline::Tick(20),
        None,
        None,
        false,
    );
    queue_compat_policy(&mut stopped, Some(compatibility));
    assert_eq!(
        stopped.drain_host_interacts(None).0,
        Some(Some(compatibility))
    );
    tick_at(&mut stopped, 1);
    assert_eq!(stopped.drain_host_interacts(None).0, Some(Some(effective)));
    stopped.stop();
    assert_eq!(
        stopped.drain_host_interacts(None).0,
        Some(None),
        "Stop revokes the lease and prevents the old runtime baseline from leaking"
    );

    let next_native = run_policy(Some(false), None);
    install_policy_lease_script(
        &mut stopped,
        vec![next_native],
        crate::native::WaitDeadline::Tick(20),
        None,
        None,
        false,
    );
    tick_at(&mut stopped, 2);
    assert_eq!(
        stopped.drain_host_interacts(None).0,
        Some(Some(next_native)),
        "a new script starts without the previous generation's compatibility fields"
    );
}

#[test]
fn native_policy_deadline_expiry_restores_compatibility_snapshot() {
    if !api::test_support::game_data_available() {
        return;
    }
    let native = run_policy(Some(false), None);
    let compatibility = run_policy(Some(true), Some(api::run_policy::RunEnergyMin::Floor(44)));
    let effective = run_policy(Some(false), Some(api::run_policy::RunEnergyMin::Floor(44)));
    let mut slot = SlotScript::new();
    slot.bind_incarnation(700_114);
    install_policy_lease_script(
        &mut slot,
        vec![native],
        crate::native::WaitDeadline::Tick(2),
        None,
        None,
        false,
    );
    queue_compat_policy(&mut slot, Some(compatibility));
    assert_eq!(slot.drain_host_interacts(None).0, Some(Some(compatibility)));
    tick_at(&mut slot, 1);
    assert_eq!(slot.drain_host_interacts(None).0, Some(Some(effective)));
    tick_at(&mut slot, 2);
    assert_eq!(
        slot.drain_host_interacts(None).0,
        Some(Some(compatibility)),
        "the host-observed tick expires a stalled native lease"
    );
}

#[test]
fn stale_native_policy_guard_cannot_clear_a_replacement_lease() {
    if !api::test_support::game_data_available() {
        return;
    }
    let first = run_policy(Some(false), None);
    let second = run_policy(Some(true), None);
    let mut slot = SlotScript::new();
    slot.bind_incarnation(700_115);
    let (reacquire, _, _) = install_policy_lease_script(
        &mut slot,
        vec![first, second],
        crate::native::WaitDeadline::Tick(20),
        None,
        None,
        false,
    );
    tick_at(&mut slot, 1);
    assert_eq!(slot.drain_host_interacts(None).0, Some(Some(first)));
    reacquire.store(true, Ordering::Release);
    tick_at(&mut slot, 2);
    assert_eq!(
        slot.drain_host_interacts(None).0,
        Some(Some(second)),
        "dropping the superseded guard cannot clear the later lease"
    );
}

#[test]
fn raw_run_policy_emit_stays_refused_and_does_not_shift_request_ids() {
    if !api::test_support::game_data_available() {
        return;
    }
    let native = run_policy(Some(false), None);
    let mut slot = SlotScript::new();
    slot.bind_incarnation(700_116);
    let (_, requests, raw_refused) = install_policy_lease_script(
        &mut slot,
        vec![native],
        crate::native::WaitDeadline::Tick(20),
        None,
        None,
        true,
    );
    tick_at(&mut slot, 1);
    let (policy, rows, _) = slot.drain_host_interacts(None);
    assert_eq!(policy, Some(Some(native)));
    assert!(
        rows.iter().all(|row| !matches!(
            &row.req,
            crate::interact::InteractReq::RunPolicyOverride { .. }
        )),
        "the native override is control state, never a raw gameplay row"
    );
    assert!(raw_refused.load(Ordering::Acquire));
    assert_eq!(
        &*requests.lock().unwrap(),
        &[2],
        "a refused raw override spends no request id"
    );
}

#[test]
fn awaiting_dispatch_policy_lease_is_rejected_without_host_or_gameplay_output() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut slot = SlotScript::new();
    slot.bind_incarnation(700_117);
    let rejected = Arc::new(AtomicBool::new(false));
    slot.start_test_script(
        Box::new(AwaitingPolicyRejectScript {
            rejected: Arc::clone(&rejected),
        }),
        Some(selected()),
    )
    .unwrap();

    let (before_policy, before_requests, before_foreground) = slot.drain_host_interacts(None);
    tick_at(&mut slot, 1);
    let (after_policy, after_requests, after_foreground) = slot.drain_host_interacts(None);

    assert!(rejected.load(Ordering::Acquire));
    assert_eq!(after_policy, before_policy);
    assert_eq!(after_policy, None);
    assert!(after_requests.is_empty());
    assert_eq!(after_requests, before_requests);
    assert_eq!(after_foreground, before_foreground);
}

#[test]
fn manual_walk_handover_starts_internal_card_and_refuses_an_empty_diagnosis_once() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut slot = SlotScript::new();
    slot.bind_incarnation(102_421);
    let here = api::snapshot::WorldTile {
        x: 3200,
        z: 3200,
        level: 0,
    };
    let route_run = api::selected::RunKey {
        slot: 102_421,
        run: 7,
        session: 0,
    };
    let handover = crate::native::WalkHandover {
        outer: crate::native::OuterWalk {
            identity: crate::native::OuterIdentity::Manual { intent_seq: 9 },
            target: here,
            radius: 0,
            arrival: nav_planner::contract::ArrivalKind::Reach,
            avoid: Box::default(),
            cross: Box::default(),
            options: crate::native::WalkOptions::default(),
            allow_bank_fetch: false,
            prereq_allow: crate::native::PrereqAllow::default(),
        },
        entry: crate::native::HandoverEntry::NeedsStep(Arc::from([])),
        here,
    };
    slot.start_manual_walk_handover(
        "account",
        handover,
        Some(route_run),
        selected(),
        Arc::default(),
    )
    .unwrap();
    assert_eq!(settle(&mut slot), StartOutcome::Ready);
    assert_eq!(slot.state(), RunState::Running);
    assert_eq!(slot.manual_route_run(), Some(route_run));
    assert_eq!(slot.manual_route_bank_fetch(), Some(false));

    slot.on_is_up(false);
    assert_eq!(slot.manual_route_bank_fetch(), None);
    slot.on_is_up(true);
    slot.align_seat_session(Some(api::identity::SessionKey::new(
        api::identity::SlotKey::from_incarnation(route_run.slot).unwrap(),
        55,
    )));
    assert_eq!(slot.manual_route_run(), Some(route_run));
    assert_eq!(slot.manual_route_bank_fetch(), Some(false));

    let walk_run = slot.native_run().expect("internal WalkTo run is active");
    let mut retained = slot
        .retained
        .as_ref()
        .expect("manual WalkTo retained memory")
        .lock()
        .unwrap();
    assert!(retained.take_walk_handover(walk_run).is_none());
    drop(retained);

    // An empty gate diagnosis cannot prove arrival, even at the requested tile.
    tick(&mut slot);
    assert_eq!(slot.state(), RunState::Idle);
    assert_eq!(
        slot.lifecycle_receipt().map(|receipt| receipt.state),
        Some(crate::ScriptTerminalState::Failed),
    );
}
#[test]
fn card_refusal_entry_with_denied_global_returns_not_allowed() {
    if !api::test_support::game_data_available() {
        return;
    }
    use api::local_state::{
        AccountKey, ContentScope, DomainEdit, DomainIdentity, DomainLease, ErrorCode,
        LocalStatePort, StoreVersion, SubmitReceipt, WriteSettlement,
    };
    use api::prereq_knowledge::{CatalogRef, Fact, FactSource, RefusalObservation};
    use api::prereq_steps::{ActionableGate, ConsentSwitch};
    use api::quest_progress::EvidenceStamp;
    use api::selected::{ClientRevision, FamilyPreparation, QuestGate, RunKey, Truth};

    struct NoStore;
    impl LocalStatePort for NoStore {
        fn lease(&self, identity: &DomainIdentity) -> Result<DomainLease, ErrorCode> {
            Err(ErrorCode::NotReady {
                domain: identity.domain(),
            })
        }
        fn submit(&self, edit: DomainEdit) -> SubmitReceipt {
            SubmitReceipt::Refused(ErrorCode::Busy {
                domain: edit.identity().domain(),
            })
        }
        fn observe(&self, _: api::identity::RequestId) -> Option<WriteSettlement> {
            None
        }
    }
    impl crate::local_state::StatePort for NoStore {
        fn lease_version(&self, identity: &DomainIdentity) -> Result<StoreVersion, ErrorCode> {
            Err(ErrorCode::NotReady {
                domain: identity.domain(),
            })
        }
    }

    let selected_for_catalog = selected();
    let catalog = FamilyPreparation::run(move |worker| {
        selected_for_catalog.prepare_prereq_steps(worker).unwrap()
    })
    .unwrap()
    .join()
    .unwrap();
    let (row_index, row) = catalog
        .iter()
        .find(|(_, row)| row.consent == ConsentSwitch::PrereqDialogue)
        .expect("selected catalog has a dialogue prerequisite");
    let crossing = &row.crossings[0];
    let incarnation = 102_423;
    let route_run = RunKey {
        slot: incarnation,
        run: 7,
        session: 0,
    };
    let mut slot = SlotScript::new();
    slot.bind_incarnation(incarnation);
    slot.runtime_generation = route_run.run;
    let state = Arc::new(crate::local_state::SlotState::new(
        Arc::new(NoStore),
        AccountKey::try_new("local-289", "manual_card").unwrap(),
        ContentScope::try_new(ClientRevision::R289, "test-content").unwrap(),
    ));
    slot.bind_local_state(Arc::clone(&state));

    let gate = ActionableGate {
        gate: QuestGate::Window(row.establishes.clone()),
        truth: Truth::False,
        leg: 0,
        crossing: crossing.crossing,
    };
    let refusal = row.probe.refuse.first().expect("refusal probe");
    let observation = Arc::new(RefusalObservation {
        crossing: crossing.crossing,
        leg: 0,
        gates: vec![gate].into(),
        matched: CatalogRef {
            row: row_index,
            entry: 0,
        },
        fact: Fact {
            quest: row.establishes.quest.clone(),
            signal: row.establishes.signal.clone(),
            possible: refusal.proves,
            after: row.after_for(refusal.proves).unwrap(),
            refused: Some(row.establishes.values),
            source: FactSource::Refusal {
                row: row_index,
                entry: 0,
            },
            observed: EvidenceStamp {
                run: route_run,
                tick: 1,
                sequence: 1,
            },
        },
    });
    assert!(slot.record_gate_refusal(route_run, &observation));
    let before = state.prereq_snapshot();
    let handover = crate::native::WalkHandover {
        outer: crate::native::OuterWalk {
            identity: crate::native::OuterIdentity::Manual { intent_seq: 10 },
            target: crossing.crossing.to,
            radius: 0,
            arrival: nav_planner::contract::ArrivalKind::Reach,
            avoid: Box::default(),
            cross: Box::default(),
            options: crate::native::WalkOptions::default(),
            allow_bank_fetch: false,
            prereq_allow: crate::native::PrereqAllow {
                dialogue: false,
                quest_start: true,
            },
        },
        entry: crate::native::HandoverEntry::GateRefused(Arc::clone(&observation)),
        here: crossing.crossing.at,
    };
    slot.start_manual_walk_handover(
        "account",
        handover,
        Some(route_run),
        selected(),
        Arc::default(),
    )
    .unwrap();
    assert_eq!(settle(&mut slot), StartOutcome::Ready);
    tick(&mut slot);

    let terminal = slot.lifecycle_receipt().expect("denial is terminal");
    assert_eq!(terminal.state, crate::ScriptTerminalState::Failed);
    assert!(
        terminal.reason.contains("NotAllowed"),
        "the card preserves the typed consent refusal: {}",
        terminal.reason,
    );
    assert_eq!(state.prereq_snapshot(), before);
    assert!(
        !slot.live_native_owner(),
        "consent precedes every native handle"
    );
}

#[test]
fn manual_walk_memory_alias_follows_the_fact_writer_run() {
    if !api::test_support::game_data_available() {
        return;
    }
    use api::local_state::{
        AccountKey, ContentScope, DomainEdit, DomainIdentity, DomainLease, ErrorCode,
        LocalStatePort, StoreVersion, SubmitReceipt, WriteSettlement,
    };
    use api::prereq_knowledge::{CatalogRef, Fact, FactSource, RefusalObservation};
    use api::prereq_steps::{ActionableGate, CrossingId, CrossingKind};
    use api::quest_progress::EvidenceStamp;
    use api::selected::{
        ClientRevision, FactKey, InclusiveRange, QuestGate, RunKey, StageWindow, Truth,
    };

    struct NoStore;
    impl LocalStatePort for NoStore {
        fn lease(&self, identity: &DomainIdentity) -> Result<DomainLease, ErrorCode> {
            Err(ErrorCode::NotReady {
                domain: identity.domain(),
            })
        }
        fn submit(&self, edit: DomainEdit) -> SubmitReceipt {
            SubmitReceipt::Refused(ErrorCode::Busy {
                domain: edit.identity().domain(),
            })
        }
        fn observe(&self, _: api::identity::RequestId) -> Option<WriteSettlement> {
            None
        }
    }
    impl crate::local_state::StatePort for NoStore {
        fn lease_version(&self, identity: &DomainIdentity) -> Result<StoreVersion, ErrorCode> {
            Err(ErrorCode::NotReady {
                domain: identity.domain(),
            })
        }
    }

    let incarnation = 102_422;
    let route_run = RunKey {
        slot: incarnation,
        run: 7,
        session: 0,
    };
    let here = api::snapshot::WorldTile {
        x: 3200,
        z: 3200,
        level: 0,
    };
    let to = api::snapshot::WorldTile {
        x: 3201,
        z: 3200,
        level: 0,
    };
    let crossing = CrossingId {
        loc_id: 1,
        option: 0,
        at: here,
        takeoff: here,
        to,
        kind: CrossingKind::Door,
    };
    let quest = FactKey::new("manual-route-quest");
    let signal = FactKey::new("stage");
    let value = InclusiveRange {
        min: Some(1),
        max: Some(1),
    };
    let gate = ActionableGate {
        gate: QuestGate::Window(StageWindow {
            quest: quest.clone(),
            signal: signal.clone(),
            values: value,
        }),
        truth: Truth::False,
        leg: 0,
        crossing,
    };
    let observation = Arc::new(RefusalObservation {
        crossing,
        leg: 0,
        gates: vec![gate.clone()].into(),
        matched: CatalogRef { row: 0, entry: 0 },
        fact: Fact {
            quest: quest.clone(),
            signal: signal.clone(),
            possible: value,
            after: value,
            refused: Some(value),
            source: FactSource::Refusal { row: 0, entry: 0 },
            observed: EvidenceStamp {
                run: route_run,
                tick: 1,
                sequence: 1,
            },
        },
    });
    let handover = crate::native::WalkHandover {
        outer: crate::native::OuterWalk {
            identity: crate::native::OuterIdentity::Manual { intent_seq: 10 },
            target: to,
            radius: 0,
            arrival: nav_planner::contract::ArrivalKind::Reach,
            avoid: Box::default(),
            cross: Box::default(),
            options: crate::native::WalkOptions::default(),
            allow_bank_fetch: false,
            prereq_allow: crate::native::PrereqAllow {
                dialogue: true,
                quest_start: true,
            },
        },
        entry: crate::native::HandoverEntry::GateRefused(Arc::clone(&observation)),
        here,
    };

    let state = Arc::new(crate::local_state::SlotState::new(
        Arc::new(NoStore),
        AccountKey::try_new("local-289", "manual_route").unwrap(),
        ContentScope::try_new(ClientRevision::R289, "test-content").unwrap(),
    ));
    let mut slot = SlotScript::new();
    slot.bind_incarnation(incarnation);
    slot.bind_local_state(Arc::clone(&state));
    slot.start_manual_walk_handover(
        "account",
        handover,
        Some(route_run),
        selected(),
        Arc::default(),
    )
    .unwrap();
    assert_eq!(settle(&mut slot), StartOutcome::Ready);
    let walk_run = slot.native_run().expect("hidden WalkTo run");
    assert_ne!(walk_run, route_run);
    assert_eq!(slot.manual_route_run(), Some(route_run));

    assert!(slot.record_gate_refusal(route_run, &observation));
    let refused = state.prereq_snapshot();
    assert_eq!(refused.facts()[0].observed.run, route_run);
    assert_eq!(
        refused
            .observe(
                &gate.gate,
                EvidenceStamp {
                    run: route_run,
                    tick: 2,
                    sequence: 2,
                },
            )
            .unwrap()
            .truth,
        Truth::False,
        "denied repair retains the original manual refusal run",
    );

    assert!(state.record_prereq_fact(Fact {
        quest,
        signal,
        possible: value,
        after: value,
        refused: None,
        source: FactSource::Crossing {
            loc_id: crossing.loc_id,
            option: crossing.option,
            passed: true,
        },
        observed: EvidenceStamp {
            run: walk_run,
            tick: 3,
            sequence: 3,
        },
    }));
    slot.update_manual_route_run_from_fact_writer();
    let later_manual_run = slot.manual_route_run().expect("manual context run");
    assert_eq!(later_manual_run, walk_run);
    let learned = state.prereq_snapshot();
    let observed = learned
        .observe(
            &gate.gate,
            EvidenceStamp {
                run: later_manual_run,
                tick: 4,
                sequence: 4,
            },
        )
        .expect("later manual route selects the learned fact");
    assert_eq!(observed.truth, Truth::True);
    assert_eq!(observed.observed.unwrap().run, walk_run);
}

#[test]
fn slot_keeps_parked_native_run_and_resumes_after_dose() {
    if !api::test_support::game_data_available() {
        return;
    }
    use crate::native::{HostEffect, InteractionReceipt, NativePhase};
    use crate::survival::CurePoison;
    use api::condition::{BotCondition, CureDoses, FoodSummary, PoisonState, SessionMark};
    use api::snapshot::{GameSnapshot, ItemActionFamily, ItemContainer, ItemView, StatView};

    fn fact(tick: u64, poison: PoisonState, hp: u8, antipoison: u8) -> BotCondition {
        BotCondition {
            tick: u32::try_from(tick).unwrap(),
            session: SessionMark::Live,
            hp,
            hp_max: 99,
            hp_known: true,
            poison,
            poison_window: None,
            food: FoodSummary::default(),
            cures: CureDoses {
                antipoison,
                ..CureDoses::default()
            },
            quiet_since: None,
            poison_armed_at: None,
        }
    }
    fn dispatch(
        slot: &mut SlotScript,
        selected: &api::game_data::SelectedGameData,
        snapshot: &GameSnapshot,
        tick: u64,
        condition: BotCondition,
    ) {
        let mut driver = NullDriver::default();
        let mut context = ScriptCtx {
            driver: &mut driver,
            tick,
            here: Some((3200, 3200, 0)),
            walk: None,
            walk_with: None,
            inv: None,
            snapshot: Some(snapshot),
            obj_names: None,
            compiled: crate::CompiledTick {
                selected: Some(selected),
                condition: Some(condition),
                poison_unknown_pulse: Some(11),
                cure_poison: CurePoison::WhenNeeded,
                ..crate::CompiledTick::default()
            },
        };
        slot.on_game_tick(&mut context);
    }

    let selected = selected();
    let mut slot = SlotScript::new();
    slot.bind_incarnation(102_999);
    start(&mut slot, SettingsBag::new());
    assert_eq!(settle(&mut slot), StartOutcome::Ready);
    assert_eq!(slot.state(), RunState::Running);
    let run = slot.native_run().expect("compiled Gatherer run");
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_local_player(crate::quester::families::tests::local_player(
        api::WorldTile {
            x: 3200,
            z: 3200,
            level: 0,
        },
    ));
    snapshot.seed_world(api::snapshot::WorldStateView {
        map_base_x: 3200,
        map_base_z: 3200,
        ..Default::default()
    });
    snapshot.seed_inventory(Vec::new(), 28);
    snapshot.seed_stats(vec![StatView {
        index: 3,
        name: "hitpoints".into(),
        base: 99,
        effective: 60,
        xp: 0,
        used: true,
    }]);
    snapshot.seed_equipment(Vec::new());
    snapshot.seed_npcs(Vec::new());
    snapshot.seed_players(Vec::new());
    snapshot.seed_projectiles(Vec::new());
    snapshot.seed_hitmarks(api::snapshot::HitmarksView {
        marks: [api::snapshot::HitmarkView {
            value: 0,
            kind: 0,
            cycle: 0,
        }; 4],
        loop_cycle: 0,
    });
    snapshot.seed_varps(Vec::new());
    let onset = PoisonState::Onset {
        since: 1,
        q: Some(11),
        hit_since_line: false,
    };

    for tick in 1..=40 {
        snapshot.seed_tick(u32::try_from(tick).unwrap());
        dispatch(
            &mut slot,
            &selected,
            &snapshot,
            tick,
            fact(tick, onset, 5, 0),
        );
        let status = slot.native_status().expect("parked native status");
        assert_eq!(slot.state(), RunState::Running);
        assert!(slot.dispatch_open());
        assert_eq!(slot.native_run(), Some(run));
        assert_eq!(status.run, run);
        assert_eq!(status.phase, NativePhase::Waiting);
        assert!(status.failure.is_none());
        assert!(slot.lifecycle_receipt().is_none());
        assert!(slot.terminal_native_status.is_none());
    }

    let dose_id = crate::combat::guard::shared_tables()
        .unwrap()
        .potion(crate::combat::tables::PotionKind::Antipoison)
        .unwrap()
        .doses[0]
        .unwrap()
        .id;
    snapshot.seed_tick(41);
    snapshot.seed_inventory(
        vec![ItemView {
            def: api::ItemDefView {
                id: dose_id,
                name: Some("Antipoison".into()),
                stackable: false,
                members: false,
                base_value: 0,
                noted: false,
                certificate_link: -1,
                certificate_template: -1,
            },
            container: ItemContainer::Inventory,
            action_family: ItemActionFamily::Held,
            slot: 0,
            count: 1,
            actions: Vec::new(),
            component_id: 0,
        }],
        28,
    );
    dispatch(&mut slot, &selected, &snapshot, 41, fact(41, onset, 5, 1));
    let action = slot.take_native_action().expect("survival drink action");
    assert_eq!(action.run(), run);
    assert!(matches!(
        &action.effect,
        HostEffect::Interaction(crate::interact::InteractReq::Held { action, .. })
            if action == "Drink"
    ));
    let authority = action.authority();
    slot.complete_native_interaction(
        &authority,
        InteractionReceipt {
            request_id: authority.request_id().get(),
            evidence: api::quest_progress::EvidenceStamp {
                run,
                tick: 41,
                sequence: 41,
            },
            accepted: true,
            chat_since: 0,
        },
    );
    // The drink sent at tick 41 delays the player through ticks 42 and 43
    // (`consume_effects.rs2:124-126`, `PlayerOps.ts:376-378`). The runner
    // holds its work through the drink lock and resumes at tick 44.
    snapshot.seed_inventory(Vec::new(), 28);
    for tick in 42..=44 {
        snapshot.seed_tick(u32::try_from(tick).unwrap());
        dispatch(
            &mut slot,
            &selected,
            &snapshot,
            tick,
            fact(tick, PoisonState::Immune { until_lower: 80 }, 60, 0),
        );
        let status = slot.native_status().expect("resumed native status");
        assert_eq!(slot.state(), RunState::Running);
        assert!(slot.dispatch_open());
        assert_eq!(slot.native_run(), Some(run));
        assert_eq!(status.run, run);
        assert!(status.failure.is_none());
        assert!(slot.lifecycle_receipt().is_none());
        assert!(slot.terminal_native_status.is_none());
        if tick == 44 {
            assert_eq!(status.phase, NativePhase::Working);
        }
    }
}

#[test]
fn resume_consumes_the_takeover_for_a_step_that_continues() {
    if !api::test_support::game_data_available() {
        return;
    }
    struct InPlaceOwner;

    impl crate::native::NativeMachine for InPlaceOwner {
        type Args = ();
        type Output = ();

        fn begin(
            _: (),
            _: &mut crate::native::ActionContext<'_>,
        ) -> Result<Self, crate::native::ActionError> {
            Ok(Self)
        }

        fn poll(
            &mut self,
            _: &mut crate::native::ActionContext<'_>,
        ) -> std::task::Poll<Result<(), crate::native::ActionError>> {
            std::task::Poll::Pending
        }
    }

    struct InPlaceStep {
        watch: Option<crate::native::ManualTakeoverWatch>,
        owner: Option<crate::native::ActionHandle<InPlaceOwner>>,
        terminal_count: Arc<AtomicU64>,
    }

    impl Script for InPlaceStep {
        fn tick(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
            if self.watch.is_none() {
                self.watch = Some(crate::native::ManualTakeoverWatch::begin(&tick.cx));
            }
            if self.owner.is_none() {
                self.owner = Some(
                    tick.actions
                        .begin::<InPlaceOwner>((), &mut tick.cx)
                        .unwrap(),
                );
            }
            if self
                .watch
                .as_ref()
                .expect("the step records its first frame")
                .interrupted(&tick.cx)
            {
                self.terminal_count.fetch_add(1, Ordering::Relaxed);
                Ok(ScriptFlow::Complete)
            } else {
                Ok(ScriptFlow::Continue)
            }
        }
    }

    let terminal_count = Arc::new(AtomicU64::new(0));
    let mut slot = SlotScript::new();
    slot.bind_incarnation(102_421);
    slot.start_test_script(
        Box::new(InPlaceStep {
            watch: None,
            owner: None,
            terminal_count: Arc::clone(&terminal_count),
        }),
        Some(selected()),
    )
    .unwrap();

    tick(&mut slot);
    assert_eq!(slot.state(), RunState::Running);
    assert!(
        slot.live_native_owner(),
        "the fixture owns a live native action"
    );

    assert!(slot.observe_walk_outcome(1, crate::native::WalkCancelReason::UserInput, None));
    slot.pause();
    assert_eq!(slot.state(), RunState::Paused);
    slot.resume();
    assert_eq!(slot.state(), RunState::Running);
    tick(&mut slot);
    assert_eq!(
        terminal_count.load(Ordering::Relaxed),
        0,
        "Resume consumes the takeover before the continued step polls",
    );

    assert!(slot.observe_walk_outcome(2, crate::native::WalkCancelReason::UserInput, None));
    tick(&mut slot);
    assert_eq!(terminal_count.load(Ordering::Relaxed), 1);
    assert_eq!(slot.state(), RunState::Idle);
    tick(&mut slot);
    assert_eq!(
        terminal_count.load(Ordering::Relaxed),
        1,
        "the second takeover ends the step only once",
    );
}

#[test]
fn grinch_start_admits_one_compiled_gather_session_without_an_isolate() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut slot = SlotScript::new();
    slot.bind_incarnation(102_419);
    slot.start_compiled(
        "account",
        crate::CompiledId("Grinch"),
        Arc::new(SettingsBag::new()),
        selected(),
        Arc::default(),
        None,
    )
    .unwrap();
    assert_eq!(settle(&mut slot), StartOutcome::Ready);
    assert_eq!(slot.state(), RunState::Running);
    let owner = slot.seat_compiled_owner.expect("compiled Grinch owner");
    let seat = slot.seat.as_ref().expect("Grinch execution seat");
    assert_eq!(seat.session(), Some(owner));
    assert_eq!(seat.foreground(), Some(owner));
    tick(&mut slot);
    assert_eq!(slot.state(), RunState::Running);
    slot.stop();
    assert_eq!(slot.state(), RunState::Idle);
}

#[test]
fn expected_execution_stop_tickets_a_compiled_start_and_is_single_use() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut slot = SlotScript::new();
    slot.bind_incarnation(102_433);
    slot.start_compiled(
        "expected-stop",
        crate::CompiledId("Gatherer"),
        Arc::new(SettingsBag::new()),
        selected(),
        Arc::default(),
        None,
    )
    .unwrap();
    let observation = slot.surface_execution_observation();
    let execution = observation
        .execution
        .expect("compiled admission publishes an execution identity before Ready");
    assert_eq!(observation.state, RunState::Starting);

    let authorization = StopAuthorization {
        plan_id: 17,
        step_ordinal: 3,
        stop_ordinal: 1,
    };
    let ticket = slot
        .stop_expected_execution(&execution, authorization)
        .expect("the exact pending compiled execution can be retired");
    assert_eq!(ticket.execution, execution);
    let ended = slot.surface_execution_observation();
    assert!(ticket.matches_idle(&ended));
    assert_eq!(ended.retirement_ticket, Some(ticket));
    assert_eq!(
        slot.lifecycle_receipt().unwrap().state,
        ScriptTerminalState::Cancelled
    );
    assert_eq!(
        slot.stop_expected_execution(&execution, authorization),
        Err(ExpectedStopError::SubjectChanged),
        "the same ticket cannot authorize a duplicate Stop"
    );
}

fn grinch_slot_started_under_hold(incarnation: u64) -> SlotScript {
    let mut slot = SlotScript::new();
    slot.bind_incarnation(incarnation);
    // The previous frame's guardian hold stands when the card installs: the
    // host observes the lifecycle (install, arm) before it applies this
    // frame's hold (`script_observe.rs`).
    slot.seat_guardian_hold(true);
    slot.start_compiled(
        "account",
        crate::CompiledId("Grinch"),
        Arc::new(SettingsBag::new()),
        selected(),
        Arc::default(),
        None,
    )
    .unwrap();
    assert_eq!(settle(&mut slot), StartOutcome::Ready);
    slot
}

#[test]
fn compiled_install_under_the_guardian_hold_waits_and_is_admitted_on_release() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut slot = grinch_slot_started_under_hold(102_431);
    assert_eq!(slot.state(), RunState::Running);
    assert!(slot.seat.as_ref().expect("armed seat").held());
    assert_eq!(
        slot.seat_compiled_owner, None,
        "a held seat admits no compiled owner"
    );
    tick(&mut slot);
    assert_eq!(slot.state(), RunState::Running);
    assert_eq!(slot.seat_compiled_owner, None, "the hold still stands");

    slot.seat_guardian_hold(false);
    let owner = slot.seat_compiled_owner.expect("owner admitted on release");
    let seat = slot.seat.as_ref().expect("Grinch execution seat");
    assert!(!seat.held());
    assert_eq!(seat.session(), Some(owner));
    assert_eq!(seat.foreground(), Some(owner));
    tick(&mut slot);
    assert_eq!(slot.state(), RunState::Running);
    slot.stop();
    assert_eq!(slot.state(), RunState::Idle);
}

#[test]
fn compiled_install_under_the_guardian_hold_is_admitted_by_the_next_session_alignment() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut slot = grinch_slot_started_under_hold(102_432);
    let session = api::identity::SessionKey::new(
        api::identity::SlotKey::from_incarnation(102_432).unwrap(),
        slot.native_run().expect("compiled run").session,
    );
    slot.align_seat_session(Some(session));
    assert_eq!(slot.seat_compiled_owner, None, "the hold still stands");
    slot.seat_guardian_hold(false);
    slot.align_seat_session(Some(session));
    assert!(slot.seat_compiled_owner.is_some());
    slot.stop();
}

#[test]
fn stop_while_the_compiled_owner_waits_for_the_hold_cleans_up() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut slot = grinch_slot_started_under_hold(102_433);
    assert_eq!(slot.seat_compiled_owner, None);
    slot.stop();
    assert_eq!(slot.state(), RunState::Idle);
    assert!(slot.seat.is_none(), "Stop reaps the held seat");
    assert_eq!(slot.seat_compiled_owner, None);
    assert!(!slot.has_instance());
    // The release after Stop has nothing to admit.
    slot.seat_guardian_hold(false);
    assert_eq!(slot.seat_compiled_owner, None);
    assert!(slot.seat.is_none());
}

#[test]
fn grinch_inventory_blocked_error_retains_its_native_stop_reason() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut snapshot = gatherer_snapshot();
    snapshot.seed_ground_items(Vec::new());
    assert_eq!(snapshot.inventory().len(), 28);
    assert!(snapshot.inventory().iter().all(|item| item.def.id != 1959));
    let mut slot = SlotScript::new();
    slot.bind_incarnation(102_420);
    slot.start_compiled(
        "grinch-stop-reason",
        crate::CompiledId("Grinch"),
        Arc::new(SettingsBag::from_iter([(
            "items".into(),
            serde_json::json!(["1959"]),
        )])),
        selected(),
        Arc::default(),
        None,
    )
    .unwrap();
    assert_eq!(settle(&mut slot), StartOutcome::Ready);
    let run = slot.native_run().expect("the real compiled Grinch run");
    gatherer_tick(&mut slot, &snapshot, 1);
    assert_eq!(slot.state(), RunState::Error);
    assert!(slot.native_run().is_none());
    assert!(!slot.has_instance());
    assert!(!slot.has_native_actions());
    let reason = "inventory is full and contains no selected item to deposit";
    assert_eq!(slot.last_error(), Some(reason));
    let status = slot
        .native_status()
        .expect("a stopped native failure must retain its user-visible reason");
    assert_eq!(status.run, run);
    assert_eq!(status.card, crate::CompiledId("Grinch"));
    assert_eq!(status.phase, NativePhase::Blocked);
    let failure = status.failure.as_ref().expect("the typed stop failure");
    assert_eq!(failure.code.as_ref(), "inventory-blocked");
    assert_eq!(failure.message.as_ref(), reason);
    slot.stop();
    assert!(slot.native_status().is_none());
}

#[test]
fn large_catalogue_job_and_operator_start_both_complete() {
    if !api::test_support::game_data_available() {
        return;
    }
    use crate::preparation::{self, PreparationInput, PreparationKind};
    use api::identity::Scope;

    const SOURCE_BYTES: usize = 64 * 1024 * 1024;
    let source = vec![0_u8; SOURCE_BYTES];
    let (entered, started) = std::sync::mpsc::sync_channel(0);
    let (release, released) = std::sync::mpsc::sync_channel(0);
    let large = preparation::submit(
        PreparationKind::Catalogue,
        Scope::Process,
        PreparationInput::new(1, source.len(), 32 * 1024 * 1024, 32 * 1024 * 1024).unwrap(),
        move |_| {
            entered.send(()).unwrap();
            released.recv().unwrap();
            source.len()
        },
    )
    .unwrap();
    started
        .recv_timeout(Duration::from_secs(5))
        .expect("large catalogue entered the worker");
    let mut slot = SlotScript::new();
    slot.bind_incarnation(102_409);
    start(&mut slot, SettingsBag::new());
    assert_eq!(slot.state(), RunState::Starting);
    release.send(()).unwrap();
    assert_eq!(large.join().unwrap(), SOURCE_BYTES);
    assert_eq!(settle(&mut slot), StartOutcome::Ready);
    assert_eq!(slot.state(), RunState::Running);
}

#[test]
fn oversized_native_settings_have_a_typed_visible_refusal() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut slot = SlotScript::new();
    slot.bind_incarnation(102_411);
    let bag = SettingsBag::from_iter([(
        "oversized".into(),
        serde_json::Value::String("x".repeat(8 * 1024 * 1024)),
    )]);
    let error = slot
        .start_compiled(
            "account",
            crate::CompiledId("Gatherer"),
            Arc::new(bag),
            selected(),
            Arc::default(),
            None,
        )
        .expect_err("oversized settings must not enter the work ledger");
    assert_eq!(
        error,
        StartError::WorkRefused(api::work::SubmissionRefusal::InvalidArgument),
    );
    assert!(error.to_string().contains("preparation refused"));
    assert_eq!(slot.state(), RunState::Idle);
}

#[test]
fn native_card_policy_timing() {
    if !api::test_support::game_data_available() {
        return;
    }
    let _selected = selected();
    let mut slot = SlotScript::new();
    slot.bind_incarnation(102_410);
    let start_at = Instant::now();
    start(&mut slot, SettingsBag::new());
    assert_eq!(settle(&mut slot), StartOutcome::Ready);
    eprintln!("NATIVE_START_POLICY elapsed={:?}", start_at.elapsed());
    let restart_at = Instant::now();
    restart_and_settle(&mut slot, restart_at);
    eprintln!("NATIVE_RESTART_POLICY elapsed={:?}", restart_at.elapsed());
}

#[test]
fn settings_apply_only_publishes_a_nonzero_prepared_revision() {
    let mut output = Output::default();
    output.settings_applied(0);
    assert_eq!(output.applied, None);
    output.settings_applied(7);
    assert_eq!(output.applied.map(std::num::NonZeroU64::get), Some(7));
}

#[test]
fn invalid_gatherer_settings_leave_no_runnable_instance() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut slot = SlotScript::new();
    slot.bind_incarnation(10);
    slot.attach_source_identity("file:previous.ts");
    start(
        &mut slot,
        serde_json::from_value(serde_json::json!({"clueDuelPartner": 7})).unwrap(),
    );
    assert!(matches!(
        settle(&mut slot),
        StartOutcome::Rejected(StartError::Config(_))
    ));
    assert_eq!(slot.state(), RunState::Idle);
    assert_eq!(slot.source_identity(), Some("file:previous.ts"));
    assert!(slot.native_run().is_none());
    // A valid retry installs only its own fresh generation and uses no isolate.
    start(&mut slot, SettingsBag::new());
    assert_eq!(settle(&mut slot), StartOutcome::Ready);
    assert_eq!(slot.state(), RunState::Running);
    assert!(slot.surface.is_none());
    assert!(slot
        .start_surface(crate::surface::SurfaceStart {
            card: Arc::new(crate::surface::test_support::StubSurfaceCard),
            settings_bag: None,
            game_data: None,
            named_banks: Arc::default(),
            loadouts: Arc::default(),
            wilderness_rules: crate::surface::no_wilderness(),
        })
        .is_err());
}

#[test]
fn a_late_factory_reply_cannot_replace_a_new_run_after_stop() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut slot = SlotScript::new();
    slot.bind_incarnation(11);
    start(&mut slot, SettingsBag::new());
    // Keep the real worker handle so this test can force drain of a completed
    // old reply. In production Stop discards it, making resurrection impossible.
    let stale = slot.preparing.take().unwrap();
    slot.stop();
    start(&mut slot, SettingsBag::new());
    assert_eq!(settle(&mut slot), StartOutcome::Ready);
    let replacement = slot.native_run().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !stale.worker.is_finished() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    slot.preparing = Some(stale);
    slot.observe_lifecycle();
    assert_eq!(slot.native_run(), Some(replacement));
    assert_eq!(slot.state(), RunState::Running);
    assert!(slot.preparing.is_none());
}

#[test]
fn retained_memory_contention_refuses_without_blocking_shared_preparation() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut slot = SlotScript::new();
    slot.bind_incarnation(12);
    let retained = Arc::new(Mutex::new(RetainedMemory::default()));
    slot.retained = Some(Arc::clone(&retained));
    let held = retained.lock().unwrap();
    start(&mut slot, SettingsBag::new());
    assert!(matches!(
        settle(&mut slot),
        StartOutcome::Rejected(StartError::Unavailable(message))
            if message.contains("retained memory")
    ));
    assert!(slot.native_run().is_none());
    drop(held);
    start(&mut slot, SettingsBag::new());
    assert_eq!(settle(&mut slot), StartOutcome::Ready);
}

struct Receiver {
    apply: SettingsApply,
    acknowledge: Arc<AtomicU64>,
}
impl Script for Receiver {
    fn tick(&mut self, cx: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        cx.output.status(ScriptStatus {
            run: cx.cx.run(),
            card: crate::CompiledId("test"),
            phase: NativePhase::Working,
            active_settings: 1,
            pending_settings: None,
            fields: Arc::from([]),
            survival: crate::survival::SurvivalReport::default(),
            failure: None,
        });
        cx.output
            .settings_applied(self.acknowledge.load(Ordering::Relaxed));
        Ok(ScriptFlow::Continue)
    }
    fn configure(&mut self, next: Arc<PreparedConfig>) -> Result<SettingsApply, ConfigError> {
        next.get::<u64>()
            .ok_or_else(|| ConfigError::new("value", "type", "expected typed value"))?;
        Ok(self.apply)
    }
}

fn receiver(incarnation: u64, apply: SettingsApply) -> (SlotScript, Arc<AtomicU64>) {
    let acknowledge = Arc::new(AtomicU64::new(0));
    let mut slot = SlotScript::new();
    slot.bind_incarnation(incarnation);
    slot.start_test_script(
        Box::new(Receiver {
            apply,
            acknowledge: Arc::clone(&acknowledge),
        }),
        Some(selected()),
    )
    .unwrap();
    tick(&mut slot);
    (slot, acknowledge)
}

fn config(revision: u64, value: u64) -> Arc<PreparedConfig> {
    PreparedConfig::new(
        crate::CompiledId("test"),
        1,
        revision,
        Arc::new(SettingsBag::from_iter([("value".into(), value.into())])),
        value,
    )
}

#[test]
fn boundary_acknowledgement_never_applies_an_obsolete_or_restart_required_edit() {
    if !api::test_support::game_data_available() {
        return;
    }
    let (mut slot, acknowledge) = receiver(12, SettingsApply::PendingBoundary);
    let run = slot.native_run().unwrap();
    assert_eq!(
        slot.configure_compiled(config(2, 20), run),
        CompiledDelivery::PendingBoundary
    );
    let status = slot.native_status().unwrap();
    assert_eq!(
        (status.active_settings, status.pending_settings),
        (1, Some(2))
    );
    assert_eq!(
        slot.configure_compiled(config(3, 30), run),
        CompiledDelivery::PendingBoundary
    );
    acknowledge.store(2, Ordering::Relaxed);
    tick(&mut slot);
    let status = slot.native_status().unwrap();
    assert_eq!(
        (status.active_settings, status.pending_settings),
        (1, Some(3))
    );
    acknowledge.store(3, Ordering::Relaxed);
    tick(&mut slot);
    let status = slot.native_status().unwrap();
    assert_eq!((status.active_settings, status.pending_settings), (3, None));
    assert_eq!(
        slot.compiled.as_ref().unwrap().config.get::<u64>(),
        Some(&30)
    );

    let (mut restart, acknowledge) = receiver(13, SettingsApply::RestartRequired);
    let run = restart.native_run().unwrap();
    assert_eq!(
        restart.configure_compiled(config(2, 40), run),
        CompiledDelivery::RestartRequired
    );
    acknowledge.store(2, Ordering::Relaxed);
    tick(&mut restart);
    let status = restart.native_status().unwrap();
    assert_eq!(
        (status.active_settings, status.pending_settings),
        (1, Some(2))
    );
    restart.stop();
    assert!(restart.native_status().is_none());
    assert_eq!(
        restart.configure_compiled(config(3, 50), run),
        CompiledDelivery::Stale
    );
}

#[test]
fn configuration_fences_account_incarnation_revision_and_type_without_load_success() {
    if !api::test_support::game_data_available() {
        return;
    }
    let (mut alice, _) = receiver(20, SettingsApply::Applied);
    let (mut bob, _) = receiver(21, SettingsApply::Applied);
    let alice_run = alice.native_run().unwrap();
    let bob_run = bob.native_run().unwrap();
    assert_eq!(alice_run.run, bob_run.run);
    assert_eq!(
        bob.configure_compiled(config(2, 10), alice_run),
        CompiledDelivery::Stale
    );
    assert_eq!(
        alice.configure_compiled(config(2, 10), alice_run),
        CompiledDelivery::Applied
    );
    assert_eq!(
        bob.configure_compiled(config(2, 20), bob_run),
        CompiledDelivery::Applied
    );
    assert_eq!(
        alice.compiled.as_ref().unwrap().config.get::<u64>(),
        Some(&10)
    );
    assert_eq!(
        bob.compiled.as_ref().unwrap().config.get::<u64>(),
        Some(&20)
    );
    assert_eq!(
        alice.configure_compiled(config(2, 99), alice_run),
        CompiledDelivery::Stale
    );
    let bag = Arc::new(SettingsBag::from_iter([("value".into(), 99.into())]));
    let typed =
        PreparedConfig::for_test_card(crate::CompiledId("test"), 1, 3, Arc::clone(&bag), 99_u64);
    let invalid = PreparedConfig::for_test_card(
        typed.card(),
        typed.schema_version(),
        typed.revision(),
        bag,
        (),
    );
    assert!(matches!(
        alice.configure_compiled(invalid, alice_run),
        CompiledDelivery::Rejected(_)
    ));
    assert_eq!(
        alice.compiled.as_ref().unwrap().config.get::<u64>(),
        Some(&10)
    );
    assert!(!alice.post_settings_bag_fenced(&SettingsBag::new(), "compiled:test", alice_run.run));
}

#[test]
fn stale_factory_cleanup_contains_panics_and_runs_stop_once() {
    struct Panics(Arc<AtomicU64>);
    impl Script for Panics {
        fn tick(&mut self, _: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
            unreachable!()
        }
        fn on_stop(&mut self, _: StopReason) {
            self.0.fetch_add(1, Ordering::Relaxed);
            panic!("teardown panic");
        }
    }
    impl Drop for Panics {
        fn drop(&mut self) {
            panic!("destructor panic");
        }
    }
    let calls = Arc::new(AtomicU64::new(0));
    let owner = ScriptOwner(Some(Box::new(Panics(Arc::clone(&calls)))));
    std::thread::spawn(move || drop(owner)).join().unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[test]
fn discarded_preparation_contains_configuration_destructor_panics() {
    if !api::test_support::game_data_available() {
        return;
    }
    struct PanickingConfig(std::sync::mpsc::Sender<()>);
    impl Drop for PanickingConfig {
        fn drop(&mut self) {
            self.0.send(()).unwrap();
            panic!("configuration destructor panic");
        }
    }
    for finished in [false, true] {
        let (mut slot, _) = receiver(30, SettingsApply::Applied);
        let mut run = slot.compiled.take().unwrap();
        let (dropped, observed) = std::sync::mpsc::channel();
        run.config = PreparedConfig::new(
            crate::CompiledId("test"),
            1,
            1,
            Arc::default(),
            PanickingConfig(dropped),
        );
        let worker = preparation::submit(
            PreparationKind::Profile,
            api::identity::Scope::Slot(api::identity::SlotKey::from_incarnation(30).unwrap()),
            PreparationInput::new(0, 0, 1024, 1024).unwrap(),
            move |_| PreparationResult(Some(Ok(*run))),
        )
        .unwrap();
        if finished {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !worker.is_finished() {
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
        }
        slot.preparing = Some(Box::new(Preparation {
            generation: 0,
            worker,
        }));
        slot.stop();
        observed.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(slot.state(), RunState::Idle);
    }
}

#[test]
fn removal_notifies_the_native_script_once_with_removed_reason() {
    if !api::test_support::game_data_available() {
        return;
    }
    struct Removed(std::sync::mpsc::Sender<StopReason>);
    impl Script for Removed {
        fn tick(&mut self, _: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
            Ok(ScriptFlow::Continue)
        }
        fn on_stop(&mut self, reason: StopReason) {
            self.0.send(reason).unwrap();
        }
    }
    let (send, receive) = std::sync::mpsc::channel();
    let mut slot = SlotScript::new();
    slot.bind_incarnation(31);
    slot.start_test_script(Box::new(Removed(send)), Some(selected()))
        .unwrap();
    slot.stop_removed();
    assert_eq!(receive.recv().unwrap(), StopReason::Removed);
    drop(slot);
    assert!(receive.try_recv().is_err());
}

/// A Gatherer revision prepared exactly as a settings edit prepares it.
fn gatherer_config(revision: u64) -> Arc<PreparedConfig> {
    FamilyPreparation::run(move |worker| {
        prepare_config(
            worker,
            crate::CompiledId("Gatherer"),
            revision,
            Arc::new(SettingsBag::new()),
            selected(),
            Arc::default(),
            None,
        )
    })
    .unwrap()
    .join()
    .unwrap()
    .unwrap()
}

#[test]
fn prepared_settings_revision_is_independent_of_client_revision() {
    if !api::test_support::game_data_available() {
        return;
    }
    assert_eq!(selected().revision(), 289);
    for revision in [1, 37, 290] {
        let prepared = gatherer_config(revision);
        assert_eq!(prepared.revision(), revision);
        assert_eq!(prepared.card(), crate::CompiledId("Gatherer"));
    }
}

const PERMISSION_TEST_ID: crate::CompiledId = crate::CompiledId("SlotPermissionsTest");

struct PermissionReceiver;

impl Script for PermissionReceiver {
    fn tick(&mut self, _: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        Ok(ScriptFlow::Continue)
    }

    fn configure(&mut self, next: Arc<PreparedConfig>) -> Result<SettingsApply, ConfigError> {
        next.get::<()>()
            .ok_or_else(|| ConfigError::new("", "config-identity", "not permission fixture"))?;
        Ok(SettingsApply::Applied)
    }
}

fn start_permission_slot(slot: &mut SlotScript, bag: SettingsBag) {
    slot.start_compiled(
        "account",
        PERMISSION_TEST_ID,
        Arc::new(bag),
        selected(),
        Arc::default(),
        None,
    )
    .unwrap();
}

fn permission_config(revision: u64, allow: bool) -> Arc<PreparedConfig> {
    FamilyPreparation::run(move |worker| {
        prepare_config(
            worker,
            PERMISSION_TEST_ID,
            revision,
            Arc::new(
                serde_json::from_value(serde_json::json!({
                    "allow_teleports": allow,
                    "allow_wilderness": allow,
                    "allow_danger_zones": allow,
                }))
                .unwrap(),
            ),
            selected(),
            Arc::default(),
            None,
        )
    })
    .unwrap()
    .join()
    .unwrap()
    .unwrap()
}

#[test]
fn walk_permissions_capture_start_apply_restart_and_account_isolation() {
    if !api::test_support::game_data_available() {
        return;
    }
    const TEST_NAME: &str =
        "slot::compiled::tests::walk_permissions_capture_start_apply_restart_and_account_isolation";
    const CHILD_ENV: &str = "SCRIPT_SLOT_PERMISSION_TEST_CHILD";
    if std::env::var_os(CHILD_ENV).is_none() {
        let output =
            std::process::Command::new(std::env::current_exe().expect("unit-test executable path"))
                .args(["--exact", TEST_NAME, "--nocapture"])
                .env(CHILD_ENV, "1")
                .output()
                .expect("run isolated registered-card permission test");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "isolated permission test failed\nstdout: {stdout}\nstderr: {stderr}"
        );
        assert!(
            stdout.contains(&format!("test {TEST_NAME} ... ok")) && stdout.contains("1 passed"),
            "isolated permission test did not run exactly once\nstdout: {stdout}\nstderr: {stderr}"
        );
        return;
    }
    static CARDS: [crate::native::CompiledCard; 1] = [crate::native::CompiledCard {
        id: PERMISSION_TEST_ID,
        schema_version: 1,
        reads_schema_versions: &[],
        prepare: |_, revision, bag| {
            Ok(PreparedConfig::new(
                PERMISSION_TEST_ID,
                1,
                revision,
                bag,
                (),
            ))
        },
        create: |_, _, _| Ok(Box::new(PermissionReceiver)),
        ..crate::gatherer::CARD
    }];
    crate::registry::install_cards(&CARDS).unwrap();
    let mut alice = SlotScript::new();
    let mut bob = SlotScript::new();
    alice.bind_incarnation(81);
    bob.bind_incarnation(82);
    let initial = permission_config(1, true);
    start_permission_slot(&mut alice, initial.bag().clone());
    start_permission_slot(&mut bob, SettingsBag::new());
    assert_eq!(settle(&mut alice), StartOutcome::Ready);
    assert_eq!(settle(&mut bob), StartOutcome::Ready);
    assert_eq!(
        alice.native_walk_permissions(),
        Some(initial.walk_permissions())
    );
    assert_eq!(bob.native_walk_permissions(), Some(Default::default()));
    let revision = permission_config(2, false);
    let run = alice.native_run().unwrap();
    assert_eq!(
        alice.configure_compiled(revision.clone(), run),
        CompiledDelivery::Applied
    );
    assert_eq!(alice.native_walk_permissions(), Some(Default::default()));
    assert_eq!(
        bob.configure_compiled(permission_config(2, true), run),
        CompiledDelivery::Stale
    );
    assert_eq!(bob.native_walk_permissions(), Some(Default::default()));
    alice.compiled.as_mut().unwrap().pending = Some(PendingConfig {
        config: permission_config(3, true),
        boundary: false,
    });
    restart_and_settle(&mut alice, Instant::now());
    assert_eq!(
        alice.native_walk_permissions(),
        Some(revision.walk_permissions())
    );
    // An accepted boundary revision is re-offered through the new instance.
    alice.compiled.as_mut().unwrap().pending = Some(PendingConfig {
        config: permission_config(4, true),
        boundary: true,
    });
    restart_and_settle(&mut alice, Instant::now());
    assert_eq!(
        alice.native_walk_permissions(),
        Some(initial.walk_permissions())
    );
    alice.stop();
    assert_eq!(alice.native_walk_permissions(), None);
}

#[test]
fn walk_permissions_do_not_apply_before_matching_boundary_acknowledgement() {
    if !api::test_support::game_data_available() {
        return;
    }
    let (mut slot, acknowledge) = receiver(83, SettingsApply::PendingBoundary);
    let run = slot.native_run().unwrap();
    let bag = Arc::new(
        serde_json::from_value(serde_json::json!({
            "value": 20,
            "allow_teleports": true,
            "allow_wilderness": true,
            "allow_danger_zones": true,
        }))
        .unwrap(),
    );
    let config = PreparedConfig::new(crate::CompiledId("test"), 1, 2, bag, 20_u64);
    let granted = config.walk_permissions();
    assert_eq!(
        slot.configure_compiled(config, run),
        CompiledDelivery::PendingBoundary
    );
    assert_eq!(slot.native_walk_permissions(), Some(Default::default()));
    acknowledge.store(1, Ordering::Relaxed);
    tick(&mut slot);
    assert_eq!(slot.native_walk_permissions(), Some(Default::default()));
    acknowledge.store(2, Ordering::Relaxed);
    tick(&mut slot);
    assert_eq!(slot.native_walk_permissions(), Some(granted));
    assert!(granted.allow_teleports && granted.allow_wilderness && granted.allow_danger_zones);
}

fn restart_and_settle(slot: &mut SlotScript, now: Instant) {
    slot.restart_from_identity(now).unwrap();
    let deadline = now + Duration::from_secs(10);
    while slot.state() == RunState::Starting {
        assert!(Instant::now() < deadline, "compiled restart stalled");
        slot.observe_lifecycle();
        std::thread::yield_now();
    }
    assert_eq!(slot.state(), RunState::Running);
}

#[test]
fn watchdog_restarts_compiled_with_effective_not_pending_configuration() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut slot = SlotScript::new();
    slot.bind_incarnation(40);
    start(&mut slot, SettingsBag::new());
    assert_eq!(settle(&mut slot), StartOutcome::Ready);
    let old_run = slot.native_run().unwrap();
    let effective = Arc::clone(&slot.compiled.as_ref().unwrap().config);
    let restart_required = gatherer_config(2);
    slot.compiled.as_mut().unwrap().pending = Some(PendingConfig {
        config: Arc::clone(&restart_required),
        boundary: false,
    });
    let now = Instant::now();
    restart_and_settle(&mut slot, now);
    assert!(slot.native_run().unwrap().run > old_run.run);
    let current = slot.compiled.as_ref().unwrap();
    assert!(Arc::ptr_eq(&current.config, &effective));
    // Still pending, not dropped: only an operator restart applies it.
    assert!(current.pending.as_ref().is_some_and(
        |pending| !pending.boundary && Arc::ptr_eq(&pending.config, &restart_required)
    ));
    assert_eq!(slot.watchdog.last_recovery(), Some(now));
}

#[test]
fn watchdog_restart_reoffers_an_accepted_boundary_revision_to_the_new_instance() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut slot = SlotScript::new();
    slot.bind_incarnation(43);
    start(&mut slot, SettingsBag::new());
    assert_eq!(settle(&mut slot), StartOutcome::Ready);
    let accepted = gatherer_config(2);
    slot.compiled.as_mut().unwrap().pending = Some(PendingConfig {
        config: Arc::clone(&accepted),
        boundary: true,
    });
    restart_and_settle(&mut slot, Instant::now());
    // The replacement is created from the effective revision; the accepted
    // boundary revision goes through its configure receiver, which Gatherer
    // applies immediately. It is not silently discarded.
    let current = slot.compiled.as_ref().unwrap();
    assert!(Arc::ptr_eq(&current.config, &accepted));
    assert!(current.pending.is_none());
    assert_eq!(slot.native_settings_revision(), Some(2));
}

#[test]
fn blocked_native_work_never_automatically_restarts() {
    if !api::test_support::game_data_available() {
        return;
    }
    let (mut slot, _) = receiver(41, SettingsApply::Applied);
    let status = Arc::make_mut(
        slot.compiled
            .as_mut()
            .unwrap()
            .output
            .status
            .as_mut()
            .unwrap(),
    );
    status.phase = NativePhase::Blocked;
    status.failure = Some(ScriptFailure {
        code: Arc::from("test-blocked"),
        message: Arc::from("terminal blocked fixture"),
    });
    let blocked = slot.native_status().expect("terminal blocked status");
    assert_eq!(blocked.phase, NativePhase::Blocked);
    assert!(blocked.failure.is_some());
    let run = slot.native_run();
    let now = Instant::now();
    slot.watchdog.arm_fresh(now);
    assert_eq!(slot.state(), RunState::Running);
    assert!(
        !slot.dispatch_open(),
        "a terminal native failure closes gameplay dispatch"
    );
    assert!(
        !slot.watchdog.frozen(),
        "the restart guard must not rely on the watchdog freeze"
    );
    assert_eq!(
        slot.restart_from_identity(now)
            .expect_err("a terminal native failure must deny restart"),
        "watchdog restart cancelled: blocked"
    );
    assert_eq!(slot.native_run(), run);
    assert_eq!(
        slot.feed_watchdog(
            now + crate::watchdog::HARD_STALL,
            Some((1, 1, 0)),
            &[],
            false,
            true,
            &[],
        ),
        WatchdogAction::None,
    );
    assert!(
        slot.watchdog.frozen(),
        "a terminal native failure freezes watchdog deadlines"
    );
    assert_eq!(slot.native_run(), run);
    assert_eq!(slot.state(), RunState::Running);
}

#[test]
fn a_watchdog_recovery_hold_freezes_the_active_clock() {
    if !api::test_support::game_data_available() {
        return;
    }
    let (mut slot, _) = receiver(44, SettingsApply::Applied);
    let start = Instant::now();
    slot.watchdog.arm_fresh(start);
    slot.watchdog
        .stamp_game_packet_tick(start + crate::watchdog::WEDGE);
    assert_eq!(
        slot.watchdog.observe(start + crate::watchdog::WEDGE, true),
        WatchdogAction::RequestAnchor
    );
    assert!(slot.watchdog.holds_script_actions());
    slot.sync_compiled_clue(false);
    let now = Instant::now();
    assert_eq!(
        slot.native_runtime.clock.now(now + Duration::from_secs(60)),
        slot.native_runtime.clock.now(now),
        "recovery-hold time must not spend family deadlines"
    );
}

#[test]
fn operator_pause_and_guardian_hold_freeze_the_native_waiter_clock() {
    if !api::test_support::game_data_available() {
        return;
    }
    for held in [false, true] {
        let (mut slot, _) = receiver(45 + u64::from(held), SettingsApply::Applied);
        slot.sync_compiled_clue(false);
        assert!(slot.native_runtime.clock.is_eligible());
        if held {
            slot.sync_compiled_clue(true);
        } else {
            slot.pause();
        }
        assert!(!slot.native_runtime.clock.is_eligible());
        let now = Instant::now();
        assert_eq!(
            slot.native_runtime.clock.now(now + Duration::from_secs(60)),
            slot.native_runtime.clock.now(now),
            "pause and hold cannot spend the Select core's active-time bound"
        );
        if !held {
            slot.resume();
        }
        slot.sync_compiled_clue(false);
        assert!(slot.native_runtime.clock.is_eligible());
    }
}

struct Park;
impl crate::native::NativeMachine for Park {
    type Args = ();
    type Output = ();
    fn begin(_: (), _: &mut ActionContext<'_>) -> Result<Self, crate::native::ActionError> {
        Ok(Self)
    }
    fn poll(
        &mut self,
        _: &mut ActionContext<'_>,
    ) -> std::task::Poll<Result<(), crate::native::ActionError>> {
        std::task::Poll::Pending
    }
    fn cancel(&mut self) {}
}

struct RelogFrame {
    run: RunKey,
    evidence: EvidenceStamp,
    old_action: Option<std::task::Poll<Result<(), crate::native::ActionError>>>,
    stale_walk: Option<Result<(), crate::native::ActionError>>,
}

/// Parks one native action, then after a relog polls that handle and tries
/// a walk fenced by the pre-relog evidence.
struct Relog {
    frames: std::sync::mpsc::Sender<RelogFrame>,
    first: Option<EvidenceStamp>,
    handle: Option<crate::native::ActionHandle<Park>>,
}

impl Script for Relog {
    fn tick(&mut self, cx: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        let mut frame = RelogFrame {
            run: cx.cx.run(),
            evidence: cx.cx.evidence(),
            old_action: None,
            stale_walk: None,
        };
        match (&self.handle, self.first) {
            (None, _) => {
                self.first = Some(cx.cx.evidence());
                self.handle = Some(cx.actions.begin::<Park>((), &mut cx.cx).unwrap());
            }
            (Some(handle), Some(first)) => {
                frame.old_action = Some(cx.actions.poll(handle, &mut cx.cx));
                let request = crate::native::WalkRequest {
                    dialogue_prefer: None,
                    target: api::WorldTile {
                        x: 1,
                        z: 1,
                        level: 0,
                    },
                    candidate_goals: None,
                    loc_id: None,
                    radius: 0,
                    arrival: nav_planner::contract::ArrivalKind::Reach,
                    options: crate::native::WalkOptions::default(),
                    required_after: first,
                    evidence: None,
                    cross: Vec::new().into_boxed_slice(),
                    avoid: Vec::new().into_boxed_slice(),
                    protect: false,
                    food_guard: false,
                    cure_guard: false,
                    allow: Default::default(),
                };
                frame.stale_walk = Some(
                    cx.actions
                        .begin::<crate::native::walk::Walk>(request, &mut cx.cx)
                        .map(drop),
                );
            }
            (Some(_), None) => unreachable!("the first frame is recorded with the handle"),
        }
        self.frames.send(frame).unwrap();
        Ok(ScriptFlow::Continue)
    }
}

#[test]
fn a_relog_advances_the_compiled_session_and_fences_pre_relog_evidence() {
    if !api::test_support::game_data_available() {
        return;
    }
    let (frames, received) = std::sync::mpsc::channel();
    let mut slot = SlotScript::new();
    slot.bind_incarnation(45);
    slot.start_test_script(
        Box::new(Relog {
            frames,
            first: None,
            handle: None,
        }),
        Some(selected()),
    )
    .unwrap();
    tick(&mut slot);
    let before = received.try_recv().unwrap();
    assert_eq!(slot.native_run(), Some(before.run));

    slot.reconnect_session_work();
    slot.on_is_up(true);
    assert_eq!(slot.state(), RunState::Running);
    tick(&mut slot);
    let after = received.try_recv().unwrap();

    assert_eq!(
        (after.run.slot, after.run.run),
        (before.run.slot, before.run.run)
    );
    assert_ne!(
        after.run.session, before.run.session,
        "the reconnect is a new session of the same run"
    );
    assert_eq!(slot.native_run(), Some(after.run));
    assert!(
        !after.evidence.meets(before.evidence),
        "pre-reconnect evidence cannot satisfy a post-reconnect freshness floor"
    );
    assert_eq!(
        after.old_action,
        Some(std::task::Poll::Ready(Err(
            crate::native::ActionError::Stale
        )))
    );
    assert_eq!(
        after.stale_walk,
        Some(Err(crate::native::ActionError::Stale)),
        "a walk fenced by the dropped session's evidence is stale"
    );
}

fn gatherer_snapshot() -> api::snapshot::GameSnapshot {
    gatherer_snapshot_for_resource("normal", 1)
}

fn gatherer_snapshot_for_resource(
    resource: &'static str,
    level: i32,
) -> api::snapshot::GameSnapshot {
    FamilyPreparation::run(move |families| {
        let selected = selected();
        let mut cx = PrepareContext {
            zones: None,
            revision: api::selected::ClientRevision::R289,
            selected,
            banks: Arc::default(),
            families,
        };
        crate::gatherer::test_full_pack_fixture(&mut cx, resource, level)
            .unwrap()
            .1
    })
    .unwrap()
    .join()
    .unwrap()
}

fn gatherer_tick(slot: &mut SlotScript, snapshot: &api::snapshot::GameSnapshot, tick: u32) {
    gatherer_tick_with_bank(slot, snapshot, tick, None);
}

fn gatherer_tick_with_bank(
    slot: &mut SlotScript,
    snapshot: &api::snapshot::GameSnapshot,
    tick: u32,
    bank: Option<&api::bank_memory::BankMemory>,
) {
    slot.on_game_tick(&mut ScriptCtx {
        driver: &mut NullDriver::default(),
        tick: u64::from(tick),
        here: snapshot.local_player().map(|local| {
            let tile = local.player.actor.tile;
            (tile.x, tile.z, tile.level)
        }),
        walk: None,
        walk_with: None,
        inv: None,
        snapshot: Some(snapshot),
        obj_names: None,
        compiled: crate::CompiledTick {
            bank_memory: bank,
            ..Default::default()
        },
    });
}

fn gatherer_slot(incarnation: u64) -> SlotScript {
    gatherer_slot_with_knife(incarnation, false)
}

fn gatherer_slot_with_knife(incarnation: u64, knife: bool) -> SlotScript {
    let mut slot = SlotScript::new();
    slot.bind_incarnation(incarnation);
    let mut bag = SettingsBag::new();
    bag.insert("disposition".into(), serde_json::json!("Power"));
    bag.insert("deathPolicy".into(), serde_json::json!("Stop"));
    bag.insert("buyTools".into(), serde_json::json!(false));
    if knife {
        bag.insert("tickMethod".into(), serde_json::json!("Knife"));
        bag.insert("woodcuttingResources".into(), serde_json::json!(["oak"]));
    }
    slot.start_compiled(
        "gatherer-lifecycle",
        crate::CompiledId("Gatherer"),
        Arc::new(bag),
        selected(),
        Arc::default(),
        None,
    )
    .unwrap();
    assert_eq!(settle(&mut slot), StartOutcome::Ready);
    slot
}

#[test]
fn gatherer_bank_seen_status_demotes_to_a_saved_hint_after_relog() {
    if !api::test_support::game_data_available() {
        return;
    }
    use api::bank_memory::{BankMemory, FrameEvent};
    use api::snapshot::ItemContainer;

    let mut snapshot = gatherer_snapshot();
    snapshot.seed_inventory(Vec::new(), 28);
    let mut row = snapshot.equipment()[0].clone();
    row.container = ItemContainer::Bank;
    row.count = 2;
    snapshot.seed_main_modal(10, Vec::new());
    snapshot.seed_bank_observation(5382, 1, Some(vec![row]), Vec::new());
    let mut memory = BankMemory::default();
    let observed_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        - 3 * 86_400;
    assert_eq!(memory.track(&snapshot, observed_at), FrameEvent::Opened);
    let mut slot = gatherer_slot(93);
    let bank_seen = |slot: &SlotScript| {
        let status = slot
            .native_status()
            .expect("published native Gatherer status");
        let field = status
            .fields
            .iter()
            .find(|field| field.key == "bank_seen")
            .expect("the shared status projection includes bank_seen");
        let crate::native::StatusValue::Text(value) = &field.value else {
            panic!("bank_seen is a typed text field");
        };
        Arc::clone(value)
    };
    gatherer_tick_with_bank(&mut slot, &snapshot, 1, Some(&memory));
    assert_eq!(bank_seen(&slot).as_ref(), "Session, 3 days ago, 1 rows");
    let before = slot.native_run().expect("the compiled run is active");

    memory.relogged();
    snapshot.seed_main_modal(-1, Vec::new());
    snapshot.seed_bank_observation(-1, 2, None, Vec::new());
    slot.reconnect_session_work();
    slot.on_is_up(true);
    gatherer_tick_with_bank(&mut slot, &snapshot, 2, Some(&memory));
    assert_ne!(
        slot.native_run()
            .expect("the rekeyed run is active")
            .session,
        before.session,
    );
    assert_eq!(
        bank_seen(&slot).as_ref(),
        "Hint (saved), 3 days ago, 1 rows"
    );
    slot.stop();
}

#[test]
fn builtin_gatherer_knife_permission_requires_the_live_compiled_run() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut gatherer = gatherer_slot(0x544d_5801);
    let first = gatherer.native_run().unwrap();
    let (other, _) = receiver(0x544d_5802, SettingsApply::Applied);
    let foreign = other.native_run().unwrap();
    assert!(gatherer.is_builtin_gatherer_run(first));
    assert!(!gatherer.is_builtin_gatherer_run(foreign));
    assert!(!other.is_builtin_gatherer_run(foreign));
    assert!(!other.is_builtin_gatherer_run(first));

    gatherer.pause();
    assert!(!gatherer.is_builtin_gatherer_run(first));
    gatherer.resume();
    assert!(gatherer.is_builtin_gatherer_run(first));
    restart_and_settle(&mut gatherer, Instant::now());
    let restarted = gatherer.native_run().unwrap();
    assert_ne!(first, restarted);
    assert!(!gatherer.is_builtin_gatherer_run(first));
    assert!(gatherer.is_builtin_gatherer_run(restarted));
    gatherer.stop();
    assert!(!gatherer.is_builtin_gatherer_run(restarted));
}

fn take_gatherer_drop_actions(slot: &mut SlotScript) -> Vec<crate::native::HostAction> {
    let mut actions = Vec::with_capacity(5);
    while let Some(action) = slot.take_native_action() {
        assert!(
            matches!(
                &action.effect,
                crate::native::HostEffect::Interaction(crate::interact::InteractReq::Held {
                    action,
                    slot: Some(_),
                    ..
                }) if action == "Drop"
            ),
            "full inventory must enter disposal before gathering"
        );
        assert!(action.authority().live());
        actions.push(action);
    }
    actions
}

fn queue_gatherer_drop(
    slot: &mut SlotScript,
    snapshot: &api::snapshot::GameSnapshot,
    first_tick: u32,
) -> (u32, Vec<crate::native::HostAction>) {
    for tick in first_tick..first_tick + 16 {
        gatherer_tick(slot, snapshot, tick);
        if slot.has_native_actions() {
            let actions = take_gatherer_drop_actions(slot);
            assert_eq!(actions.len(), 5, "the full pack queues one five-drop batch");
            return (tick, actions);
        }
    }
    panic!(
        "Gatherer never queued its full-pack disposal: {:?}",
        slot.native_status()
    );
}

#[test]
fn gatherer_equips_with_the_observed_tool_action_before_gathering() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut snapshot = gatherer_snapshot();
    let mut stats = snapshot.stats().to_vec();
    stats.push(api::snapshot::StatView {
        index: 0,
        name: "attack".into(),
        base: 1,
        effective: 1,
        xp: 0,
        used: true,
    });
    snapshot.seed_stats(stats);
    let equipped = snapshot.equipment()[0].clone();
    let mut held = equipped.clone();
    held.container = api::snapshot::ItemContainer::Inventory;
    held.actions = vec![Some("Wield".into()), Some("Drop".into())];
    snapshot.seed_equipment(Vec::new());
    snapshot.seed_inventory(vec![held.clone()], 28);
    let mut slot = gatherer_slot(92);
    let mut equip_tick = None;
    for tick in 1..17 {
        gatherer_tick(&mut slot, &snapshot, tick);
        if let Some(action) = slot.take_native_action() {
            let crate::native::HostEffect::Interaction(crate::interact::InteractReq::Held {
                name,
                action: operation,
                ..
            }) = &action.effect
            else {
                panic!("gathering must wait for observed equipment");
            };
            assert_eq!(name, held.def.name.as_ref().unwrap());
            assert!(
                held.actions
                    .iter()
                    .flatten()
                    .any(|candidate| candidate == operation),
                "equip request must resolve an available operation, got {operation}"
            );
            assert_ne!(operation, "Drop", "the tool is protected");
            equip_tick = Some(tick);
            assert!(
                !slot.has_native_actions(),
                "wear-only acquisition must not also queue a bank operation",
            );
            break;
        }
    }
    let tick = equip_tick.expect("held usable tool must enter equipment admission");
    gatherer_tick(&mut slot, &snapshot, tick + 1);
    assert!(
        !slot.has_native_actions(),
        "dispatch is not observed equipment"
    );
    snapshot.seed_equipment(vec![equipped]);
    snapshot.seed_inventory(Vec::new(), 28);
    for next in tick + 2..tick + 10 {
        gatherer_tick(&mut slot, &snapshot, next);
        if let Some(action) = slot.take_native_action() {
            assert!(
                matches!(
                    action.effect,
                    crate::native::HostEffect::Walk(_)
                        | crate::native::HostEffect::Interaction(
                            crate::interact::InteractReq::Loc { .. }
                        )
                ),
                "observed equipment must advance to a resource, not repeat equip"
            );
            slot.stop();
            return;
        }
    }
    panic!("observed equipment must release gathering admission");
}

#[test]
fn gatherer_slot_stop_pause_and_watchdog_revoke_every_undrained_drop() {
    if !api::test_support::game_data_available() {
        return;
    }
    let snapshot = gatherer_snapshot();
    for boundary in 0..3 {
        let mut slot = gatherer_slot(80 + boundary);
        let (tick, actions) = queue_gatherer_drop(&mut slot, &snapshot, 1);
        let old_run = slot.native_run().unwrap();
        match boundary {
            0 => slot.stop(),
            1 => slot.pause(),
            2 => restart_and_settle(&mut slot, Instant::now()),
            _ => unreachable!(),
        }
        assert!(actions.iter().all(|action| !action.authority().live()));
        assert!(
            slot.take_native_action().is_none(),
            "old queued drops must never drain"
        );
        if boundary == 0 {
            assert!(!slot.has_native_actions());
            continue;
        }
        if boundary == 1 {
            slot.resume();
        } else {
            assert_ne!(slot.native_run().unwrap(), old_run);
        }
        let (_, fresh) = queue_gatherer_drop(&mut slot, &snapshot, tick + 1);
        assert!(fresh.iter().all(|action| action.authority().live()));
        assert!(actions.iter().all(|action| !action.authority().live()));
        slot.stop();
        assert!(fresh.iter().all(|action| !action.authority().live()));
    }
}

#[test]
fn gatherer_session_change_replans_drop_from_observation_not_old_authority() {
    if !api::test_support::game_data_available() {
        return;
    }
    let snapshot = gatherer_snapshot();
    let mut slot = gatherer_slot(84);
    let (tick, actions) = queue_gatherer_drop(&mut slot, &snapshot, 1);
    let old_run = slot.native_run().unwrap();
    slot.reconnect_session_work();
    slot.on_is_up(true);
    assert!(actions.iter().all(|action| !action.authority().live()));
    assert!(slot.take_native_action().is_none());
    let (_, fresh) = queue_gatherer_drop(&mut slot, &snapshot, tick + 1);
    let new_run = slot.native_run().unwrap();
    assert_eq!((new_run.slot, new_run.run), (old_run.slot, old_run.run));
    assert_ne!(new_run.session, old_run.session);
    assert!(fresh
        .iter()
        .all(|action| action.authority().run() == new_run));
    assert!(actions.iter().all(|action| !action.authority().live()));
    slot.stop();
}

#[test]
fn gatherer_stop_policy_death_cancels_undrained_drop() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut snapshot = gatherer_snapshot();
    let mut slot = gatherer_slot(85);
    let (tick, actions) = queue_gatherer_drop(&mut slot, &snapshot, 1);
    snapshot.seed_chat_lines(vec![api::snapshot::ChatLineView {
        type_: 0,
        username: None,
        text: "Oh dear, you are dead!".into(),
        sequence: 1,
    }]);
    gatherer_tick(&mut slot, &snapshot, tick + 1);
    assert!(actions.iter().all(|action| !action.authority().live()));
    assert!(slot.take_native_action().is_none());
    let status = slot.native_status().unwrap();
    assert_eq!(status.phase, NativePhase::Blocked);
    let failure = status.failure.as_ref().unwrap();
    assert_eq!(failure.code.as_ref(), "died");
    gatherer_tick(&mut slot, &snapshot, tick + 2);
    assert!(
        !slot.has_native_actions(),
        "latched death cannot resume disposal"
    );
    slot.stop();
}

#[test]
fn gatherer_active_gather_allocates_nothing_on_one_thousand_unchanged_polls() {
    if !api::test_support::game_data_available() {
        return;
    }
    assert_gatherer_unchanged_poll_allocations(false);
    assert_gatherer_unchanged_poll_allocations(true);
}

fn assert_gatherer_unchanged_poll_allocations(knife: bool) {
    let mut snapshot = if knife {
        gatherer_snapshot_for_resource("oak", 15)
    } else {
        gatherer_snapshot()
    };
    snapshot.seed_inventory(Vec::new(), 28);
    if knife {
        snapshot.seed_inventory(
            [946, 1511]
                .into_iter()
                .enumerate()
                .map(|(slot, id)| api::snapshot::ItemView {
                    def: crate::quester::families::tests::def(
                        id,
                        if id == 946 { "Knife" } else { "Logs" },
                    ),
                    container: api::snapshot::ItemContainer::Inventory,
                    action_family: api::snapshot::ItemActionFamily::Held,
                    slot: slot as i32,
                    count: 1,
                    actions: vec![],
                    component_id: 3214,
                })
                .collect(),
            28,
        );
    }
    let mut player = snapshot.local_player().unwrap().clone();
    player.player.actor.animation = 879;
    snapshot.seed_local_player(player);
    let mut slot = gatherer_slot_with_knife(if knife { 87 } else { 86 }, knife);
    let mut clicked_at = None;
    for tick in 1..17 {
        gatherer_tick(&mut slot, &snapshot, tick);
        if let Some(action) = slot.take_native_action() {
            assert!(matches!(
                action.effect,
                crate::native::HostEffect::Interaction(crate::interact::InteractReq::Loc { .. })
            ));
            let authority = action.authority();
            slot.complete_native_interaction(
                &authority,
                crate::native::InteractionReceipt {
                    request_id: action.request_id.get(),
                    evidence: EvidenceStamp {
                        run: authority.run(),
                        tick: u64::from(tick),
                        sequence: u64::from(tick),
                    },
                    accepted: true,
                    chat_since: 0,
                },
            );
            clicked_at = Some(tick);
            break;
        }
    }
    let first = clicked_at.expect("ready empty pack must click a real catalog tree") + 1;
    gatherer_tick(&mut slot, &snapshot, first);
    let allocations = allocation_counter::measure(|| {
        for tick in first + 1..first + 1001 {
            gatherer_tick(&mut slot, &snapshot, tick);
        }
    })
    .count_total;
    assert_eq!(
        allocations, 0,
        "unchanged animated gathering must not allocate"
    );
    assert!(
        !slot.has_native_actions(),
        "no extra click without a transition"
    );
    assert_eq!(slot.native_status().unwrap().phase, NativePhase::Working);
    println!("Gatherer steady polls=1000 allocations={allocations}");
    slot.stop();
}

#[test]
fn gatherer_delayed_drops_replan_after_two_ticks_without_assuming_progress() {
    if !api::test_support::game_data_available() {
        return;
    }
    let snapshot = gatherer_snapshot();
    let mut slot = gatherer_slot(87);
    let (tick, actions) = queue_gatherer_drop(&mut slot, &snapshot, 1);
    let mut sent_slots = Vec::new();
    for action in actions {
        sent_slots.push(complete_gatherer_drop(&mut slot, action, tick, None));
    }
    gatherer_tick(&mut slot, &snapshot, tick + 1);
    assert!(
        !slot.has_native_actions(),
        "accepted writes are still awaiting observation"
    );
    gatherer_tick(&mut slot, &snapshot, tick + 2);
    let mut resent_slots = Vec::new();
    while let Some(action) = slot.take_native_action() {
        if let crate::native::HostEffect::Interaction(crate::interact::InteractReq::Held {
            slot: Some(index),
            ..
        }) = action.effect
        {
            resent_slots.push(index);
        }
    }
    assert_eq!(
        resent_slots, sent_slots,
        "unsettled slots must be re-planned, not blocked after three polls"
    );
    assert_eq!(slot.native_status().unwrap().phase, NativePhase::Working);
    slot.stop();
}

fn complete_gatherer_drop(
    slot: &mut SlotScript,
    action: crate::native::HostAction,
    tick: u32,
    refused_slot: Option<i32>,
) -> i32 {
    let index = match &action.effect {
        crate::native::HostEffect::Interaction(crate::interact::InteractReq::Held {
            slot: Some(index),
            ..
        }) => *index,
        _ => panic!("expected slot-exact drop"),
    };
    let authority = action.authority();
    slot.complete_native_interaction(
        &authority,
        crate::native::InteractionReceipt {
            request_id: action.request_id.get(),
            evidence: EvidenceStamp {
                run: authority.run(),
                tick: u64::from(tick),
                sequence: u64::from(tick),
            },
            accepted: refused_slot != Some(index),
            chat_since: 0,
        },
    );
    index
}

fn accept_gatherer_drop_actions(
    slot: &mut SlotScript,
    actions: Vec<crate::native::HostAction>,
    tick: u32,
    refused_slot: Option<i32>,
) -> Vec<i32> {
    let mut slots = Vec::with_capacity(actions.len());
    for action in actions {
        slots.push(complete_gatherer_drop(slot, action, tick, refused_slot));
    }
    slots
}

fn accept_gatherer_drops(slot: &mut SlotScript, tick: u32, refused_slot: Option<i32>) -> Vec<i32> {
    let mut slots = Vec::new();
    while let Some(action) = slot.take_native_action() {
        slots.push(complete_gatherer_drop(slot, action, tick, refused_slot));
    }
    slots
}

#[test]
fn gatherer_rejected_drop_replans_only_its_slot_then_observes_late_settlement() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut snapshot = gatherer_snapshot();
    let mut slot = gatherer_slot(88);
    let (tick, actions) = queue_gatherer_drop(&mut slot, &snapshot, 1);
    assert_eq!(
        accept_gatherer_drop_actions(&mut slot, actions, tick, Some(2)),
        [0, 1, 2, 3, 4]
    );
    gatherer_tick(&mut slot, &snapshot, tick + 1);
    assert_eq!(accept_gatherer_drops(&mut slot, tick + 1, None), [2]);
    let rows = snapshot
        .inventory()
        .iter()
        .filter(|row| row.slot > 4)
        .cloned()
        .collect();
    snapshot.seed_inventory(rows, 28);
    gatherer_tick(&mut slot, &snapshot, tick + 2);
    assert_eq!(
        accept_gatherer_drops(&mut slot, tick + 2, None),
        [5, 6, 7, 8, 9]
    );
    assert_eq!(slot.native_status().unwrap().phase, NativePhase::Working);
    slot.stop();
}

#[test]
fn gatherer_three_unsettled_rounds_block_without_counting_dispatch_as_progress() {
    if !api::test_support::game_data_available() {
        return;
    }
    let snapshot = gatherer_snapshot();
    let mut slot = gatherer_slot(89);
    let (tick, actions) = queue_gatherer_drop(&mut slot, &snapshot, 1);
    assert_eq!(
        accept_gatherer_drop_actions(&mut slot, actions, tick, None),
        [0, 1, 2, 3, 4]
    );
    for round in 1..=2 {
        gatherer_tick(&mut slot, &snapshot, tick + round * 2 - 1);
        assert!(!slot.has_native_actions());
        gatherer_tick(&mut slot, &snapshot, tick + round * 2);
        assert_eq!(
            accept_gatherer_drops(&mut slot, tick + round * 2, None),
            [0, 1, 2, 3, 4]
        );
    }
    gatherer_tick(&mut slot, &snapshot, tick + 5);
    gatherer_tick(&mut slot, &snapshot, tick + 6);
    assert!(!slot.has_native_actions());
    let status = slot.native_status().unwrap();
    assert_eq!(status.phase, NativePhase::Blocked);
    let failure = status.failure.as_ref().unwrap();
    assert_eq!(failure.code.as_ref(), "inventory-blocked");
    slot.stop();
}

#[test]
fn gatherer_full_pack_chat_modal_consumes_one_of_five_packets() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut snapshot = gatherer_snapshot();
    snapshot.seed_chat_modal(123, vec!["Your inventory is too full.".into()]);
    let mut slot = gatherer_slot(90);
    for tick in 1..17 {
        gatherer_tick(&mut slot, &snapshot, tick);
        if !slot.has_native_actions() {
            continue;
        }
        let first = slot.take_native_action().unwrap();
        assert!(
            matches!(
                first.effect,
                crate::native::HostEffect::Interaction(crate::interact::InteractReq::CloseModal)
            ),
            "mining mesbox must close before disposal"
        );
        assert_eq!(accept_gatherer_drops(&mut slot, tick, None), [0, 1, 2, 3]);
        slot.stop();
        return;
    }
    panic!("full-pack mesbox never entered disposal");
}

#[test]
fn gatherer_rejected_click_observes_missing_target_before_retry() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut snapshot = gatherer_snapshot();
    snapshot.seed_inventory(Vec::new(), 28);
    let mut slot = gatherer_slot(91);
    let mut clicked_at = None;
    for tick in 1..17 {
        gatherer_tick(&mut slot, &snapshot, tick);
        if let Some(action) = slot.take_native_action() {
            assert!(matches!(
                action.effect,
                crate::native::HostEffect::Interaction(crate::interact::InteractReq::Loc { .. })
            ));
            let authority = action.authority();
            slot.complete_native_interaction(
                &authority,
                crate::native::InteractionReceipt {
                    request_id: action.request_id.get(),
                    evidence: EvidenceStamp {
                        run: authority.run(),
                        tick: u64::from(tick),
                        sequence: u64::from(tick),
                    },
                    accepted: false,
                    chat_since: 0,
                },
            );
            clicked_at = Some(tick);
            break;
        }
    }
    snapshot.seed_locs(Vec::new());
    let first = clicked_at.unwrap();
    for tick in first + 1..=first + 4 {
        gatherer_tick(&mut slot, &snapshot, tick);
        assert!(
            !slot.has_native_actions(),
            "missing target must never be retried"
        );
    }
    assert_eq!(
        slot.native_status()
            .unwrap()
            .failure
            .as_ref()
            .unwrap()
            .code
            .as_ref(),
        "resource-unavailable"
    );
    slot.stop();
}

#[test]
fn gatherer_counts_yield_observed_after_target_depletion() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut snapshot = gatherer_snapshot();
    let product = snapshot.inventory()[0].clone();
    snapshot.seed_inventory(Vec::new(), 28);
    let mut slot = gatherer_slot(92);
    let mut clicked_at = None;
    for tick in 1..17 {
        gatherer_tick(&mut slot, &snapshot, tick);
        if let Some(action) = slot.take_native_action() {
            let authority = action.authority();
            slot.complete_native_interaction(
                &authority,
                crate::native::InteractionReceipt {
                    request_id: action.request_id.get(),
                    evidence: EvidenceStamp {
                        run: authority.run(),
                        tick: u64::from(tick),
                        sequence: u64::from(tick),
                    },
                    accepted: true,
                    chat_since: 0,
                },
            );
            clicked_at = Some(tick);
            break;
        }
    }
    let first = clicked_at.unwrap();
    snapshot.seed_locs(Vec::new());
    gatherer_tick(&mut slot, &snapshot, first + 1);
    snapshot.seed_inventory(vec![product], 28);
    gatherer_tick(&mut slot, &snapshot, first + 2);
    let status = slot.native_status().unwrap();
    let yielded = status
        .fields
        .iter()
        .find(|field| field.key == "yielded")
        .unwrap();
    assert_eq!(yielded.value, crate::native::StatusValue::Integer(1));
    assert_eq!(
        slot.state(),
        RunState::Idle,
        "depleted area blocks and stops"
    );
    assert!(
        slot.retained.is_none(),
        "normal Stop releases retained work"
    );
    assert_eq!(
        status.failure.as_ref().unwrap().code.as_ref(),
        "resource-unavailable"
    );
    slot.stop();
}

/// Every slot, native-only ones included, owns one `Arc<ScriptRuntimeContext>` from `SlotScript::new`
/// (`slot.rs:704`), the run-fenced projection `compiled.rs` reads for control requests and native
/// input (`slot/compiled.rs:1454,1461`; a native-only slot cannot skip it). The input authority is a
/// lazy `OnceLock` inside it; it was one eager `Arc<NativeInputAuthority>` slot field before.
/// Measured against dev 91d2ca897 (a warm `SlotScript::new()` and a started stub surface, same test
/// on both heads): an idle slot goes 296 -> 496 B on Linux x86_64 and 304 -> 504 B on macOS aarch64
/// (+200 B each: the 240/248 B context less the 40/48 B authority it no longer allocates up front).
/// A started slot goes 1488 -> 1760 B (+272 B) and 1656 -> 2000 B (+344 B). The start replaces the idle
/// context with the run's own (`slot.rs:1357-1371`, after forcing the authority), so a running slot
/// holds one context (240/248 B) over what dev held; the other 32 B (Linux, one allocation) and 96 B
/// (macOS, two allocations) of the running delta are in the start path and are not traced to a line.
/// The Gatherer and API-seat caps below subtract a shared baseline slot, so the delta they see is the
/// authority allocation moving from slot construction to the first native-input use. This pins both sizes.
#[test]
fn the_slot_runtime_context_and_lazy_authority_have_known_sizes() {
    let mut context = None;
    let measured = allocation_counter::measure(|| {
        context = Some(Arc::new(ScriptRuntimeContext::new(0)));
    });
    assert_eq!(measured.count_total, 1, "{measured:?}");
    assert_eq!(
        measured.bytes_total,
        (2 * std::mem::size_of::<usize>() + std::mem::size_of::<ScriptRuntimeContext>()) as u64,
        "{measured:?}"
    );
    let context = context.expect("context built");
    let authority = allocation_counter::measure(|| {
        let _ = context.native_input();
    });
    assert_eq!(authority.count_total, 1, "{authority:?}");
    assert_eq!(
        authority.bytes_total,
        (2 * std::mem::size_of::<usize>()
            + std::mem::size_of::<api::native_input::NativeInputAuthority>()) as u64,
        "{authority:?}"
    );
    println!(
        "ScriptRuntimeContext: {} B allocated (size_of {}); lazy authority {} B",
        measured.bytes_total,
        std::mem::size_of::<ScriptRuntimeContext>(),
        authority.bytes_total
    );
}

#[test]
fn gatherer_exclusive_heap_stays_inside_the_measured_native_bound() {
    if !api::test_support::game_data_available() {
        return;
    }
    fn measure_mode(oak: bool, knife: bool) -> i64 {
        fn measure_prepared(
            incarnation: u64,
            oak: bool,
            knife: bool,
        ) -> (
            CompiledRun,
            Arc<Mutex<RetainedMemory>>,
            allocation_counter::AllocationInfo,
        ) {
            FamilyPreparation::run(move |families| {
                let selected = selected();
                let mut cx = PrepareContext {
                    zones: None,
                    revision: api::selected::ClientRevision::R289,
                    selected: Arc::clone(&selected),
                    banks: Arc::default(),
                    families,
                };
                let mut prepared = None;
                let mut retained = None;
                let info = allocation_counter::measure(|| {
                    let mut bag = SettingsBag::new();
                    bag.insert("disposition".into(), serde_json::json!("Power"));
                    bag.insert("deathPolicy".into(), serde_json::json!("Stop"));
                    if oak {
                        bag.insert(
                            "tickMethod".into(),
                            serde_json::json!(if knife { "Knife" } else { "Off" }),
                        );
                        bag.insert("woodcuttingResources".into(), serde_json::json!(["oak"]));
                    }
                    let config =
                        (crate::gatherer::CARD.prepare)(&mut cx, 1, Arc::new(bag)).unwrap();
                    let run = RunKey {
                        slot: incarnation,
                        run: 1,
                        session: 0,
                    };
                    let mut memory = RetainedMemory::default();
                    let script =
                        (crate::gatherer::CARD.create)(run, Arc::clone(&config), &mut memory)
                            .unwrap();
                    retained = Some(Arc::new(Mutex::new(memory)));
                    prepared = Some(CompiledRun {
                        script: ScriptOwner(Some(script)),
                        config,
                        pending: None,
                        run,
                        selected,
                        revision: api::selected::ClientRevision::R289,
                        output: Output {
                            account: Some("gatherer-lifecycle".into()),
                            ..Default::default()
                        },
                        actions: NativeActions { _private: () },
                        pending_registry: None,
                    });
                });
                (prepared.unwrap(), retained.unwrap(), info)
            })
            .unwrap()
            .join()
            .unwrap()
        }
        fn seat_delivery_bytes(slot: &SlotScript) -> usize {
            slot.seat_delivery.capacity() * std::mem::size_of::<SeatEffect>()
                + slot.seat_native_delivery.capacity()
                    * std::mem::size_of::<crate::native::HostAction>()
        }
        let snapshot = if oak {
            let mut snapshot = gatherer_snapshot_for_resource("oak", 15);
            let mut inventory = snapshot.inventory().to_vec();
            for (item, id) in inventory.iter_mut().skip(24).zip([946, 1511, 1511, 1511]) {
                item.def = crate::quester::families::tests::def(
                    id,
                    if id == 946 { "Knife" } else { "Logs" },
                );
            }
            snapshot.seed_inventory(inventory, 28);
            snapshot
        } else {
            gatherer_snapshot()
        };
        let (cold_prepared, cold_retained, cold) = measure_prepared(91, oak, knife);
        let mut warm = gatherer_slot_with_knife(92, knife);
        // The first park can grow parking_lot's process-global table.
        // Warm this thread before charging only the Gatherer and its seat.
        let warm_lock = parking_lot::Mutex::new(());
        parking_lot::Condvar::new().wait_for(&mut warm_lock.lock(), Duration::from_millis(1));
        let mut shared_slot = None;
        let shared_seat = allocation_counter::measure(|| {
            let mut slot = SlotScript::new();
            slot.bind_incarnation(94);
            slot.arm_compiled_seat(
                RunKey {
                    slot: 94,
                    run: 1,
                    session: 0,
                },
                crate::CompiledId("Gatherer"),
            );
            shared_slot = Some(slot);
        });
        let (prepared, retained, preparation) = measure_prepared(93, oak, knife);
        let prepare_bytes = preparation.bytes_current;
        let mut measured = None;
        // Charge preparation on its owning worker and installation on this thread.
        // Polling the preparation broker inside this measurement can free worker-
        // allocated handoff values here, making its thread-local net timing-dependent.
        let previous_status_log_suppression =
            compiled::set_heap_test_status_logging_suppressed(true);
        let main = allocation_counter::measure(|| {
            let mut slot = SlotScript::new();
            slot.bind_incarnation(93);
            slot.control_generation = prepared.run.run;
            slot.retained = Some(retained);
            slot.want_run = true;
            slot.install_compiled(prepared);
            let (tick, actions) = queue_gatherer_drop(&mut slot, &snapshot, 1);
            accept_gatherer_drop_actions(&mut slot, actions, tick, None);
            measured = Some(slot);
        });
        compiled::set_heap_test_status_logging_suppressed(previous_status_log_suppression);
        // Keep the historical pre-seat family bound: exclude the measured
        // SlotScript/I-seat baseline and the shared seat delivery buffers that
        // grow only when this five-action native batch is dispatched.
        assert!(
            shared_seat.bytes_current > 0,
            "shared slot seat baseline is measured"
        );
        let delivery_bytes = i64::try_from(
            seat_delivery_bytes(measured.as_ref().unwrap())
                .checked_sub(seat_delivery_bytes(shared_slot.as_ref().unwrap()))
                .expect("the active seat includes its shared delivery buffers"),
        )
        .expect("bounded seat delivery capacity fits the signed allocation counter");
        println!(
            "Native custody layout HostAction={} HostAuthority={} SeatEffect={} native_delivery_capacity={} seat_delivery_capacity={}",
            std::mem::size_of::<crate::native::HostAction>(),
            std::mem::size_of::<crate::native::HostAuthority>(),
            std::mem::size_of::<SeatEffect>(),
            measured.as_ref().unwrap().seat_native_delivery.capacity(),
            measured.as_ref().unwrap().seat_delivery.capacity(),
        );
        let slot_family_bytes = main
            .bytes_current
            .checked_sub(shared_seat.bytes_current)
            .and_then(|remaining| remaining.checked_sub(delivery_bytes))
            .expect("the measured Gatherer slot includes its shared seat and delivery baseline");
        let exclusive = prepare_bytes + slot_family_bytes;
        println!(
            "Gatherer exclusive heap: oak={oak}, knife={knife}, shared slot/seat={}B, shared delivery={delivery_bytes}B, prepared={prepare_bytes}, slot={main:?}, total={exclusive}",
            shared_seat.bytes_current
        );
        println!(
            "Gatherer preparation: first={cold:?}, cached={preparation:?}, shared_delta={}, worker_transient_peak={}",
            cold.bytes_current - prepare_bytes,
            i128::from(cold.bytes_max) - i128::from(cold.bytes_current),
        );
        measured.as_mut().unwrap().stop();
        warm.stop();
        drop(cold_prepared);
        drop(cold_retained);
        drop(shared_slot);
        exclusive
    }
    // The combat index belongs to the process, not the first measured runner.
    // Warm and report it exactly as the API-seat fixture does, before every
    // per-bot sample, so isolated execution cannot charge its 5,408 B once.
    let shared_tables = allocation_counter::measure(|| {
        assert!(crate::combat::guard::shared_tables_ref().is_some());
    });
    println!("Gatherer once-per-process combat tables={shared_tables:?}");
    // Preserve the original ordinary sample. The two oak samples have identical
    // bag keys and resource/stock, differing only in Off versus Knife. Bag
    // construction remains inside the same measured scope.
    // Capture every supported mode before checking the attributed cap.
    let measurements = [(false, false), (true, false), (true, true)]
        .map(|(oak, knife)| (oak, knife, measure_mode(oak, knife)));
    // Six protected-food handles add 96 B without a new allocation.
    // FL-054 adds 24 B: Ledger::approach 8 B and GatherRun::approach_request 16 B.
    // Own-activity and crossing state add 64 B to the measured macOS maximum:
    // 10,606 B plus 5% headroom, rounded up to 8 B, is 11,144 B.
    // Other platforms retain their prior 10,358 B bound plus the same 64 B
    // growth and 5% rounded headroom (10,944 B); they were not measured here.
    #[cfg(target_os = "macos")]
    let exclusive_cap = 11_144;
    #[cfg(not(target_os = "macos"))]
    let exclusive_cap = 10_944;
    for (oak, knife, exclusive) in measurements {
        assert!(
            (0..=exclusive_cap).contains(&exclusive),
            "exclusive Gatherer heap exceeds the attributed {exclusive_cap} B cap: oak={oak}, knife={knife}, measured={exclusive}"
        );
    }
}

mod api_gather_seat {
    use super::*;
    use crate::api_gather::{GatherEnd, GatherPhase};
    use crate::interact::InteractReq;
    use crate::native::request::NativeKind;
    use crate::native::seat_rows::{
        DecodedSeatBatch, SeatInteractDecoded, SeatStartArgs, SeatStartInput,
    };
    use api::identity::RequestId;

    fn stub_surface_slot(incarnation: u64, data: bool) -> SlotScript {
        let mut slot = SlotScript::new();
        slot.bind_incarnation(incarnation);
        let factory = Arc::new(crate::surface::test_support::StubSurfaceFactory::new());
        slot.bind_surface_factory(factory.clone());
        slot.start_surface(crate::surface::SurfaceStart {
            card: Arc::new(crate::surface::test_support::StubSurfaceCard),
            settings_bag: None,
            game_data: data.then(selected),
            named_banks: Arc::default(),
            loadouts: Arc::default(),
            wilderness_rules: crate::surface::no_wilderness(),
        })
        .unwrap();
        factory
            .last_run()
            .expect("stub surface run")
            .set_readiness(crate::surface::SurfaceReady::Ready);
        assert_eq!(settle(&mut slot), StartOutcome::Ready);
        slot.on_is_up(true);
        slot
    }

    fn request_id(token: u64) -> RequestId {
        RequestId::isolate(token).expect("test request id")
    }

    fn run_in_seat_with_settings(slot: &mut SlotScript, token: u64, settings: SettingsBag) {
        let run = slot.seat.as_ref().expect("native stub seat").run();
        slot.consume_seat_batch(
            DecodedSeatBatch {
                consumed_terminal_seq: 0,
                starts: vec![SeatStartInput {
                    id: request_id(token),
                    parent: None,
                    run: run.run,
                    session: run.session,
                    kind: NativeKind::Gather,
                    args: SeatStartArgs::Gather(settings),
                }],
                decisions: Vec::new(),
                cancels: Vec::new(),
                mirror_revokes: Vec::new(),
                reqs: Vec::new(),
            },
            0,
            &[],
            None,
        );
    }

    fn gather_settings() -> SettingsBag {
        let mut settings = SettingsBag::new();
        settings.insert("disposition".into(), serde_json::json!("Power"));
        settings.insert("deathPolicy".into(), serde_json::json!("Stop"));
        settings
    }

    fn run(slot: &mut SlotScript, token: u64) {
        slot.consume_api_control(&InteractReq::GatherRun {
            request_id: token,
            settings: Arc::new(gather_settings()),
        });
    }

    fn run_in_seat(slot: &mut SlotScript, token: u64) {
        run_in_seat_with_settings(slot, token, gather_settings());
    }
    #[test]
    fn seat_refusal_entry_with_denied_script_setting_returns_not_allowed() {
        if !api::test_support::game_data_available() {
            return;
        }
        assert_compat_refusal_after_scene_observation(false);
    }

    #[test]
    fn compat_refusal_keeps_actual_session_after_scene_only_down_observation() {
        if !api::test_support::game_data_available() {
            return;
        }
        assert_compat_refusal_after_scene_observation(true);
    }

    fn assert_compat_refusal_after_scene_observation(scene_only_down: bool) {
        use api::local_state::{
            DomainEdit, DomainIdentity, DomainLease, ErrorCode, LocalStatePort, StoreVersion,
            SubmitReceipt, WriteSettlement,
        };
        use api::prereq_knowledge::{CatalogRef, Fact, FactSource, RefusalObservation};
        use api::prereq_steps::{ActionableGate, ConsentSwitch};
        use api::quest_progress::EvidenceStamp;
        use api::selected::{FamilyPreparation, QuestGate, RunKey, Truth};

        struct NoStore;
        impl LocalStatePort for NoStore {
            fn lease(&self, identity: &DomainIdentity) -> Result<DomainLease, ErrorCode> {
                Err(ErrorCode::NotReady {
                    domain: identity.domain(),
                })
            }
            fn submit(&self, edit: DomainEdit) -> SubmitReceipt {
                SubmitReceipt::Refused(ErrorCode::Busy {
                    domain: edit.identity().domain(),
                })
            }
            fn observe(&self, _: api::identity::RequestId) -> Option<WriteSettlement> {
                None
            }
        }
        impl crate::local_state::StatePort for NoStore {
            fn lease_version(&self, identity: &DomainIdentity) -> Result<StoreVersion, ErrorCode> {
                Err(ErrorCode::NotReady {
                    domain: identity.domain(),
                })
            }
        }

        let selected = selected();
        let catalog =
            FamilyPreparation::run(move |worker| selected.prepare_prereq_steps(worker).unwrap())
                .unwrap()
                .join()
                .unwrap();
        let (row_index, row) = catalog
            .iter()
            .find(|(_, row)| row.consent == ConsentSwitch::QuestStart)
            .expect("selected catalog has a quest-start prerequisite");
        let crossing = &row.crossings[0];
        let incarnation = 83_441;
        let token = 83_442;
        let mut slot = stub_surface_slot(incarnation, true);
        let run = slot.native_run().unwrap_or(RunKey {
            slot: incarnation,
            run: slot.runtime_generation,
            session: slot.work_epoch,
        });
        let outer_request = request_id(token);
        let request = InteractReq::WalkNear {
            x: crossing.crossing.to.x,
            z: crossing.crossing.to.z,
            level: crossing.crossing.to.level,
            radius: 2,
            compat_tile_intent: true,
            allow_teleports: false,
            allow_wilderness: true,
            allow_bank_fetch: true,
            allow_prereq_dialogue: None,
            allow_quest_start: Some(false),
            request_id: token,
            track_door_crossing: false,
            avoid: Vec::new(),
            cross: Vec::new(),
        };
        slot.consume_seat_batch(
            DecodedSeatBatch {
                consumed_terminal_seq: 0,
                starts: Vec::new(),
                decisions: Vec::new(),
                cancels: Vec::new(),
                mirror_revokes: Vec::new(),
                reqs: vec![SeatInteractDecoded {
                    lineage: None,
                    mirror_owner: None,
                    request: request.clone(),
                }],
            },
            0,
            &[],
            None,
        );
        let (_, rows, _) = slot.drain_host_interacts(None);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].req, request);
        let seat = slot.seat.as_ref().expect("compat physical seat");
        assert!(seat.live().is_empty(), "legacy WalkTo has no native start");
        assert_eq!(
            seat.lookup(outer_request),
            api::script_contract::AuthorityStatus::Pending
        );
        assert_eq!(seat.reserved_releases(), 1);

        let state = Arc::new(crate::local_state::SlotState::new(
            Arc::new(NoStore),
            api::local_state::AccountKey::try_new("local-289", "compat_seat").unwrap(),
            api::local_state::ContentScope::try_new(
                api::selected::ClientRevision::R289,
                "test-content",
            )
            .unwrap(),
        ));
        slot.bind_local_state(Arc::clone(&state));
        let gate = ActionableGate {
            gate: QuestGate::Window(row.establishes.clone()),
            truth: Truth::False,
            leg: 0,
            crossing: crossing.crossing,
        };
        let refusal = row.probe.refuse.first().expect("refusal probe");
        let observation = Arc::new(RefusalObservation {
            crossing: crossing.crossing,
            leg: 0,
            gates: vec![gate].into(),
            matched: CatalogRef {
                row: row_index,
                entry: 0,
            },
            fact: Fact {
                quest: row.establishes.quest.clone(),
                signal: row.establishes.signal.clone(),
                possible: refusal.proves,
                after: row.after_for(refusal.proves).unwrap(),
                refused: Some(row.establishes.values),
                source: FactSource::Refusal {
                    row: row_index,
                    entry: 0,
                },
                observed: EvidenceStamp {
                    run,
                    tick: 1,
                    sequence: 1,
                },
            },
        });
        assert!(slot.record_gate_refusal(run, &observation));
        let before = state.prereq_snapshot();
        let handover = crate::native::WalkHandover {
            outer: crate::native::OuterWalk {
                identity: crate::native::OuterIdentity::Compat { request_id: token },
                target: crossing.crossing.to,
                radius: 0,
                arrival: nav_planner::contract::ArrivalKind::Reach,
                avoid: Box::default(),
                cross: Box::default(),
                options: crate::native::WalkOptions::default(),
                allow_bank_fetch: false,
                prereq_allow: crate::native::PrereqAllow {
                    dialogue: true,
                    quest_start: false,
                },
            },
            entry: crate::native::HandoverEntry::GateRefused(Arc::clone(&observation)),
            here: crossing.crossing.at,
        };
        assert_eq!(slot.api_live_compat_walk_request_id(), None);
        slot.accept_compat_walk_handover(run, handover)
            .expect("live compat request accepts its refusal owner");
        assert_eq!(slot.api_live_compat_walk_request_id(), Some(token));
        if scene_only_down {
            slot.on_is_up(false);
            slot.on_is_up(true);
            assert_ne!(slot.work_epoch, run.session);
            assert_eq!(slot.seat.as_ref().unwrap().run(), run);
        }
        assert_eq!(slot.api_live_compat_walk_request_id(), Some(token));

        tick(&mut slot);
        assert_eq!(slot.api_live_compat_walk_request_id(), None);
        let (terminal_run, terminal_request, result) = slot
            .take_compat_walk_terminal()
            .expect("denial publishes one outer terminal");
        assert_eq!(terminal_run, run);
        assert_eq!(terminal_request, outer_request);
        let receipt = result.expect("permission refusal is a typed receipt");
        assert_eq!(receipt.end, crate::native::WalkEnd::Refused);
        assert!(matches!(
            receipt.refusal,
            Some(crate::native::WalkRefusal::Prerequisite(refusal))
                if matches!(
                    refusal.as_ref(),
                    crate::native::PrereqRefusal::NotAllowed {
                        switch: crate::native::PrereqSwitch::QuestStart,
                        ..
                    }
                )
        ));
        assert_eq!(state.prereq_snapshot(), before);
        assert!(
            !slot.live_native_owner(),
            "consent precedes every native handle"
        );
        assert!(slot.finish_compat_walk(token));
        assert_eq!(slot.api_live_compat_walk_request_id(), None);
        assert!(slot.take_compat_walk_terminal().is_none());
        assert_eq!(slot.seat.as_ref().unwrap().reserved_releases(), 0);
    }

    fn stop(slot: &mut SlotScript, token: u64) {
        slot.consume_api_control(&InteractReq::GatherStop { request_id: token });
    }

    fn queue_stop_in_seat(slot: &mut SlotScript, token: u64) {
        slot.consume_seat_batch(
            DecodedSeatBatch {
                consumed_terminal_seq: 0,
                starts: Vec::new(),
                decisions: Vec::new(),
                cancels: Vec::new(),
                mirror_revokes: Vec::new(),
                reqs: vec![SeatInteractDecoded {
                    lineage: Some(request_id(token)),
                    mirror_owner: None,
                    request: InteractReq::GatherStop { request_id: token },
                }],
            },
            0,
            &[],
            None,
        );
    }

    fn stop_in_seat(slot: &mut SlotScript, token: u64) {
        queue_stop_in_seat(slot, token);
        let (_, rows, _) = slot.drain_host_interacts(None);
        assert!(
            rows.is_empty(),
            "typed GatherStop is consumed as a reserved control"
        );
    }
    fn poll(slot: &mut SlotScript, snapshot: &api::snapshot::GameSnapshot, tick: u64, hold: bool) {
        slot.tick_api(&mut ScriptCtx {
            driver: &mut NullDriver::default(),
            tick,
            here: None,
            walk: None,
            walk_with: None,
            inv: None,
            snapshot: Some(snapshot),
            obj_names: None,
            compiled: crate::CompiledTick {
                hold,
                ..Default::default()
            },
        });
    }
    // Match the native seat portion of SlotScript::on_game_tick while
    // excluding the independent surface tick command queue.
    fn poll_native_api_seat(
        slot: &mut SlotScript,
        snapshot: &api::snapshot::GameSnapshot,
        tick: u64,
        hold: bool,
    ) {
        poll(slot, snapshot, tick, hold);
        slot.capture_native_seat_rows();
        slot.settle_api_seat_terminals();
    }

    fn poll_through_slot(
        slot: &mut SlotScript,
        snapshot: &api::snapshot::GameSnapshot,
        tick: u64,
        hold: bool,
    ) {
        slot.on_game_tick(&mut ScriptCtx {
            driver: &mut NullDriver::default(),
            tick,
            here: None,
            walk: None,
            walk_with: None,
            inv: None,
            snapshot: Some(snapshot),
            obj_names: None,
            compiled: crate::CompiledTick {
                hold,
                ..Default::default()
            },
        });
    }

    fn installed(slot: &mut SlotScript, snapshot: &api::snapshot::GameSnapshot) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            poll(slot, snapshot, 1, false);
            if slot
                .api
                .as_ref()
                .unwrap()
                .page
                .as_ref()
                .is_some_and(|page| page.phase == GatherPhase::Running)
            {
                break;
            }
            assert!(Instant::now() < deadline, "API preparation stalled");
            std::thread::yield_now();
        }
        assert!(
            slot.api
                .as_ref()
                .unwrap()
                .page
                .as_ref()
                .unwrap()
                .status
                .is_none(),
            "install page has no status until the first tick"
        );
    }

    #[test]
    fn load_api_gather_walk_permissions_follow_its_live_card_settings() {
        if !api::test_support::game_data_available() {
            return;
        }
        let snapshot = gatherer_snapshot();
        let mut slot = stub_surface_slot(206, true);
        assert_eq!(slot.native_walk_permissions(), None);
        assert_eq!(slot.api_gather_walk_permissions(), None);

        let mut settings = SettingsBag::new();
        settings.insert("disposition".into(), serde_json::json!("Power"));
        settings.insert("deathPolicy".into(), serde_json::json!("Stop"));
        settings.insert("allowTeleports".into(), serde_json::json!(true));
        settings.insert("allowWilderness".into(), serde_json::json!(true));
        settings.insert("allowDangerZones".into(), serde_json::json!(true));
        slot.consume_api_control(&InteractReq::GatherRun {
            request_id: 206,
            settings: Arc::new(settings),
        });
        installed(&mut slot, &snapshot);

        assert_eq!(slot.native_walk_permissions(), None);
        assert_eq!(
            slot.api_gather_walk_permissions(),
            Some(crate::native::WalkPermissions {
                allow_teleports: true,
                allow_wilderness: true,
                allow_danger_zones: true,
                allow_prereq_dialogue: false,
                allow_quest_start: false,
            })
        );

        stop(&mut slot, 206);
        assert_eq!(slot.native_walk_permissions(), None);
        assert_eq!(slot.api_gather_walk_permissions(), None);
        slot.stop();
    }

    #[test]
    fn load_api_gather_defaults_keep_walk_permissions_refused() {
        if !api::test_support::game_data_available() {
            return;
        }
        let snapshot = gatherer_snapshot();
        let mut slot = stub_surface_slot(207, true);
        run(&mut slot, 207);
        installed(&mut slot, &snapshot);

        assert_eq!(slot.native_walk_permissions(), None);
        assert_eq!(
            slot.api_gather_walk_permissions(),
            Some(crate::native::WalkPermissions::default())
        );

        stop(&mut slot, 207);
        assert_eq!(slot.native_walk_permissions(), None);
        assert_eq!(slot.api_gather_walk_permissions(), None);
        slot.stop();
    }

    #[test]
    fn stop_during_preparation_is_prompt_clears_retention_and_never_installs() {
        if !api::test_support::game_data_available() {
            return;
        }
        let snapshot = gatherer_snapshot();
        let mut slot = stub_surface_slot(201, true);
        run(&mut slot, 201);
        let retention = Arc::clone(slot.retained.as_ref().unwrap());
        retention.lock().unwrap().gather().yielded = 9;
        stop(&mut slot, 201);
        assert!(!slot.api_owns_foreground());
        assert!(matches!(
            slot.api.as_ref().unwrap().terminal,
            Some(GatherEnd::Stopped { token: 201, .. })
        ));
        assert!(retention.lock().unwrap().gather().is_fresh());
        let deadline = Instant::now() + Duration::from_secs(10);
        while !slot.api.as_ref().unwrap().retiring.is_empty() {
            poll(&mut slot, &snapshot, 1, false);
            assert!(Instant::now() < deadline, "retired preparation not reaped");
            std::thread::yield_now();
        }
        assert!(slot.api.as_ref().unwrap().page.is_none());
        assert!(!slot.has_native_actions());
        stop(&mut slot, 201);
        assert!(matches!(
            slot.api.as_ref().unwrap().terminal,
            Some(GatherEnd::Stopped { token: 201, .. })
        ));
        slot.stop();
    }

    #[test]
    fn api_stop_revokes_five_undrained_native_drops_and_preserves_last_published_counts() {
        if !api::test_support::game_data_available() {
            return;
        }
        let snapshot = gatherer_snapshot();
        let mut slot = stub_surface_slot(202, true);
        run_in_seat(&mut slot, 202);
        installed(&mut slot, &snapshot);
        let mut actions = Vec::new();
        for tick in 2..18 {
            poll_through_slot(&mut slot, &snapshot, tick, false);
            if slot.has_native_actions() {
                actions = take_gatherer_drop_actions(&mut slot);
                break;
            }
        }
        assert_eq!(actions.len(), 5, "one bounded native drop batch");
        assert!(
            actions.iter().all(|action| action.authority().live()),
            "captured drops are live before Stop"
        );
        let published = crate::slot::api_seat::counts(slot.native_status().as_deref());
        let policy_override = api::run_policy::RunPolicyOverride {
            run_auto: None,
            energy_min: Some(api::run_policy::RunEnergyMin::Floor(77)),
        };
        queue_stop_in_seat(&mut slot, 202);
        assert!(
            slot.api_owns_foreground(),
            "the typed Stop retains the live foreground until its host drain"
        );
        slot.restore_interacts(vec![
            InteractReq::RunPolicyOverride {
                policy: Some(policy_override),
            },
            InteractReq::InspectAck {
                seq: 9,
                generation: 7,
            },
            InteractReq::SetCameraYaw { yaw: 777 },
        ]);
        let (policy, rows, owned) = slot.drain_host_interacts(None);
        assert_eq!(policy, Some(Some(policy_override)));
        assert!(
            !owned,
            "the typed Stop releases the foreground after its host drain"
        );
        assert_eq!(
            rows.into_iter()
                .map(|queued| queued.req)
                .collect::<Vec<_>>(),
            vec![
                InteractReq::InspectAck {
                    seq: 9,
                    generation: 7,
                },
                InteractReq::SetCameraYaw { yaw: 777 },
            ],
            "the typed Stop preserves unrelated host-local work"
        );
        assert!(actions.iter().all(|action| !action.authority().live()));
        assert!(
            slot.take_native_action().is_none(),
            "Stop before Driver drain sends no packets"
        );
        assert!(
            matches!(&slot.api.as_ref().unwrap().terminal, Some(GatherEnd::Stopped { token: 202, counts }) if counts == &published)
        );
        assert!(slot
            .retained
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .gather()
            .is_fresh());
        slot.stop();
    }

    #[test]
    fn reconnect_rekeys_actual_card_revokes_old_action_and_reposts_terminal() {
        if !api::test_support::game_data_available() {
            return;
        }
        let snapshot = gatherer_snapshot();
        let mut slot = stub_surface_slot(203, true);
        run_in_seat(&mut slot, 203);
        installed(&mut slot, &snapshot);
        for tick in 2..18 {
            poll_through_slot(&mut slot, &snapshot, tick, false);
            if slot.has_native_actions() {
                break;
            }
        }
        let old = slot
            .take_native_action()
            .expect("native Gatherer action")
            .authority();
        assert!(
            old.live(),
            "captured Gatherer action is live before reconnect"
        );
        let previous = old.run();
        assert!(slot.reconnect_session_work());
        assert!(slot.api_owns_foreground());
        slot.on_is_up(true);
        let rekeyed_session = slot
            .native_status()
            .expect("rekeyed Gatherer status")
            .run
            .session_key();
        slot.align_seat_session(rekeyed_session);
        poll_through_slot(&mut slot, &snapshot, 20, false);
        let next = slot.native_status().unwrap().run;
        assert_eq!(next.slot, previous.slot);
        assert_eq!(next.run, previous.run);
        assert_ne!(next.session, previous.session);
        stop_in_seat(&mut slot, 203);
        assert!(slot.reconnect_session_work());
        let page = slot.api.as_ref().unwrap();
        assert!(page.page.is_none());
        assert!(matches!(
            &page.terminal,
            Some(GatherEnd::Stopped { token: 203, .. })
        ));
        slot.stop();
    }

    #[test]
    fn hold_pause_reset_and_watchdog_keep_only_the_authorized_retention() {
        if !api::test_support::game_data_available() {
            return;
        }
        let snapshot = gatherer_snapshot();
        let mut slot = stub_surface_slot(204, true);
        run(&mut slot, 204);
        installed(&mut slot, &snapshot);
        for tick in 2..10 {
            poll(&mut slot, &snapshot, tick, true);
        }
        assert!(!slot.has_native_actions(), "hold ineligible native actions");
        assert!(slot.api_owns_foreground());
        slot.pause();
        let status = slot.native_status();
        gatherer_tick(&mut slot, &snapshot, 10);
        assert!(Arc::ptr_eq(
            status.as_ref().unwrap(),
            slot.native_status().as_ref().unwrap()
        ));
        slot.resume();
        let retention = Arc::clone(slot.retained.as_ref().unwrap());
        retention.lock().unwrap().gather().yielded = 7;
        slot.reset_session_work();
        assert!(!slot.api_owns_foreground());
        assert!(slot.api.as_ref().unwrap().terminal.is_none());
        assert_eq!(retention.lock().unwrap().gather().yielded, 7);
        run(&mut slot, 205);
        installed(&mut slot, &snapshot);
        poll(&mut slot, &snapshot, 12, true);
        let old_run = slot.native_status().unwrap().run;
        slot.teardown_api(StopReason::Replaced);
        assert!(slot.api.is_none());
        assert_eq!(retention.lock().unwrap().gather().yielded, 7);
        run(&mut slot, 206);
        installed(&mut slot, &snapshot);
        poll(&mut slot, &snapshot, 13, true);
        assert_ne!(
            old_run.run,
            slot.native_status().unwrap().run.run,
            "fresh action identity after seat recreation"
        );
        slot.stop();
        assert!(slot.api.is_none());
        assert!(slot.retained.is_none());
    }

    #[test]
    fn missing_facts_refuses_and_duplicate_run_cannot_resurrect_the_terminal() {
        let mut slot = stub_surface_slot(207, false);
        run(&mut slot, 207);
        assert!(
            matches!(&slot.api.as_ref().unwrap().terminal, Some(GatherEnd::Refused { token: 207, reason }) if reason.as_ref() == "unavailable:selected game data unavailable")
        );
        run(&mut slot, 207);
        assert!(!slot.api_owns_foreground());
        assert_eq!(
            slot.api
                .as_ref()
                .unwrap()
                .terminal
                .as_ref()
                .unwrap()
                .token(),
            207
        );
        slot.stop();
    }

    #[test]
    fn actual_blocked_terminal_wins_stop_race_and_next_run_keeps_retention() {
        if !api::test_support::game_data_available() {
            return;
        }
        let mut snapshot = gatherer_snapshot();
        let mut slot = stub_surface_slot(212, true);
        run(&mut slot, 212);
        installed(&mut slot, &snapshot);
        poll(&mut slot, &snapshot, 2, false);
        let retained = Arc::clone(slot.retained.as_ref().unwrap());
        retained.lock().unwrap().gather().yielded = 8;
        snapshot.seed_chat_lines(vec![api::snapshot::ChatLineView {
            type_: 0,
            username: None,
            text: "Oh dear, you are dead!".into(),
            sequence: 1,
        }]);
        poll(&mut slot, &snapshot, 3, false);
        assert!(!slot.api_owns_foreground());
        assert!(slot.native_status().is_none());
        assert!(
            matches!(&slot.api.as_ref().unwrap().terminal, Some(GatherEnd::Blocked { token: 212, failure, .. }) if failure.code.as_ref() == "died")
        );
        let first = slot.api.as_ref().unwrap().terminal.clone();
        stop(&mut slot, 212);
        poll(&mut slot, &snapshot, 4, false);
        assert_eq!(
            slot.api.as_ref().unwrap().terminal,
            first,
            "first terminal is never replaced by late Stop/ticks"
        );
        assert!(!retained.lock().unwrap().gather().is_fresh());
        snapshot.seed_chat_lines(Vec::new());
        run(&mut slot, 213);
        installed(&mut slot, &snapshot);
        poll(&mut slot, &snapshot, 5, true);
        assert_eq!(slot.api.as_ref().unwrap().page.as_ref().unwrap().token, 213);
        assert!(slot.api_owns_foreground());
        stop(&mut slot, 213);
        assert!(retained.lock().unwrap().gather().is_fresh());
        slot.stop();
    }

    #[test]
    fn warmed_load_seat_exclusive_heap_and_unchanged_polls_are_bounded() {
        if !api::test_support::game_data_available() {
            return;
        }
        // Keep libtest's own test-thread allocations out of the thread-local
        // counter. The product-status log is suppressed separately below.
        std::thread::Builder::new()
            .name("api-seat-heap-probe".into())
            .spawn(warmed_load_seat_exclusive_heap_and_unchanged_polls_are_bounded_on_seat_thread)
            .expect("start isolated API-seat heap measurement")
            .join()
            .expect("API-seat heap measurement thread");
    }

    fn warmed_load_seat_exclusive_heap_and_unchanged_polls_are_bounded_on_seat_thread() {
        let mut snapshot = gatherer_snapshot();
        let mut warm = gatherer_slot(208);
        let mut slot = stub_surface_slot(209, true);
        assert!(
            slot.api.is_none(),
            "established native baseline has no seat allocation"
        );
        // The first park can grow parking_lot's process-global table.
        // Warm this thread before charging only this seat.
        let warm_lock = parking_lot::Mutex::new(());
        parking_lot::Condvar::new().wait_for(&mut warm_lock.lock(), Duration::from_millis(1));
        // Status is still stored in the seat; only host-log output is outside
        // the per-bot product-state measurement.
        let previous_status_log_suppression =
            compiled::set_heap_test_status_logging_suppressed(true);
        let selected = selected();
        let shared_tables = allocation_counter::measure(|| {
            assert!(crate::combat::guard::shared_tables_ref().is_some());
        });
        println!("API gather once-per-process combat tables={shared_tables:?}");
        let banks = Arc::default();
        let run_key = api::selected::RunKey {
            slot: 209,
            run: 1,
            session: 1,
        };
        // Keep a real Gatherer run and retention, but bypass WorkService: its
        // shared terminal can be freed on either thread and is not seat state.
        let (prepared, retained, worker) = FamilyPreparation::run(move |families| {
            let mut prepared = None;
            let mut retained = None;
            let measured = allocation_counter::measure(|| {
                let retained_memory = Arc::new(Mutex::new(RetainedMemory::default()));
                let config = prepare_config(
                    families,
                    crate::gatherer::CARD.id,
                    1,
                    Arc::new(gather_settings()),
                    Arc::clone(&selected),
                    Arc::clone(&banks),
                    None,
                )
                .unwrap();
                let script = (crate::gatherer::CARD.create)(
                    run_key,
                    Arc::clone(&config),
                    &mut retained_memory
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()),
                )
                .unwrap();
                prepared = Some(compiled::CompiledRun::for_heap_test(
                    run_key,
                    config,
                    script,
                    Arc::clone(&selected),
                    api::selected::ClientRevision::R289,
                ));
                retained = Some(retained_memory);
            });
            (prepared.unwrap(), retained.unwrap(), measured)
        })
        .unwrap()
        .join()
        .unwrap();
        slot.retained = Some(retained);
        let installed_heap = allocation_counter::measure(|| {
            let mut api = Box::new(crate::slot::api_seat::ApiSeat::default());
            api.install_running_gather_for_heap_test(209, prepared);
            slot.api = Some(api);
        });
        let polled = allocation_counter::measure(|| {
            for tick in 2..18 {
                poll_native_api_seat(&mut slot, &snapshot, tick, false);
                if slot.has_native_actions() {
                    break;
                }
            }
        });
        assert!(slot.has_native_actions(), "actual native batch measured");
        let exclusive = worker.bytes_current + installed_heap.bytes_current + polled.bytes_current;
        println!(
            "ApiSeat={} ScriptSlot={} Gatherer={} SurvivalStep={}",
            std::mem::size_of::<crate::slot::api_seat::ApiSeat>(),
            std::mem::size_of::<SlotScript>(),
            std::mem::size_of::<crate::gatherer::Gatherer>(),
            std::mem::size_of::<crate::survival::SurvivalStep>()
        );
        println!(
            "API gather warmed native baseline: idle option={}B; prepared+instance={worker:?}; install={installed_heap:?}; polls={polled:?}; exclusive={exclusive}B",
            std::mem::size_of::<Option<Box<crate::slot::api_seat::ApiSeat>>>()
        );
        let survival_text = slot
            .api
            .as_ref()
            .and_then(|seat| seat.page.as_ref())
            .and_then(|page| page.status.as_ref())
            .and_then(|status| status.fields.iter().find(|field| field.key == "survival"))
            .and_then(|field| match &field.value {
                crate::native::StatusValue::Text(value) => Some(value.as_ref()),
                _ => None,
            })
            .expect("actual Gatherer survival status");
        let survival_text_heap = allocation_counter::measure(|| {
            std::hint::black_box(Arc::<str>::from(survival_text));
        });
        println!(
            "API gather survival status contribution: field={}B; text={}B",
            std::mem::size_of::<crate::native::StatusField>(),
            survival_text_heap.bytes_total
        );
        assert_eq!(
            std::mem::size_of::<Option<Box<crate::slot::api_seat::ApiSeat>>>(),
            8
        );
        // The measured 696 B inline seat keeps 24 B of headroom.
        assert!(
            std::mem::size_of::<crate::slot::api_seat::ApiSeat>() <= 720,
            "ApiSeat inline layout grew to {} B (measured 696 B; limit 720 B)",
            std::mem::size_of::<crate::slot::api_seat::ApiSeat>()
        );
        // Six protected-food handles add 96 B without a new allocation, and
        // `QuesterRetained::upass_grid` adds one 8 B `GridRun` cell in `RetainedMemory`.
        // The composed baseline is 10451 B macOS / 10347 B Linux.
        // Keep 64 B of headroom on each platform.
        #[cfg(target_os = "macos")]
        let exclusive_limit = 10515;
        #[cfg(target_os = "linux")]
        let exclusive_limit = 10411;
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let exclusive_limit = 9016;
        assert!(
            exclusive <= exclusive_limit,
            "exclusive API seat exceeds {exclusive_limit} B (six protected-food custody handles add 96 B; shared tables excluded)"
        );
        let stopped = allocation_counter::measure(|| stop_in_seat(&mut slot, 209));
        println!("API gather post-Stop retained={}B (exclusive live + Stop delta), Stop={stopped:?}, worker transient_peak={}B", exclusive + stopped.bytes_current, i128::from(worker.bytes_max) - i128::from(worker.bytes_current));
        assert!(!slot.api_owns_foreground());
        compiled::set_heap_test_status_logging_suppressed(previous_status_log_suppression);
        // A second session uses the retained ledger and an animated observation
        // to exercise the actual card's unchanged path without world copies.
        snapshot.seed_inventory(Vec::new(), 28);
        let mut player = snapshot.local_player().unwrap().clone();
        player.player.actor.animation = 879;
        snapshot.seed_local_player(player);
        run_in_seat(&mut slot, 211);
        installed(&mut slot, &snapshot);
        let mut first = None;
        for tick in 20..36 {
            poll_through_slot(&mut slot, &snapshot, tick, false);
            if let Some(action) = slot.take_native_action() {
                let authority = action.authority();
                slot.complete_native_interaction(
                    &authority,
                    crate::native::InteractionReceipt {
                        request_id: action.request_id.get(),
                        evidence: EvidenceStamp {
                            run: authority.run(),
                            tick,
                            sequence: tick,
                        },
                        accepted: true,
                        chat_since: 0,
                    },
                );
                first = Some(tick + 1);
                break;
            }
        }
        let first = first.expect("live Gatherer click");
        poll_through_slot(&mut slot, &snapshot, first, false);
        let page = Arc::clone(slot.api.as_ref().unwrap().page.as_ref().unwrap());
        let steady = allocation_counter::measure(|| {
            for tick in first + 1..first + 1001 {
                poll_native_api_seat(&mut slot, &snapshot, tick, false);
            }
        });
        assert_eq!(
            steady.count_total, 0,
            "1,000 unchanged native API-seat polls allocate nothing"
        );
        assert!(
            !slot.has_native_actions(),
            "unchanged native polls emit no actions"
        );
        assert!(
            Arc::ptr_eq(&page, slot.api.as_ref().unwrap().page.as_ref().unwrap()),
            "unchanged status keeps the page identity"
        );
        println!(
            "API gather unchanged polls=1000 allocations={}",
            steady.count_total
        );
        slot.stop();
        warm.stop();
    }
}

#[cfg(feature = "test-hooks")]
#[test]
fn compiled_walk_decisions_keep_their_observed_epoch_across_later_ticks_and_restore() {
    if !api::test_support::game_data_available() {
        return;
    }
    use crate::interact::InteractReq;

    struct WalkingRows(i32);
    impl Script for WalkingRows {
        fn tick(&mut self, cx: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
            self.0 += 1;
            cx.queue_test_interaction(InteractReq::WalkTo {
                x: self.0,
                z: 0,
                level: 0,
            });
            Ok(ScriptFlow::Continue)
        }
    }

    let mut slot = SlotScript::new();
    slot.bind_incarnation(10);
    slot.start_test_script(Box::new(WalkingRows(0)), Some(selected()))
        .unwrap();
    slot.observe_walk_outcome(10, crate::native::WalkCancelReason::None, None);
    tick(&mut slot);
    slot.observe_walk_outcome(11, crate::native::WalkCancelReason::None, None);
    tick(&mut slot);
    let (_, older, _) = slot.drain_host_interacts(None);

    slot.observe_walk_outcome(12, crate::native::WalkCancelReason::None, None);
    tick(&mut slot);
    slot.restore_host_interacts(older);
    let (_, rows, _) = slot.drain_host_interacts(None);
    let decisions: Vec<_> = rows
        .into_iter()
        .map(|queued| {
            let InteractReq::WalkTo { x, .. } = queued.req else {
                panic!("expected walking decision")
            };
            (x, queued.observed_walk_outcome_seq)
        })
        .collect();
    assert_eq!(
        decisions,
        vec![(1, 10), (2, 11), (3, 12)],
        "later observations and Pause-fence restoration must not refresh older walking decisions"
    );
}

struct StopWork {
    _quiet: crate::native::QuietReadLease,
    cancels: Arc<AtomicU64>,
}

impl crate::native::NativeMachine for StopWork {
    type Args = Arc<AtomicU64>;
    type Output = ();

    fn begin(
        cancels: Self::Args,
        cx: &mut ActionContext<'_>,
    ) -> Result<Self, crate::native::ActionError> {
        cx.emit(crate::interact::InteractReq::Held {
            name: "Logs".into(),
            action: "Drop".into(),
            slot: Some(0),
            target_item_id: None,
        })?;
        Ok(Self {
            _quiet: cx.begin_quiet_read(41, crate::native::WaitDeadline::AwaitingDispatch)?,
            cancels,
        })
    }

    fn poll(
        &mut self,
        _: &mut ActionContext<'_>,
    ) -> std::task::Poll<Result<(), crate::native::ActionError>> {
        std::task::Poll::Pending
    }

    fn cancel(&mut self) {
        self.cancels.fetch_add(1, Ordering::Relaxed);
    }
}

/// Exercise both terminal contracts, not just a card that returns Blocked.
struct TerminalReporter {
    phase: NativePhase,
    flow_blocked: bool,
    stops: Arc<AtomicU64>,
    cancels: Arc<AtomicU64>,
    work: Option<crate::native::ActionHandle<StopWork>>,
}

impl Script for TerminalReporter {
    fn tick(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        if self.work.is_none() {
            self.work = Some(
                tick.actions
                    .begin::<StopWork>(Arc::clone(&self.cancels), &mut tick.cx)
                    .expect("queue pending native work and hold a quiet lease before termination"),
            );
        }
        let failure = ScriptFailure {
            code: "no-route".into(),
            message: "no reachable bank under the walk permissions".into(),
        };
        tick.output.status(ScriptStatus {
            run: tick.cx.run(),
            card: crate::CompiledId("test"),
            phase: self.phase,
            active_settings: 1,
            pending_settings: None,
            fields: Arc::from([crate::native::StatusField {
                key: "destination",
                label: "Destination",
                value: crate::native::StatusValue::Text("bank".into()),
            }]),
            survival: crate::survival::SurvivalReport::default(),
            failure: (self.phase == NativePhase::Blocked).then(|| failure.clone()),
        });
        Ok(if self.flow_blocked {
            ScriptFlow::Blocked(failure)
        } else {
            ScriptFlow::Continue
        })
    }

    fn on_stop(&mut self, reason: StopReason) {
        assert_eq!(reason, StopReason::Operator, "use the normal Stop path");
        self.stops.fetch_add(1, Ordering::Relaxed);
    }
}
#[derive(Debug, Clone)]
pub(crate) struct CapturedStatusLine {
    pub(crate) slot: String,
    pub(crate) level: api::hostlog::Level,
    pub(crate) source: api::hostlog::Source,
    pub(crate) message: String,
}

#[derive(Default)]
struct StatusLineSink(
    std::sync::Mutex<Vec<CapturedStatusLine>>,
    // Every line the combat machine logs for a refused fight with a player
    // (PVP-DESIGN-1026 §2.7), whatever its slot.
    std::sync::Mutex<Vec<(api::hostlog::Level, String)>>,
);

impl api::hostlog::Sink for StatusLineSink {
    fn record(&self, record: &api::hostlog::Record<'_>) {
        if record.message.contains("fight with a player refused") {
            self.1
                .lock()
                .unwrap()
                .push((record.level, record.message.to_owned()));
        }
        let Some(slot) = record.slot.filter(|slot| slot.starts_with("status-")) else {
            return;
        };
        self.0.lock().unwrap().push(CapturedStatusLine {
            slot: slot.to_owned(),
            level: record.level,
            source: record.source,
            message: record.message.to_owned(),
        });
    }
}

static STATUS_LINE_SINK: StatusLineSink = StatusLineSink(
    std::sync::Mutex::new(Vec::new()),
    std::sync::Mutex::new(Vec::new()),
);

/// Every refused-fight-with-a-player line the combat machine has logged.
pub(crate) fn pvp_refusal_lines() -> Vec<(api::hostlog::Level, String)> {
    STATUS_LINE_SINK.1.lock().unwrap().clone()
}

pub(crate) fn install_status_line_sink() {
    let _ = api::hostlog::install_sink(&STATUS_LINE_SINK);
}

pub(crate) fn status_lines_for(slot: &str) -> Vec<CapturedStatusLine> {
    STATUS_LINE_SINK
        .0
        .lock()
        .unwrap()
        .iter()
        .filter(|line| line.slot == slot)
        .cloned()
        .collect()
}

fn status_line_test_status(phase: NativePhase, failure: Option<ScriptFailure>) -> ScriptStatus {
    ScriptStatus {
        run: RunKey {
            slot: 1,
            run: 1,
            session: 1,
        },
        card: crate::CompiledId("Gatherer"),
        phase,
        active_settings: 1,
        pending_settings: None,
        fields: Arc::from([]),
        survival: crate::survival::SurvivalReport::default(),
        failure,
    }
}

#[test]
fn native_status_logs_each_phase_or_failure_change_once() {
    const SLOT: &str = "status-change-test";
    install_status_line_sink();
    let mut output = Output {
        account: Some(SLOT.into()),
        ..Output::default()
    };

    output.status(status_line_test_status(NativePhase::Working, None));
    output.status(status_line_test_status(NativePhase::Working, None));
    output.status(status_line_test_status(NativePhase::Waiting, None));

    let failure = ScriptFailure {
        code: Arc::from("walk-ended"),
        message: Arc::from("walk ended with Failed"),
    };
    output.status(status_line_test_status(
        NativePhase::Blocked,
        Some(failure.clone()),
    ));
    output.status(status_line_test_status(
        NativePhase::Blocked,
        Some(failure.clone()),
    ));
    output.status(status_line_test_status(
        NativePhase::Blocked,
        Some(ScriptFailure {
            message: Arc::from("walk ended with a different reason"),
            ..failure
        }),
    ));
    output.status(status_line_test_status(
        NativePhase::Blocked,
        Some(ScriptFailure {
            code: Arc::from("walk-ended"),
            message: Arc::from("walk ended with a different reason"),
        }),
    ));

    let lines = status_lines_for(SLOT);
    assert_eq!(
        lines.len(),
        4,
        "initial phase, two phase transitions, and one changed failure; identical statuses add none"
    );
    assert_eq!(lines[0].level, api::hostlog::Level::Info);
    assert_eq!(
        lines[0].message,
        "native Gatherer run=1 phase=working failure=none"
    );
    assert_eq!(lines[1].level, api::hostlog::Level::Info);
    assert_eq!(
        lines[1].message,
        "native Gatherer run=1 phase=waiting failure=none"
    );
    assert_eq!(lines[2].level, api::hostlog::Level::Info);
    assert_eq!(
        lines[2].message,
        "native Gatherer run=1 phase=blocked failure=walk-ended failure_message=walk ended with Failed"
    );
    assert_eq!(lines[3].level, api::hostlog::Level::Info);
    assert_eq!(
        lines[3].message,
        "native Gatherer run=1 phase=blocked failure=walk-ended failure_message=walk ended with a different reason"
    );
    assert!(
        lines
            .iter()
            .all(|line| line.source == api::hostlog::Source::Script),
        "native status updates use the script log source"
    );
}

#[test]
fn native_status_logs_present_fields_as_plain_text() {
    const SLOT: &str = "status-format-test";
    install_status_line_sink();
    let mut output = Output {
        account: Some(SLOT.into()),
        ..Output::default()
    };
    let mut working = status_line_test_status(NativePhase::Working, None);
    working.fields = vec![
        crate::native::StatusField {
            key: "waiting_for",
            label: "Waiting for",
            value: crate::native::StatusValue::Text(Arc::from("bank trip")),
        },
        crate::native::StatusField {
            key: "action_state",
            label: "Action",
            value: crate::native::StatusValue::Text(Arc::from("banking")),
        },
        crate::native::StatusField {
            key: "last_event",
            label: "Last event",
            value: crate::native::StatusValue::Text(Arc::from("bank trip due")),
        },
    ]
    .into();
    output.status(working);
    output.status(status_line_test_status(
        NativePhase::Blocked,
        Some(ScriptFailure {
            code: Arc::from("walk-ended"),
            message: Arc::from("walk ended with Failed"),
        }),
    ));

    let lines = status_lines_for(SLOT);
    assert_eq!(lines.len(), 2);
    assert_eq!(
        lines[0].message,
        "native Gatherer run=1 phase=working failure=none waiting_for=bank trip action_state=banking last_event=bank trip due"
    );
    assert_eq!(
        lines[1].message,
        "native Gatherer run=1 phase=blocked failure=walk-ended failure_message=walk ended with Failed"
    );
    assert!(
        lines
            .iter()
            .all(|line| !line.message.contains("Some(") && !line.message.contains("None")),
        "present status text is plain and absent fields are omitted"
    );
}

#[test]
fn native_status_logs_gatherer_method_area_target_and_reason() {
    const SLOT: &str = "status-diagnose-test";
    install_status_line_sink();
    let mut output = Output {
        account: Some(SLOT.into()),
        ..Output::default()
    };
    let mut blocked = status_line_test_status(
        NativePhase::Blocked,
        Some(ScriptFailure {
            code: Arc::from("resource-unavailable"),
            message: Arc::from(
                "resource-unavailable: absent: 2; method=fishing.saltfish.op1; area=Custom (3086,3229,0) r12; planning=3092,3243,0",
            ),
        }),
    );
    blocked.fields = vec![
        crate::native::StatusField {
            key: "method",
            label: "Method",
            value: crate::native::StatusValue::Text(Arc::from("Net")),
        },
        crate::native::StatusField {
            key: "area",
            label: "Area",
            value: crate::native::StatusValue::Text(Arc::from("Custom (3086,3229,0) r12")),
        },
        crate::native::StatusField {
            key: "target",
            label: "Target",
            value: crate::native::StatusValue::Text(Arc::from("—")),
        },
        crate::native::StatusField {
            key: "last_event",
            label: "Last event",
            value: crate::native::StatusValue::Text(Arc::from("Network stall")),
        },
    ]
    .into();
    output.status(blocked);

    let lines = status_lines_for(SLOT);
    assert_eq!(lines.len(), 1);
    assert_eq!(
        lines[0].message,
        "native Gatherer run=1 phase=blocked failure=resource-unavailable failure_message=resource-unavailable: absent: 2; method=fishing.saltfish.op1; area=Custom (3086,3229,0) r12; planning=3092,3243,0 method=Net last_event=Network stall"
    );
}

#[test]
fn native_status_logs_gatherer_last_event_at_info() {
    const SLOT: &str = "status-last-event-info";
    install_status_line_sink();
    let mut output = Output {
        account: Some(SLOT.into()),
        ..Output::default()
    };
    let mut first = status_line_test_status(NativePhase::Working, None);
    first.fields = vec![crate::native::StatusField {
        key: "last_event",
        label: "Last event",
        value: crate::native::StatusValue::Text(Arc::from("started")),
    }]
    .into();
    output.status(first);
    let mut second = status_line_test_status(NativePhase::Working, None);
    second.fields = vec![crate::native::StatusField {
        key: "last_event",
        label: "Last event",
        value: crate::native::StatusValue::Text(Arc::from("waiting for world")),
    }]
    .into();
    output.status(second);

    let mut gathering = status_line_test_status(NativePhase::Working, None);
    gathering.fields = vec![crate::native::StatusField {
        key: "last_event",
        label: "Last event",
        value: crate::native::StatusValue::Text(Arc::from("gathering")),
    }]
    .into();
    output.status(gathering);

    let lines = status_lines_for(SLOT);
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0].level, api::hostlog::Level::Info);
    assert_eq!(lines[1].level, api::hostlog::Level::Info);
    assert_eq!(lines[2].level, api::hostlog::Level::Debug);
    assert!(
        lines[1].message.contains("last_event=waiting for world"),
        "{}",
        lines[1].message
    );
    assert!(
        lines[2].message.contains("last_event=gathering"),
        "{}",
        lines[2].message
    );
}

/// The 99-zone refusal of the live Quester run that first showed the problem,
/// as a park reason of 4,000 bytes and more (multibyte characters included).
fn long_park_reason() -> String {
    let zones: Vec<String> = (0..99)
        .map(|i| {
            format!(
                "Ogre (L53) at 2567,{} level 0 [ogre@2567,{},0]",
                3000 + i,
                3000 + i
            )
        })
        .collect();
    format!(
        "blocked by danger zones: {}, Ünïcode Zöne 日本 😀 [uni@1,1,0]; to allow it, set Danger routing to Always in Nav config",
        zones.join(", ")
    )
}

#[test]
fn a_script_park_reason_is_logged_in_full_once_per_change() {
    const SLOT: &str = "status-park-reason-full";
    install_status_line_sink();
    let reason = long_park_reason();
    assert!(reason.len() > 4_000);
    let mut output = Output {
        account: Some(SLOT.into()),
        ..Output::default()
    };
    let mut parked = status_line_test_status(NativePhase::Blocked, None);
    parked.fields = vec![
        crate::native::StatusField {
            key: "block_reason",
            label: "Blocked",
            value: crate::native::StatusValue::Text(Arc::from(reason.as_str())),
        },
        crate::native::StatusField {
            key: "last_event",
            label: "Last event",
            value: crate::native::StatusValue::Text(Arc::from("walk refused")),
        },
    ]
    .into();
    output.status(parked.clone());

    let lines = status_lines_for(SLOT);
    let head = &lines[0].message;
    assert!(
        head.len() <= api::hostlog::LINE_BYTES,
        "{} bytes",
        head.len()
    );
    assert!(
        head.starts_with("native Gatherer run=1 phase=blocked failure=none block_reason=blocked by danger zones: Ogre"),
        "{head}"
    );
    let cut: String = reason
        .chars()
        .take(api::hostlog::SUMMARY_CHARS - 1)
        .collect();
    assert!(
        head.contains(&format!("block_reason={cut}…")),
        "the field is cut at 100 characters: {head}"
    );
    assert!(
        head.ends_with(" last_event=walk refused"),
        "last_event stays on the head line: {head}"
    );

    // The packed lines rejoin to the whole reason, each under the store cap.
    let prefix = "native Gatherer run=1 block_reason: ";
    let packed = &lines[1..];
    assert!(
        packed.len() > 1 && packed.len() <= 16,
        "{} packed lines",
        packed.len()
    );
    let mut rejoined = String::new();
    for (index, line) in packed.iter().enumerate() {
        assert!(
            line.message.len() <= api::hostlog::LINE_BYTES,
            "{} bytes",
            line.message.len()
        );
        assert!(
            !line.message.ends_with('…'),
            "the store would cut it: {}",
            line.message
        );
        assert_eq!(line.level, lines[0].level, "same level as the head");
        let body = line.message.strip_prefix(prefix).expect("head");
        let marker = format!("[{}/{}] ", index + 1, packed.len());
        rejoined.push_str(body.strip_prefix(&marker).expect("numbered"));
    }
    assert_eq!(rejoined, reason);

    // The same status again, and one whose other fields are unchanged,
    // add nothing: the reason is written once per change.
    output.status(parked.clone());
    assert_eq!(status_lines_for(SLOT).len(), lines.len());

    // A line that fits in 512 bytes stays one unchanged line.
    let mut short = parked;
    short.fields = vec![crate::native::StatusField {
        key: "block_reason",
        label: "Blocked",
        value: crate::native::StatusValue::Text(Arc::from("no step for stage")),
    }]
    .into();
    output.status(short);
    let after = status_lines_for(SLOT);
    assert_eq!(after.len(), lines.len() + 1);
    assert_eq!(
        after[lines.len()].message,
        "native Gatherer run=1 phase=blocked failure=none block_reason=no step for stage"
    );
}

#[test]
fn completed_native_status_survives_teardown_without_copying() {
    if !api::test_support::game_data_available() {
        return;
    }
    struct CompletingReporter(bool);

    impl Script for CompletingReporter {
        fn tick(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
            if self.0 {
                return Ok(ScriptFlow::Complete);
            }
            self.0 = true;
            tick.output.status(ScriptStatus {
                run: tick.cx.run(),
                card: crate::CompiledId("test"),
                phase: NativePhase::Complete,
                active_settings: 1,
                pending_settings: None,
                survival: crate::survival::SurvivalReport::default(),
                fields: Arc::from([
                    crate::native::StatusField {
                        key: "ground_waited_ticks",
                        label: "Ground pickup observed ticks",
                        value: crate::native::StatusValue::Integer(2),
                    },
                    crate::native::StatusField {
                        key: "ground_held",
                        label: "Ground pickup held",
                        value: crate::native::StatusValue::Integer(1),
                    },
                ]),
                failure: None,
            });
            Ok(ScriptFlow::Continue)
        }
    }

    let mut slot = SlotScript::new();
    slot.start_test_script(Box::new(CompletingReporter(false)), Some(selected()))
        .unwrap();
    tick(&mut slot);
    assert_eq!(slot.state(), RunState::Running);
    let completed = slot
        .native_status()
        .expect("the card published its final status");
    assert_eq!(completed.phase, NativePhase::Complete);

    tick(&mut slot);
    assert_eq!(slot.state(), RunState::Idle);
    assert!(slot.native_run().is_none());
    assert_eq!(
        slot.lifecycle_receipt.as_ref().unwrap().state,
        ScriptTerminalState::Completed
    );
    let retained = slot
        .native_status()
        .expect("completed status must remain reachable after teardown");
    assert!(
        Arc::ptr_eq(&completed, &retained),
        "retain the existing status Arc"
    );
    for (key, expected) in [("ground_waited_ticks", 2), ("ground_held", 1)] {
        assert!(retained.fields.iter().any(|field| {
            field.key == key
                && matches!(field.value, crate::native::StatusValue::Integer(value) if value == expected)
        }));
    }
    tick(&mut slot);
    assert!(Arc::ptr_eq(&completed, &slot.native_status().unwrap()));

    slot.start_test_script(Box::new(CompletingReporter(false)), Some(selected()))
        .unwrap();
    assert!(
        slot.native_status().is_none(),
        "a new run clears the old terminal status"
    );
    slot.stop();
}

#[test]
fn terminal_native_blocked_stop_logs_once_through_output_status() {
    if !api::test_support::game_data_available() {
        return;
    }
    install_status_line_sink();
    for (slot_name, phase, flow_blocked) in [
        ("status-blocked-flow-stop", NativePhase::Working, true),
        ("status-blocked-status-stop", NativePhase::Blocked, false),
    ] {
        let stops = Arc::new(AtomicU64::new(0));
        let cancels = Arc::new(AtomicU64::new(0));
        let mut slot = SlotScript::new();
        slot.start_test_script(
            Box::new(TerminalReporter {
                phase,
                flow_blocked,
                stops: Arc::clone(&stops),
                cancels: Arc::clone(&cancels),
                work: None,
            }),
            Some(selected()),
        )
        .unwrap();
        slot.compiled.as_mut().unwrap().output.account = Some(slot_name.into());
        tick(&mut slot);

        assert_eq!(slot.state(), RunState::Idle);
        assert_eq!(stops.load(Ordering::Relaxed), 1);
        assert_eq!(cancels.load(Ordering::Relaxed), 1);
        let blocked_lines = status_lines_for(slot_name)
            .into_iter()
            .filter(|line| line.message.contains("phase=blocked"))
            .collect::<Vec<_>>();
        assert_eq!(blocked_lines.len(), 1, "{slot_name}");
        assert_eq!(blocked_lines[0].level, api::hostlog::Level::Info);
        assert_eq!(blocked_lines[0].source, api::hostlog::Source::Script);
        assert_eq!(
            blocked_lines[0].message,
            "native test run=1 phase=blocked failure=no-route failure_message=no reachable bank under the walk permissions"
        );
    }
}

#[test]
fn terminal_native_blocked_stops_cleans_up_and_preserves_reason() {
    if !api::test_support::game_data_available() {
        return;
    }
    for (phase, flow_blocked) in [(NativePhase::Working, true), (NativePhase::Blocked, false)] {
        let stops = Arc::new(AtomicU64::new(0));
        let cancels = Arc::new(AtomicU64::new(0));
        let mut slot = SlotScript::new();
        slot.start_test_script(
            Box::new(TerminalReporter {
                phase,
                flow_blocked,
                stops: Arc::clone(&stops),
                cancels: Arc::clone(&cancels),
                work: None,
            }),
            Some(selected()),
        )
        .unwrap();
        slot.attach_source_identity("compiled:test");
        let control_generation = slot.control_generation;
        slot.card_stop_owed = false;
        let run = slot.native_run().unwrap();
        tick(&mut slot);
        assert_eq!(slot.state(), RunState::Idle);
        assert!(!slot.want_run);
        assert!(slot.native_run().is_none());
        assert!(slot.compiled.is_none());
        assert_eq!(slot.control_generation, control_generation + 1);
        assert!(
            slot.source_identity().is_none(),
            "normal Stop clears identity"
        );
        assert!(slot.card_stop_owed, "normal Stop owes fresh card cleanup");
        assert!(slot.retained.is_none(), "Stop releases retained work");
        assert!(!slot.has_native_actions());
        assert!(slot.native_quiet_read(Instant::now()).is_none());
        assert_eq!(stops.load(Ordering::Relaxed), 1);
        assert_eq!(cancels.load(Ordering::Relaxed), 1, "Stop cancels live work");
        let status = slot
            .native_status()
            .expect("terminal diagnostic survives Stop");
        assert_eq!(status.run, run);
        assert_eq!(status.phase, NativePhase::Blocked);
        assert_eq!(status.fields[0].key, "destination");
        assert_eq!(
            status.failure.as_ref().unwrap().message.as_ref(),
            "no reachable bank under the walk permissions"
        );
        assert_eq!(
            slot.lifecycle_receipt.as_ref().unwrap().state,
            ScriptTerminalState::Failed
        );
        let now = Instant::now() + crate::watchdog::HARD_STALL;
        assert_eq!(
            slot.feed_watchdog(now, Some((0, 0, 0)), &[], false, true, &[]),
            WatchdogAction::None
        );
        assert!(slot.restart_from_identity(now).is_err());
        slot.resume();
        slot.on_is_up(true);
        slot.reconnect_session_work();
        tick(&mut slot);
        assert_eq!(slot.state(), RunState::Idle, "no automatic resurrection");
        assert_eq!(slot.native_status().as_deref(), Some(status.as_ref()));
        assert_eq!(stops.load(Ordering::Relaxed), 1);
        slot.start_test_script(
            Box::new(TerminalReporter {
                phase: NativePhase::Waiting,
                flow_blocked: false,
                stops: Arc::clone(&stops),
                cancels: Arc::clone(&cancels),
                work: None,
            }),
            Some(selected()),
        )
        .unwrap();
        assert!(
            slot.native_status().is_none(),
            "explicit Start clears the old reason"
        );
        // The explicit Start is observed on a fresh server tick, not the
        // already-spent emission budget of the blocked tick.
        slot.on_game_tick(&mut ScriptCtx {
            driver: &mut NullDriver::default(),
            tick: 2,
            here: None,
            walk: None,
            walk_with: None,
            inv: None,
            snapshot: None,
            obj_names: None,
            compiled: crate::CompiledTick::default(),
        });
        assert_eq!(slot.state(), RunState::Running);
        assert!(slot.has_native_actions(), "the fixture really queues work");
        assert!(slot.native_quiet_read(Instant::now()).is_some());
        slot.stop();
        assert_eq!(stops.load(Ordering::Relaxed), 2);
        assert_eq!(cancels.load(Ordering::Relaxed), 2);
    }
}

/// A machine that waits for the page of its own interaction until dropped.
struct ModalWaitWork {
    _wait: crate::native::ModalWaitLease,
}

impl crate::native::NativeMachine for ModalWaitWork {
    type Args = ();
    type Output = ();

    fn begin(_: (), cx: &mut ActionContext<'_>) -> Result<Self, crate::native::ActionError> {
        Ok(Self {
            _wait: cx.begin_modal_wait(crate::native::WaitDeadline::AwaitingDispatch)?,
        })
    }

    fn poll(
        &mut self,
        _: &mut ActionContext<'_>,
    ) -> std::task::Poll<Result<(), crate::native::ActionError>> {
        std::task::Poll::Pending
    }
}

struct HoldsModalWait {
    work: Option<crate::native::ActionHandle<ModalWaitWork>>,
}

impl Script for HoldsModalWait {
    fn tick(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        if self.work.is_none() {
            self.work = Some(
                tick.actions
                    .begin::<ModalWaitWork>((), &mut tick.cx)
                    .expect("the machine takes its wait"),
            );
        }
        Ok(ScriptFlow::Continue)
    }
}

/// The host holds auto-run only while a script wait has an owner: Stop and a
/// session boundary revoke the native owner, so the next read is `None`.
#[test]
fn a_script_interaction_wait_ends_at_stop_and_at_a_session_boundary() {
    if !api::test_support::game_data_available() {
        return;
    }
    for session_boundary in [false, true] {
        let mut slot = SlotScript::new();
        slot.start_test_script(Box::new(HoldsModalWait { work: None }), Some(selected()))
            .unwrap();
        tick(&mut slot);
        assert!(
            slot.script_interaction_wait(Instant::now(), 1).is_some(),
            "the machine's wait is the host's hold"
        );
        if session_boundary {
            slot.reconnect_session_work();
        } else {
            slot.stop();
        }
        assert_eq!(
            slot.script_interaction_wait(Instant::now(), 1),
            None,
            "a dropped owner releases the hold at once (session boundary: {session_boundary})"
        );
    }
}

#[test]
fn native_waiting_keeps_running_until_its_own_terminal_bound() {
    if !api::test_support::game_data_available() {
        return;
    }
    let stops = Arc::new(AtomicU64::new(0));
    let cancels = Arc::new(AtomicU64::new(0));
    let mut slot = SlotScript::new();
    slot.start_test_script(
        Box::new(TerminalReporter {
            phase: NativePhase::Waiting,
            flow_blocked: false,
            stops: Arc::clone(&stops),
            cancels: Arc::clone(&cancels),
            work: None,
        }),
        Some(selected()),
    )
    .unwrap();
    let run = slot.native_run();
    for _ in 0..3 {
        tick(&mut slot);
        assert_eq!(slot.state(), RunState::Running);
        assert_eq!(slot.native_run(), run);
        assert_eq!(slot.native_status().unwrap().phase, NativePhase::Waiting);
    }
    assert_eq!(stops.load(Ordering::Relaxed), 0);
    assert_eq!(cancels.load(Ordering::Relaxed), 0);
    slot.stop();
    assert_eq!(cancels.load(Ordering::Relaxed), 1);
}

#[test]
fn host_world_members_reaches_the_native_snapshot_view() {
    if !api::test_support::game_data_available() {
        return;
    }
    use api::selected::Truth;
    struct Reads(Arc<std::sync::Mutex<Vec<Truth>>>);
    impl Script for Reads {
        fn tick(&mut self, cx: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
            self.0
                .lock()
                .unwrap()
                .push(cx.cx.snapshot().world_members());
            Ok(ScriptFlow::Continue)
        }
    }
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut slot = SlotScript::new();
    slot.bind_incarnation(10);
    assert_eq!(slot.world_members(), Truth::Unknown);
    slot.bind_world_members(Truth::True);
    assert_eq!(slot.world_members(), Truth::True);
    slot.start_test_script(Box::new(Reads(Arc::clone(&seen))), Some(selected()))
        .unwrap();
    for world in [Truth::True, Truth::False, Truth::Unknown] {
        slot.on_game_tick(&mut ScriptCtx {
            driver: &mut NullDriver::default(),
            tick: 1,
            here: None,
            walk: None,
            walk_with: None,
            inv: None,
            snapshot: None,
            obj_names: None,
            compiled: crate::CompiledTick {
                world_members: world,
                ..Default::default()
            },
        });
    }
    assert_eq!(
        *seen.lock().unwrap(),
        [Truth::True, Truth::False, Truth::Unknown]
    );
}
#[test]
fn compiled_evidence_wait_consumes_native_progress_but_not_watchdog_hard_stall() {
    if !api::test_support::game_data_available() {
        return;
    }
    struct WaitingProgress {
        waits: Arc<AtomicU64>,
    }

    impl Script for WaitingProgress {
        fn tick(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
            tick.note_progress();
            Ok(ScriptFlow::Continue)
        }

        fn waits_for_evidence(&self) -> bool {
            self.waits.fetch_add(1, Ordering::Relaxed);
            true
        }
    }

    let snapshot = gatherer_snapshot();
    let here = (1, 1, 0);
    let waits = Arc::new(AtomicU64::new(0));
    let mut slot = SlotScript::new();
    slot.bind_incarnation(10);
    slot.start_test_script(
        Box::new(WaitingProgress {
            waits: Arc::clone(&waits),
        }),
        Some(selected()),
    )
    .unwrap();

    let started = Instant::now();
    assert_eq!(
        slot.feed_watchdog(started, Some(here), &[], false, true, &[]),
        WatchdogAction::None
    );
    let before_progress = slot.watchdog.gameplay_stamp();
    let mut driver = NullDriver::default();
    slot.on_game_tick(&mut ScriptCtx {
        driver: &mut driver,
        tick: 1,
        here: Some(here),
        walk: None,
        walk_with: None,
        inv: None,
        snapshot: Some(&snapshot),
        obj_names: None,
        compiled: crate::CompiledTick::default(),
    });

    let run = slot.native_run().expect("compiled run remains active");
    assert_eq!(slot.evidence_wait_run, Some(run));
    assert_eq!(slot.native_runtime.pending_note_progress, Some(run));
    assert_eq!(
        slot.watchdog.gameplay_stamp(),
        before_progress,
        "the note is pending until the watchdog consumes it"
    );
    assert_eq!(waits.load(Ordering::Relaxed), 1);

    let consumed_at = Instant::now() + Duration::from_secs(1);
    slot.note_game_packet_tick(consumed_at);
    assert_eq!(
        slot.feed_watchdog(consumed_at, Some(here), &[], false, true, &[]),
        WatchdogAction::None
    );
    assert_eq!(slot.native_runtime.pending_note_progress, None);
    assert_eq!(slot.watchdog.gameplay_stamp(), Some(consumed_at));

    let wedge_at = consumed_at + crate::watchdog::WEDGE;
    slot.note_game_packet_tick(wedge_at);
    assert_eq!(
        slot.feed_watchdog(wedge_at, Some(here), &[], false, true, &[]),
        WatchdogAction::None,
        "the admitted evidence wait suspends only the gameplay wedge"
    );
    assert_eq!(slot.watchdog.gameplay_stamp(), Some(consumed_at));

    let stall_at = consumed_at + crate::watchdog::HARD_STALL;
    slot.note_game_packet_tick(stall_at);
    assert_eq!(
        slot.feed_watchdog(stall_at, Some(here), &[], false, true, &[]),
        WatchdogAction::Restart {
            reason: crate::watchdog::RestartReason::Stall,
        },
        "the wait never hides the scheduler hard stall"
    );
    slot.stop();
    assert_eq!(slot.evidence_wait_run, None);
    assert_eq!(slot.native_runtime.pending_note_progress, None);
    assert_eq!(
        slot.feed_watchdog(
            stall_at + Duration::from_secs(1),
            Some(here),
            &[],
            false,
            true,
            &[]
        ),
        WatchdogAction::None,
        "Stop retires the cached wait and pending native progress"
    );
}

#[test]
fn compiled_evidence_wait_requires_a_ready_live_observation() {
    if !api::test_support::game_data_available() {
        return;
    }
    struct Waiter(Arc<AtomicU64>);
    impl Script for Waiter {
        fn tick(&mut self, _tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
            Ok(ScriptFlow::Continue)
        }

        fn waits_for_evidence(&self) -> bool {
            self.0.fetch_add(1, Ordering::Relaxed);
            true
        }
    }

    let calls = Arc::new(AtomicU64::new(0));
    let mut slot = SlotScript::new();
    slot.bind_incarnation(10);
    slot.start_test_script(Box::new(Waiter(Arc::clone(&calls))), Some(selected()))
        .unwrap();
    let mut driver = NullDriver::default();
    slot.on_game_tick(&mut ScriptCtx {
        driver: &mut driver,
        tick: 1,
        here: None,
        walk: None,
        walk_with: None,
        inv: None,
        snapshot: None,
        obj_names: None,
        compiled: crate::CompiledTick::default(),
    });

    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert_eq!(slot.evidence_wait_run, None);
    let mut rebuilding = gatherer_snapshot();
    rebuilding.seed_ingame(1);
    slot.on_game_tick(&mut ScriptCtx {
        driver: &mut driver,
        tick: 2,
        here: Some((1, 1, 0)),
        walk: None,
        walk_with: None,
        inv: None,
        snapshot: Some(&rebuilding),
        obj_names: None,
        compiled: crate::CompiledTick::default(),
    });
    assert_eq!(
        calls.load(Ordering::Relaxed),
        0,
        "a rebuild is not a ready observation"
    );
    assert_eq!(slot.evidence_wait_run, None);
}

#[cfg(feature = "test-hooks")]
#[test]
fn native_interact_note_progress_remains_rejected() {
    if !api::test_support::game_data_available() {
        return;
    }
    use crate::interact::InteractReq;

    struct EmitsNote;
    impl Script for EmitsNote {
        fn tick(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
            tick.queue_test_interaction(InteractReq::NoteProgress);
            Ok(ScriptFlow::Continue)
        }
    }

    let mut slot = SlotScript::new();
    slot.bind_incarnation(10);
    slot.start_test_script(Box::new(EmitsNote), Some(selected()))
        .unwrap();
    tick(&mut slot);
    slot.dispatch_seat_rows();
    let lifecycle = slot.drain_lifecycle();
    assert!(
        !lifecycle.contains(&InteractReq::NoteProgress),
        "native callers use NativeTick::note_progress, never the emitted lifecycle row"
    );
    assert!(slot.native_runtime.pending_note_progress.is_none());
}

fn poll_ready_evidence_wait_card(
    slot: &mut SlotScript,
    snapshot: &api::snapshot::GameSnapshot,
    tick: u64,
) {
    slot.on_game_tick(&mut ScriptCtx {
        driver: &mut NullDriver::default(),
        tick,
        here: Some((1, 1, 0)),
        walk: None,
        walk_with: None,
        inv: None,
        snapshot: Some(snapshot),
        obj_names: None,
        compiled: crate::CompiledTick::default(),
    });
}

#[test]
fn compiled_live_child_blocks_evidence_wait_and_still_requests_wedge_anchor() {
    if !api::test_support::game_data_available() {
        return;
    }
    struct WaitingChild {
        release: Arc<AtomicU64>,
        anchor_requests: Arc<AtomicU64>,
        child: Option<crate::native::ActionHandle<Park>>,
    }
    impl Script for WaitingChild {
        fn tick(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
            if self.release.load(Ordering::Relaxed) != 0 {
                self.child.take();
            } else if self.child.is_none() {
                self.child = Some(tick.actions.begin::<Park>((), &mut tick.cx).unwrap());
            }
            Ok(ScriptFlow::Continue)
        }

        fn waits_for_evidence(&self) -> bool {
            true
        }

        fn recovery_anchor(&self) -> Option<api::snapshot::WorldTile> {
            self.anchor_requests.fetch_add(1, Ordering::Relaxed);
            Some(api::snapshot::WorldTile {
                x: 20,
                z: 1,
                level: 0,
            })
        }
    }

    let release = Arc::new(AtomicU64::new(0));
    let anchor_requests = Arc::new(AtomicU64::new(0));
    let snapshot = gatherer_snapshot();
    let mut slot = SlotScript::new();
    slot.bind_incarnation(10);
    slot.start_test_script(
        Box::new(WaitingChild {
            release: Arc::clone(&release),
            anchor_requests: Arc::clone(&anchor_requests),
            child: None,
        }),
        Some(selected()),
    )
    .unwrap();
    let started = Instant::now();
    assert_eq!(
        slot.feed_watchdog(started, Some((1, 1, 0)), &[], false, true, &[]),
        WatchdogAction::None
    );
    poll_ready_evidence_wait_card(&mut slot, &snapshot, 1);
    assert!(
        slot.foreground_action_active(),
        "the child has a live ledger owner"
    );
    assert!(
        !slot.has_native_actions(),
        "the owner gate is needed even without an emitted packet"
    );
    assert_eq!(
        slot.evidence_wait_run, None,
        "a live child cannot enter the wait during a poll"
    );

    // A cached wait must also be rechecked at feed time, independently of the
    // poll-time gate. This is the previously idle run's still-current key.
    slot.evidence_wait_run = slot.native_run();
    let wedge_at = started + crate::watchdog::WEDGE;
    slot.watchdog.stamp_scheduler(wedge_at);
    slot.note_game_packet_tick(wedge_at);
    assert_eq!(
        slot.feed_watchdog(wedge_at, Some((1, 1, 0)), &[], false, true, &[]),
        WatchdogAction::ArmWalk {
            x: 20,
            z: 1,
            level: 0
        },
        "SlotScript must process RequestAnchor at WEDGE, not suppress the wedge",
    );
    assert_eq!(
        anchor_requests.load(Ordering::Relaxed),
        1,
        "the slot synchronously answers RequestAnchor"
    );
    assert_eq!(slot.evidence_wait_run, None);

    assert_eq!(
        slot.watchdog.abort_owned_recovery(),
        WatchdogAction::AbortWalk
    );
    release.store(1, Ordering::Relaxed);
    poll_ready_evidence_wait_card(&mut slot, &snapshot, 2);
    assert!(!slot.foreground_action_active());
    assert!(!slot.has_native_actions());
    assert_eq!(
        slot.evidence_wait_run,
        slot.native_run(),
        "retiring the child admits the wait again"
    );
    let idle_at = wedge_at + Duration::from_secs(1);
    slot.watchdog.stamp_scheduler(idle_at);
    slot.note_game_packet_tick(idle_at);
    assert_eq!(
        slot.feed_watchdog(idle_at, Some((1, 1, 0)), &[], false, true, &[]),
        WatchdogAction::None
    );
    assert_eq!(anchor_requests.load(Ordering::Relaxed), 1);
}

fn pending_native_evidence_wait_slot() -> SlotScript {
    struct WaitingProgress;
    impl Script for WaitingProgress {
        fn tick(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
            tick.note_progress();
            Ok(ScriptFlow::Continue)
        }

        fn waits_for_evidence(&self) -> bool {
            true
        }
    }
    let snapshot = gatherer_snapshot();
    let mut slot = SlotScript::new();
    slot.bind_incarnation(10);
    slot.start_test_script(Box::new(WaitingProgress), Some(selected()))
        .unwrap();
    let started = Instant::now();
    assert_eq!(
        slot.feed_watchdog(started, Some((1, 1, 0)), &[], false, true, &[]),
        WatchdogAction::None
    );
    poll_ready_evidence_wait_card(&mut slot, &snapshot, 1);
    let run = slot.native_run().unwrap();
    assert_eq!(slot.native_runtime.pending_note_progress, Some(run));
    assert_eq!(slot.evidence_wait_run, Some(run));
    slot
}

#[test]
fn compiled_pending_progress_and_wait_clear_at_each_ineligible_boundary() {
    if !api::test_support::game_data_available() {
        return;
    }
    #[derive(Debug, Clone, Copy)]
    enum Boundary {
        Pause,
        HostHold,
        SessionChange,
        NotUp,
        IneligibleFeed,
    }
    for boundary in [
        Boundary::Pause,
        Boundary::HostHold,
        Boundary::SessionChange,
        Boundary::NotUp,
        Boundary::IneligibleFeed,
    ] {
        let mut slot = pending_native_evidence_wait_slot();
        let gameplay = slot.watchdog.gameplay_stamp();
        let now = Instant::now() + Duration::from_secs(1);
        match boundary {
            Boundary::Pause => slot.pause(),
            Boundary::HostHold => slot.seat_host_hold(true),
            Boundary::SessionChange => {
                let previous = slot.native_run().unwrap();
                let next = RunKey {
                    session: previous.session + 1,
                    ..previous
                };
                slot.align_seat_session(next.session_key());
                assert_eq!(slot.native_run(), Some(next));
            }
            Boundary::NotUp => slot.on_is_up(false),
            Boundary::IneligibleFeed => {
                slot.note_game_packet_tick(now);
                assert_eq!(
                    slot.feed_watchdog(now, Some((1, 1, 0)), &[], true, false, &[]),
                    WatchdogAction::None
                );
            }
        }
        assert_eq!(
            slot.native_runtime.pending_note_progress, None,
            "{boundary:?}"
        );
        assert_eq!(slot.evidence_wait_run, None, "{boundary:?}");
        assert_eq!(
            slot.watchdog.gameplay_stamp(),
            gameplay,
            "the boundary cannot consume the old stamp: {boundary:?}"
        );
        let frozen = matches!(
            boundary,
            Boundary::Pause | Boundary::NotUp | Boundary::IneligibleFeed
        );
        slot.note_game_packet_tick(now);
        assert_eq!(
            slot.feed_watchdog(now, Some((1, 1, 0)), &[], frozen, !frozen, &[]),
            WatchdogAction::None,
            "{boundary:?}"
        );
        assert_eq!(
            slot.watchdog.gameplay_stamp(),
            gameplay,
            "the next feed cannot consume pre-boundary progress: {boundary:?}"
        );
        assert_eq!(
            slot.native_runtime.pending_note_progress, None,
            "{boundary:?}"
        );
        assert_eq!(slot.evidence_wait_run, None, "{boundary:?}");
    }
}

#[test]
fn compiled_queued_seat_row_alone_blocks_evidence_wait() {
    if !api::test_support::game_data_available() {
        return;
    }
    use crate::interact::InteractReq;
    use api::script_contract::EmissionClass;

    struct Waiting;
    impl Script for Waiting {
        fn tick(&mut self, _tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
            Ok(ScriptFlow::Continue)
        }

        fn waits_for_evidence(&self) -> bool {
            true
        }

        fn recovery_anchor(&self) -> Option<api::snapshot::WorldTile> {
            Some(api::snapshot::WorldTile {
                x: 20,
                z: 1,
                level: 0,
            })
        }
    }

    let snapshot = gatherer_snapshot();
    let mut slot = SlotScript::new();
    slot.bind_incarnation(10);
    slot.start_test_script(Box::new(Waiting), Some(selected()))
        .unwrap();
    let started = Instant::now();
    assert_eq!(
        slot.feed_watchdog(started, Some((1, 1, 0)), &[], false, true, &[]),
        WatchdogAction::None,
    );
    poll_ready_evidence_wait_card(&mut slot, &snapshot, 1);
    assert_eq!(slot.evidence_wait_run, slot.native_run());
    slot.seat
        .as_mut()
        .expect("compiled execution seat")
        .push(
            super::SeatEffect::Interact(crate::interact::QueuedInteract {
                req: InteractReq::WalkTo {
                    x: 20,
                    z: 1,
                    level: 0,
                },
                observed_walk_outcome_seq: 0,
            }),
            EmissionClass::Gameplay,
            EmissionSource::Root,
            None,
        )
        .unwrap();
    assert!(
        !slot.foreground_action_active(),
        "no ledger owner or delivery row"
    );
    assert!(
        slot.has_native_actions(),
        "only the seat's queued row is active"
    );
    poll_ready_evidence_wait_card(&mut slot, &snapshot, 2);
    assert!(!slot.foreground_action_active());
    assert!(slot.has_native_actions());
    assert_eq!(
        slot.evidence_wait_run, None,
        "poll rejects queued seat work"
    );

    // Exercise the feed-time term independently of the poll-time term.
    slot.evidence_wait_run = slot.native_run();
    let wedge_at = started + crate::watchdog::WEDGE;
    slot.watchdog.stamp_scheduler(wedge_at);
    slot.note_game_packet_tick(wedge_at);
    assert_eq!(
        slot.feed_watchdog(wedge_at, Some((1, 1, 0)), &[], false, true, &[]),
        WatchdogAction::ArmWalk {
            x: 20,
            z: 1,
            level: 0
        },
        "queued seat work cannot suppress the wedge",
    );
    assert_eq!(slot.evidence_wait_run, None);
    assert_eq!(
        slot.watchdog.abort_owned_recovery(),
        WatchdogAction::AbortWalk
    );
    let (_, rows, _) = slot.drain_host_interacts(None);
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].req,
        InteractReq::WalkTo {
            x: 20,
            z: 1,
            level: 0
        }
    );
    assert!(!slot.foreground_action_active());
    assert!(!slot.has_native_actions());
    poll_ready_evidence_wait_card(&mut slot, &snapshot, 3);
    assert_eq!(
        slot.evidence_wait_run,
        slot.native_run(),
        "dispatch readmits the wait"
    );
}

#[test]
fn vendor_facts_frame_port_borrows_the_world_arc_without_clones_or_allocations() {
    let facts = Arc::new(api::service_pick::ShopKeeperFacts::default());
    let mut driver = NullDriver::default();
    let ctx = ScriptCtx {
        driver: &mut driver,
        tick: 1,
        here: None,
        walk: None,
        walk_with: None,
        inv: None,
        snapshot: None,
        obj_names: None,
        compiled: crate::CompiledTick {
            shop_keepers: Some(&facts),
            ..Default::default()
        },
    };
    let run = api::selected::RunKey {
        slot: 10,
        run: 1,
        session: 1,
    };
    let mut retained = RetainedMemory::default();
    let mut runtime = crate::native::ledger::Runtime::default();
    let check = |cx: crate::native::ActionContext<'_>| {
        assert!(std::ptr::eq(cx.shop_keepers.unwrap(), &facts));
        assert_eq!(Arc::strong_count(&facts), 1);
    };
    check(super::compiled::frame_context(
        &ctx,
        run,
        api::selected::ClientRevision::R289,
        &mut retained,
        &mut runtime,
    ));
    let measured = allocation_counter::measure(|| {
        for _ in 0..1_000 {
            check(super::compiled::frame_context(
                &ctx,
                run,
                api::selected::ClientRevision::R289,
                &mut retained,
                &mut runtime,
            ));
        }
    });
    assert_eq!(measured.count_total, 0);
    assert_eq!(Arc::strong_count(&facts), 1);
}

#[test]
fn gatherer_supply_park_keeps_its_run_controls_and_non_gameplay_watchdogs() {
    if !api::test_support::game_data_available() {
        return;
    }
    use api::bank_memory::{BankMemory, Origin};

    let mut snapshot = gatherer_snapshot();
    snapshot.seed_inventory(Vec::new(), 28);
    snapshot.seed_equipment(Vec::new());
    let mut memory = BankMemory::seeded(&[], Origin::Session);
    let mut slot = gatherer_slot(94);
    let started = Instant::now();
    assert_eq!(
        slot.feed_watchdog(started, Some((1, 1, 0)), &[], false, true, &[]),
        WatchdogAction::None
    );
    let run = slot.native_run().unwrap();
    gatherer_tick_with_bank(&mut slot, &snapshot, 1, Some(&memory));
    let parked = slot.native_status().expect("parked Gatherer status");
    assert_eq!(parked.phase, NativePhase::Blocked);
    assert!(parked.failure.is_none(), "a supply park is not terminal");
    assert_eq!(slot.state(), RunState::Running);
    assert_eq!(slot.native_run(), Some(run));
    assert!(
        slot.dispatch_open(),
        "a no-failure supply park keeps gameplay dispatch open"
    );
    assert!(
        !slot.watchdog.frozen(),
        "a no-failure supply park does not freeze watchdog deadlines"
    );
    assert_eq!(
        slot.evidence_wait_run,
        Some(run),
        "a no-failure supply park admits evidence-idle gameplay suspension"
    );
    assert!(!slot.has_native_actions());
    assert!(!slot.foreground_action_active());
    let reason = parked
        .fields
        .iter()
        .find(|field| field.key == "block_reason")
        .unwrap();
    assert!(
        matches!(&reason.value, crate::native::StatusValue::Text(text) if text.contains("axe") && text.contains("waiting:"))
    );
    let calls = crate::acquire::plan::calls_for_test();
    for tick in 2..12 {
        gatherer_tick_with_bank(&mut slot, &snapshot, tick, Some(&memory));
    }
    assert_eq!(crate::acquire::plan::calls_for_test(), calls);
    assert_eq!(slot.native_status().as_deref(), Some(parked.as_ref()));

    let wedge_at = started + crate::watchdog::WEDGE;
    slot.watchdog.stamp_scheduler(wedge_at);
    slot.note_game_packet_tick(wedge_at);
    assert_eq!(
        slot.feed_watchdog(wedge_at, Some((1, 1, 0)), &[], false, true, &[]),
        WatchdogAction::None,
        "only gameplay recovery pauses"
    );
    let packet_gap = wedge_at + crate::watchdog::SCHEDULER_WARN;
    slot.watchdog.stamp_scheduler(packet_gap);
    assert_eq!(
        slot.feed_watchdog(packet_gap, Some((1, 1, 0)), &[], false, true, &[]),
        WatchdogAction::WarnNoGamePackets,
        "the transport warning remains active"
    );

    slot.pause();
    assert_eq!(slot.state(), RunState::Paused);
    slot.resume();
    gatherer_tick_with_bank(&mut slot, &snapshot, 12, Some(&memory));
    assert_eq!(crate::acquire::plan::calls_for_test(), calls + 1);
    assert_eq!(slot.native_run(), Some(run));
    assert_eq!(slot.native_status().unwrap().phase, NativePhase::Blocked);
    assert_eq!(slot.state(), RunState::Running);
    assert_eq!(slot.evidence_wait_run, Some(run));

    memory.relogged();
    slot.on_is_up(false);
    slot.reconnect_session_work();
    slot.on_is_up(true);
    gatherer_tick_with_bank(&mut slot, &snapshot, 13, Some(&memory));
    assert_eq!(crate::acquire::plan::calls_for_test(), calls + 1);
    let rekeyed = slot.native_run().unwrap();
    assert_eq!(rekeyed.run, run.run);
    assert_ne!(rekeyed.session, run.session);
    assert_eq!(slot.native_status().unwrap().phase, NativePhase::Blocked);
    assert!(
        !slot.has_native_actions(),
        "a saved bank hint cannot wake a park"
    );

    let stalled = packet_gap + crate::watchdog::HARD_STALL;
    slot.note_game_packet_tick(stalled);
    assert_eq!(
        slot.feed_watchdog(stalled, Some((1, 1, 0)), &[], false, true, &[]),
        WatchdogAction::Restart {
            reason: crate::watchdog::RestartReason::Stall,
        },
        "the scheduler deadline remains active"
    );
    restart_and_settle(&mut slot, stalled);
    let restarted = slot.native_run().unwrap();
    assert!(restarted.run > run.run, "a no-failure block allows restart");
    assert_eq!(slot.state(), RunState::Running);
    slot.stop();
    assert_eq!(slot.state(), RunState::Idle);
    assert!(slot.native_run().is_none());
    assert!(slot.native_status().is_none());
    assert!(slot.evidence_wait_run.is_none());
    assert!(!slot.has_native_actions());
}

/// Ends its run on the first tick with the flow it was given.
struct EndsRun(ScriptFlow);

impl Script for EndsRun {
    fn tick(&mut self, _: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        Ok(self.0.clone())
    }
}

fn start_ending_with(slot: &mut SlotScript, flow: ScriptFlow) -> u64 {
    slot.start_test_script(Box::new(EndsRun(flow)), Some(selected()))
        .unwrap();
    slot.native_run().expect("the test run is installed").run
}

#[test]
fn a_blocked_run_keeps_a_failed_receipt_for_the_generation_it_ran_under() {
    if !api::test_support::game_data_available() {
        return;
    }
    let reason = "search_result=Refusal; NoWayOut: ends inside Lesser demon (L82)";
    let mut slot = SlotScript::new();
    let run = start_ending_with(
        &mut slot,
        ScriptFlow::Blocked(ScriptFailure {
            code: "queue-blocked".into(),
            message: reason.into(),
        }),
    );
    assert_eq!(
        slot.failed_lifecycle_since(run),
        None,
        "a live run has no receipt"
    );

    tick(&mut slot);
    assert_eq!(slot.state(), RunState::Idle);
    assert!(
        slot.runtime_generation() > run,
        "the blocked Stop moves the slot past the run it ended"
    );
    assert_eq!(slot.failed_lifecycle_since(run), Some(reason));
    assert_eq!(slot.failed_lifecycle_since(run - 1), Some(reason));
    assert_eq!(
        slot.failed_lifecycle_since(run + 1),
        None,
        "a Start after the failed run is not the run that failed"
    );
}

#[test]
fn completed_and_cancelled_receipts_are_not_failures() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut slot = SlotScript::new();
    let run = start_ending_with(&mut slot, ScriptFlow::Complete);
    tick(&mut slot);
    assert_eq!(
        slot.lifecycle_receipt().map(|receipt| receipt.state),
        Some(ScriptTerminalState::Completed)
    );
    assert_eq!(slot.failed_lifecycle_since(run), None);

    let run = start_ending_with(&mut slot, ScriptFlow::Continue);
    slot.stop();
    assert_eq!(
        slot.lifecycle_receipt().map(|receipt| receipt.state),
        Some(ScriptTerminalState::Cancelled)
    );
    assert_eq!(slot.failed_lifecycle_since(run), None);
}
