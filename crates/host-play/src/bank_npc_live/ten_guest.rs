use super::super::run_with_template;
use super::burst_frame::bank_pick_burst_frame;
use super::burst_observe::{
    bank_pick_burst_account_snapshots, observe_bank_pick_burst_full, sample_bank_pick_burst_owners,
    sample_bank_pick_burst_work,
};
use super::burst_script::BankPickBurstScript;
use super::burst_types::{
    BankPickBurstAdmission, BankPickBurstGuest, BankPickBurstPrep, BankPickBurstServiceSample,
    BANK_PICK_BURST_BANK, BANK_PICK_BURST_GUESTS, BANK_PICK_BURST_HOLDERS, BANK_PICK_BURST_ORIGIN,
    BANK_PICK_BURST_TIMEOUT,
};
use super::leg_types::{install_throwaway_home, live, post_relog_login};
use super::teller_live::live_teller_profile;
use crate::{Play, ScriptStartHandle, SharedClientTemplate};
use parking_lot::Mutex;
use script::work_admission::WorkService;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use vault::{Profile, ProfileSettings};

#[cfg_attr(test, test)]
#[cfg_attr(
    test,
    ignore = "requires LIVE=1, BOT_LIVE_NAME_PREFIX, LIVE_EVIDENCE_DIR, local 289 assets and GATHERER_GAME_PORT/GATHERER_HTTP_PORT naming a local 289 engine (Engine A 44594/1080 by default)"
)]
pub fn live_ten_guest_shared_bank_pick_full_retry_burst() {
    let holder_card = install_holder_card();
    let env = assert_live_environment();
    let home = install_throwaway_home();
    let (_profile, template, selected, facts) = load_bank_fixture(&home.path);
    let names = mint_guest_names(&env.prefix);
    let (epoch, evidence_file) = evidence_file_for(&env, &names[0]);
    let rig = start_burst_rig(template, selected, facts, names, holder_card);

    let mut state = BurstLoopState::new();
    run_burst_loop(&rig, &mut state);
    let settled = settle_run(&rig);
    let verdicts = Verdicts::derive(&rig, &state, &settled);
    let evidence = burst_evidence(&rig, &env, &state, &settled, &verdicts, epoch);
    write_evidence(&evidence_file, &evidence, rig.started);
    assert_verdicts(&verdicts, &evidence);
}

/// Installs the Sherlock holder card when JS is compiled in; otherwise the native Gatherer card.
fn install_holder_card() -> script::CompiledId {
    // Keep Sherlock as the full-build holder. Without JS, the real Gatherer
    // card's empty settings bag below supplies its compiled defaults.
    #[cfg(feature = "js")]
    script_js::install_cards()
        .expect("install canonical Sherlock card for native preparation burst");
    #[cfg(feature = "js")]
    let holder_card = script::CompiledId("Sherlock");
    #[cfg(not(feature = "js"))]
    let holder_card = script::CompiledId("Gatherer");
    holder_card
}

fn assert_live_environment() -> LiveEnvironment {
    assert!(
        live(),
        "live_ten_guest_shared_bank_pick_full_retry_burst requires LIVE=1"
    );
    let prefix = std::env::var("BOT_LIVE_NAME_PREFIX")
        .expect("ten-guest bank-pick burst requires BOT_LIVE_NAME_PREFIX");
    assert!(
        !prefix.is_empty() && prefix.len() <= 4 && prefix.is_ascii(),
        "BOT_LIVE_NAME_PREFIX must be 1–4 ASCII bytes"
    );
    let game_port = crate::live_ports::game_port();
    let http_port = crate::live_ports::http_port();
    assert_eq!(
        std::env::var("GATHERER_GAME_PORT").unwrap_or_default(),
        game_port.to_string(),
        "ten-guest bank-pick burst must use the configured engine game port"
    );
    assert_eq!(
        std::env::var("GATHERER_HTTP_PORT").unwrap_or_default(),
        http_port.to_string(),
        "ten-guest bank-pick burst must use the configured engine HTTP port"
    );
    let evidence_root = PathBuf::from(
        std::env::var_os("LIVE_EVIDENCE_DIR")
            .expect("ten-guest bank-pick burst requires LIVE_EVIDENCE_DIR"),
    );
    std::fs::create_dir_all(&evidence_root).expect("create ten-guest evidence root");
    LiveEnvironment {
        prefix,
        game_port,
        http_port,
        evidence_root,
    }
}

/// Loads the selected local-289 profile, template, selected game data and bank facts.
fn load_bank_fixture(
    scratch: &Path,
) -> (
    Arc<super::super::ServerProfile>,
    Arc<SharedClientTemplate>,
    Arc<api::game_data::SelectedGameData>,
    Arc<api::named_banks::NamedBankFacts>,
) {
    let (profile, template, selected, facts) =
        live_teller_profile(scratch).expect("load selected local 289 bank-pick facts");
    assert_selected_bank_geometry(&template, &facts);
    (profile, template, selected, facts)
}

fn assert_selected_bank_geometry(
    template: &Arc<SharedClientTemplate>,
    facts: &api::named_banks::NamedBankFacts,
) {
    let world = template
        .world()
        .expect("ten-guest native bank selection requires the selected navigation world");
    assert!(
        world.collision.standable(BANK_PICK_BURST_ORIGIN),
        "real Draynor street origin is not standable in the selected navigation pack"
    );
    let target = facts
        .banks()
        .iter()
        .find(|bank| bank.name == BANK_PICK_BURST_BANK)
        .expect("selected facts must contain Varrock West");
    assert!(
        target.routable,
        "Varrock West must have selected-content routing geometry"
    );
}

fn mint_guest_names(prefix: &str) -> Vec<String> {
    let names = super::super::mint_live_names(BANK_PICK_BURST_GUESTS);
    assert_eq!(names.len(), BANK_PICK_BURST_GUESTS);
    assert!(
        names.iter().all(|name| name.starts_with(prefix)),
        "minted guest account names must use BOT_LIVE_NAME_PREFIX"
    );
    assert_eq!(
        names.iter().collect::<HashSet<_>>().len(),
        BANK_PICK_BURST_GUESTS,
        "ten fresh guest names must be unique"
    );
    names
}

/// Returns the wall-clock epoch stamp and the evidence file path for this run.
fn evidence_file_for(env: &LiveEnvironment, first_account: &str) -> (u64, PathBuf) {
    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    let evidence_file = env.evidence_root.join(format!(
        "bank_pick_ten_guest_{first_account}_utc-{epoch}Z.json"
    ));
    (epoch, evidence_file)
}

fn start_burst_rig(
    template: Arc<SharedClientTemplate>,
    selected: Arc<api::game_data::SelectedGameData>,
    facts: Arc<api::named_banks::NamedBankFacts>,
    names: Vec<String>,
    holder_card: script::CompiledId,
) -> BurstRig {
    let interaction_account = names[0].clone();
    let service =
        WorkService::shared().expect("shared WorkAdmission must be available before the burst");
    assert_admission_idle(&service);
    let started = Instant::now();
    let guest_map = new_guest_map(&names);
    let start_gate = Arc::new(AtomicBool::new(false));
    let play = start_real_play(template, &names, &guest_map, started);
    assert_eq!(
        play.named_banks().banks(),
        facts.banks(),
        "Play and all native scripts must use the same selected bank roster"
    );
    let start = play.script_start_handle();
    BurstRig {
        play,
        start,
        service,
        names,
        interaction_account,
        facts,
        selected,
        guest_map,
        start_gate,
        started,
        holder_card,
    }
}

fn assert_admission_idle(service: &Arc<Mutex<WorkService>>) {
    let service = service.lock();
    assert!(
        service.worker_available() && service.health().is_none(),
        "shared WorkAdmission must be healthy before the burst"
    );
    let capacity = service.capacity();
    assert_eq!(
        capacity,
        api::work::WorkCapacity::EMPTY,
        "ten-guest burst must start with no charged WorkAdmission jobs"
    );
}

fn new_guest_map(names: &[String]) -> GuestMap {
    Arc::new(Mutex::new(
        names
            .iter()
            .cloned()
            .map(|name| (name, Arc::new(Mutex::new(BankPickBurstGuest::new()))))
            .collect::<HashMap<_, _>>(),
    ))
}

fn start_real_play(
    template: Arc<SharedClientTemplate>,
    names: &[String],
    guest_map: &GuestMap,
    started: Instant,
) -> Play {
    let frame_guests = Arc::clone(guest_map);
    let entries = super::super::mint_live_entries(names);
    assert_eq!(
        entries.len(),
        BANK_PICK_BURST_GUESTS,
        "mint ten unique login entries for the ten fresh accounts"
    );
    run_with_template(
        template,
        true,
        entries
            .into_iter()
            .enumerate()
            .map(|(index, (username, password))| Profile {
                username,
                password: password.into(),
                uid: 274_279_200 + index as i32,
                settings: ProfileSettings::default(),
            })
            .collect(),
        |_| (None, None),
        move |client, account, _| bank_pick_burst_frame(client, account, &frame_guests, started),
    )
    .expect("start one real Play process with ten guest slots")
}

/// Drives the sampling loop until the full window settles, the preparation
/// fails, or the deadline passes; then releases the gate and holders.
fn run_burst_loop(rig: &BurstRig, state: &mut BurstLoopState) {
    let deadline = rig.started + BANK_PICK_BURST_TIMEOUT;
    loop {
        let sample = sample_bank_pick_burst_work(
            &rig.service,
            &mut state.admission,
            rig.started,
            &state.run_keys,
        );
        sample_bank_pick_burst_owners(
            &rig.play,
            &mut state.admission,
            sample.capacity_sequence,
            rig.started,
            &state.run_keys,
        );
        let snapshots = bank_pick_burst_account_snapshots(&rig.names, &rig.guest_map);
        post_relog_for_waiting(rig, state, &snapshots);
        if !state.attempted_start && start_when_ready(rig, state, &snapshots) {
            break;
        }
        if state.attempted_start
            && !state.gate_released
            && state.run_keys.len() == BANK_PICK_BURST_GUESTS
        {
            saturate_and_release(rig, state);
        }
        let snapshots = bank_pick_burst_account_snapshots(&rig.names, &rig.guest_map);
        if state.gate_released && observe_full_window(rig, state, &sample, &snapshots) {
            break;
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    state.saturation_holders.clear();

    if !state.gate_released {
        rig.start_gate.store(true, Ordering::Release);
    }
}

fn post_relog_for_waiting(rig: &BurstRig, state: &mut BurstLoopState, snapshots: &GuestSnapshots) {
    for (account, guest) in snapshots {
        if guest.phase == BankPickBurstPrep::WaitRelog && state.relog_posted.insert(account.clone())
        {
            post_relog_login(&rig.play, account);
        }
    }
}

        if !attempted_start {
            let all_ready = snapshots.len() == BANK_PICK_BURST_GUESTS
                && snapshots
                    .iter()
                    .all(|(_, guest)| guest.phase == BankPickBurstPrep::Ready);
            let prep_failed = snapshots
                .iter()
                .any(|(_, guest)| guest.phase == BankPickBurstPrep::Failed);
            if all_ready {
                attempted_start = true;
                for account in &names {
                    let guest = guest_map
                        .lock()
                        .get(account)
                        .cloned()
                        .expect("every minted account has a preparation owner");
                    let script = BankPickBurstScript::new(
                        account.clone(),
                        interaction_account.clone(),
                        Arc::clone(&facts),
                        guest.clone(),
                        Arc::clone(&start_gate),
                        started,
                    );
                    match start.start_test_script(
                        account,
                        Box::new(script),
                        Some(Arc::clone(&selected)),
                    ) {
                        Ok(run) if play.script_native_run(account) == Some(run) => {
                            run_keys.push((run, account.clone()));
                            play.wake(account);
                        }
                        Ok(_) => guest.lock().fail(
                            "real Play did not publish the started bank-pick native run".into(),
                            started,
                        ),
                        Err(error) => guest.lock().fail(
                            format!("real Play rejected the native bank-pick script: {error}"),
                            started,
                        ),
                    }
                }
            } else if prep_failed {
                break;
            }
        }
        false
    } else {
        prep_failed
    }
}

fn start_guest_script(rig: &BurstRig, state: &mut BurstLoopState, account: &str) {
    let guest = rig
        .guest_map
        .lock()
        .get(account)
        .cloned()
        .expect("every minted account has a preparation owner");
    let script = BankPickBurstScript::new(
        account.to_owned(),
        rig.interaction_account.clone(),
        Arc::clone(&rig.facts),
        guest.clone(),
        Arc::clone(&rig.start_gate),
        rig.started,
    );
    match rig
        .start
        .start_test_script(account, Box::new(script), Some(Arc::clone(&rig.selected)))
    {
        Ok(run) if rig.play.script_native_run(account) == Some(run) => {
            state.run_keys.push((run, account.to_owned()));
            rig.play.wake(account);
        }
        Ok(_) => guest.lock().fail(
            "real Play did not publish the started bank-pick native run".into(),
            rig.started,
        ),
        Err(error) => guest.lock().fail(
            format!("real Play rejected the native bank-pick script: {error}"),
            rig.started,
        ),
    }
}

/// Once all ten native scripts run, admits the saturating holder preparations
/// and opens the start gate after the service confirms the saturation.
fn saturate_and_release(rig: &BurstRig, state: &mut BurstLoopState) {
    if state.saturation_holders.is_empty() {
        let bag = Arc::new(script::native::SettingsBag::new());
        for revision in 1..=BANK_PICK_BURST_HOLDERS as u64 {
            state.saturation_holders.push(
                rig.play
                    .script_prepare_config(rig.holder_card, revision, Arc::clone(&bag))
                    .expect("admit an actual native configuration preparation"),
            );
        }
    }
    if state
        .saturation_holders
        .iter()
        .all(|holder| holder.is_finished())
    {
        state.holder_capacity = rig.service.lock().capacity();
        assert_eq!(state.holder_capacity.jobs(), BANK_PICK_BURST_HOLDERS);
        assert_eq!(state.holder_capacity.handles(), 0);
        for holder in &state.saturation_holders {
            let identity = holder.identity();
            state.holder_receipts.push(serde_json::json!({
                "api": "Play::script_prepare_config",
                "card": rig.holder_card.0,
                "family": "ProfilePreparation",
                "job_id": identity.job().get(),
                "identity": format!("{identity:?}"),
                "terminal_published_unconsumed_before_queries": true,
            }));
        }
        rig.start_gate.store(true, Ordering::Release);
        state.gate_released = true;
    }
}

/// Observes the full window once the gate is open. Returns `true` when every
/// guest reached a terminal outcome and the service capacity drained to zero.
fn observe_full_window(
    rig: &BurstRig,
    state: &mut BurstLoopState,
    sample: &BankPickBurstServiceSample,
    snapshots: &GuestSnapshots,
) -> bool {
    observe_bank_pick_burst_full(
        &mut state.admission,
        sample,
        snapshots,
        &state.run_keys,
        rig.started,
    );
    if state.admission.full_witness.is_some() && !state.saturation_holders.is_empty() {
        for holder in state.saturation_holders.drain(..) {
            let _prepared = holder
                .join()
                .expect("consume the actual configuration preparation terminal")
                .expect("the native configuration preparation must succeed");
        }
        state.holders_released_at_ms = Some(rig.started.elapsed().as_millis());
    }
    let (final_capacity, final_worker_available, final_health) = {
        let service = service.lock();
        (
            service.capacity(),
            service.worker_available(),
            service.health().map(|condition| format!("{condition:?}")),
        )
    };
    let snapshots = bank_pick_burst_account_snapshots(&names, &guest_map);
    let account_runs = run_keys.clone();
    let admitted_accounts: HashSet<String> = admission
        .work_identities
        .iter()
        .filter_map(|identity| account_for_work_identity(*identity, &account_runs))
        .chain(
            snapshots
                .iter()
                .filter(|(_, guest)| guest.burst.query_completed_at_ms.is_some())
                .map(|(account, _)| account.clone()),
        )
        .collect();
    let released_at_ms = admission
        .first_release_after_full
        .as_ref()
        .and_then(|release| release.get("elapsed_ms"))
        .and_then(serde_json::Value::as_u64)
        .map(u128::from);
    let retried_accounts = admission.admitted_after_full.clone();
    let query_latencies: Vec<_> = snapshots
        .iter()
        .filter_map(|(_, guest)| {
            guest
                .burst
                .query_started_at_ms
                .zip(guest.burst.query_completed_at_ms)
                .map(|(query_start, query_end)| query_end.saturating_sub(query_start))
        })
        .collect();
    let guest_facts = GuestJsonFacts {
        interaction_account: &interaction_account,
        admitted_accounts: &admitted_accounts,
        full_witness: admission.full_witness.as_ref(),
        released_at_ms,
        retried_accounts: &retried_accounts,
    };
    let guest_evidence: Vec<_> = snapshots
        .iter()
        .map(|(account, guest)| bank_pick_burst_guest_json(account, guest, &guest_facts))
        .collect();
    let full_witness = admission.full_witness.as_ref().map(|witness| {
        serde_json::json!({
            "refusal": "Full",
            "refusal_observation":
                "two accepted Slot-scoped owner tickets plus the exact SubmissionRefusal::Full retained job at the same capacity publication",
            "completed_product_terminal_holders": holder_receipts.len(),
            "account": witness.account,
            "elapsed_ms": witness.elapsed_ms,
            "capacity_publication_sequence": witness.capacity_sequence,
            "capacity": {
                "jobs": witness.capacity.jobs(),
                "bytes": witness.capacity.bytes(),
                "handles": witness.capacity.handles(),
            },
            "accepted_accounts": witness.accepted_accounts,
            "accepted_identity_accounts": witness.accepted_identity_accounts,
            "pending_owner_accounts": witness.pending_accounts,
            "retained_input_revision": witness.retained_revision.get(),
            "retained_job_charge_bytes": witness.retained_charge.total_bytes(),
        })
}
