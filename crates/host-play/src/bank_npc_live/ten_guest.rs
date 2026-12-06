use super::super::run_with_template;
use super::burst_frame::bank_pick_burst_frame;
use super::burst_observe::{
    bank_pick_burst_account_snapshots, bank_pick_burst_guest_json, bank_pick_burst_percentile,
    observe_bank_pick_burst_full, sample_bank_pick_burst_owners, sample_bank_pick_burst_work,
    GuestJsonFacts,
};
use super::burst_script::{validate_bank_pick_burst_interaction, BankPickBurstScript};
use super::burst_types::{
    account_for_work_identity, BankPickBurstAdmission, BankPickBurstGuest, BankPickBurstPrep,
    BANK_PICK_BURST_BANK, BANK_PICK_BURST_FULL_JOBS, BANK_PICK_BURST_GUESTS,
    BANK_PICK_BURST_HOLDERS, BANK_PICK_BURST_ORIGIN, BANK_PICK_BURST_TIMEOUT,
};
use super::leg_types::{install_throwaway_home, live, post_relog_login};
use super::teller_live::live_teller_profile;
use super::teller_script::tile_tuple;
use super::teller_types::TellerOutcome;
use parking_lot::Mutex;
use script::work_admission::WorkService;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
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
    // Keep Sherlock as the full-build holder. Without JS, the real Gatherer
    // card's empty settings bag below supplies its compiled defaults.
    #[cfg(feature = "js")]
    script_js::install_cards()
        .expect("install canonical Sherlock card for native preparation burst");
    #[cfg(feature = "js")]
    let holder_card = script::CompiledId("Sherlock");
    #[cfg(not(feature = "js"))]
    let holder_card = script::CompiledId("Gatherer");
    let holder_card_name = holder_card.0;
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
    let home = install_throwaway_home();
    let (_profile, template, selected, facts) =
        live_teller_profile(&home.path).expect("load selected local 289 bank-pick facts");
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
    let names = super::super::mint_live_names(BANK_PICK_BURST_GUESTS);
    assert_eq!(names.len(), BANK_PICK_BURST_GUESTS);
    assert!(
        names.iter().all(|name| name.starts_with(&prefix)),
        "minted guest account names must use BOT_LIVE_NAME_PREFIX"
    );
    assert_eq!(
        names.iter().collect::<HashSet<_>>().len(),
        BANK_PICK_BURST_GUESTS,
        "ten fresh guest names must be unique"
    );
    let interaction_account = names[0].clone();
    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    let evidence_file = evidence_root.join(format!(
        "bank_pick_ten_guest_{}_utc-{epoch}Z.json",
        names[0]
    ));
    let service =
        WorkService::shared().expect("shared WorkAdmission must be available before the burst");
    {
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

    let started = Instant::now();
    let guest_map = Arc::new(Mutex::new(
        names
            .iter()
            .cloned()
            .map(|name| (name, Arc::new(Mutex::new(BankPickBurstGuest::new()))))
            .collect::<HashMap<_, _>>(),
    ));
    let start_gate = Arc::new(AtomicBool::new(false));
    let frame_guests = Arc::clone(&guest_map);
    let frame_started = started;
    let entries = super::super::mint_live_entries(&names);
    assert_eq!(
        entries.len(),
        BANK_PICK_BURST_GUESTS,
        "mint ten unique login entries for the ten fresh accounts"
    );
    let play = run_with_template(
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
        move |client, account, _| {
            bank_pick_burst_frame(client, account, &frame_guests, frame_started)
        },
    )
    .expect("start one real Play process with ten guest slots");
    assert_eq!(
        play.named_banks().banks(),
        facts.banks(),
        "Play and all native scripts must use the same selected bank roster"
    );

    let start = play.script_start_handle();
    let mut run_keys = Vec::<(api::selected::RunKey, String)>::with_capacity(names.len());
    let mut relog_posted = HashSet::<String>::new();
    let mut attempted_start = false;
    let mut gate_released = false;
    let mut admission = BankPickBurstAdmission::default();
    let mut saturation_holders = Vec::with_capacity(BANK_PICK_BURST_HOLDERS);
    let mut holder_receipts = Vec::with_capacity(BANK_PICK_BURST_HOLDERS);
    let mut holder_capacity = api::work::WorkCapacity::EMPTY;
    let mut holders_released_at_ms = None;
    let deadline = started + BANK_PICK_BURST_TIMEOUT;
    loop {
        let sample = sample_bank_pick_burst_work(&service, &mut admission, started, &run_keys);
        sample_bank_pick_burst_owners(
            &play,
            &mut admission,
            sample.capacity_sequence,
            started,
            &run_keys,
        );
        let snapshots = bank_pick_burst_account_snapshots(&names, &guest_map);
        for (account, guest) in &snapshots {
            if guest.phase == BankPickBurstPrep::WaitRelog && relog_posted.insert(account.clone()) {
                post_relog_login(&play, account);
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

        if attempted_start && !gate_released && run_keys.len() == BANK_PICK_BURST_GUESTS {
            if saturation_holders.is_empty() {
                let bag = Arc::new(script::native::SettingsBag::new());
                for revision in 1..=BANK_PICK_BURST_HOLDERS as u64 {
                    saturation_holders.push(
                        play.script_prepare_config(holder_card, revision, Arc::clone(&bag))
                            .expect("admit an actual native configuration preparation"),
                    );
                }
            }
            if saturation_holders.iter().all(|holder| holder.is_finished()) {
                holder_capacity = service.lock().capacity();
                assert_eq!(holder_capacity.jobs(), BANK_PICK_BURST_HOLDERS);
                assert_eq!(holder_capacity.handles(), 0);
                for holder in &saturation_holders {
                    let identity = holder.identity();
                    holder_receipts.push(serde_json::json!({
                        "api": "Play::script_prepare_config",
                        "card": holder_card_name,
                        "family": "ProfilePreparation",
                        "job_id": identity.job().get(),
                        "identity": format!("{identity:?}"),
                        "terminal_published_unconsumed_before_queries": true,
                    }));
                }
                start_gate.store(true, Ordering::Release);
                gate_released = true;
            }
        }

        let snapshots = bank_pick_burst_account_snapshots(&names, &guest_map);
        if gate_released {
            observe_bank_pick_burst_full(&mut admission, &sample, &snapshots, &run_keys, started);
            if admission.full_witness.is_some() && !saturation_holders.is_empty() {
                for holder in saturation_holders.drain(..) {
                    let _prepared = holder
                        .join()
                        .expect("consume the actual configuration preparation terminal")
                        .expect("the native configuration preparation must succeed");
                }
                holders_released_at_ms = Some(started.elapsed().as_millis());
            }
            let all_terminal = snapshots.len() == BANK_PICK_BURST_GUESTS
                && snapshots
                    .iter()
                    .all(|(_, guest)| guest.trace.outcome.is_some());
            let capacity = sample.capacity;
            let capacity_empty =
                capacity.jobs() == 0 && capacity.bytes() == 0 && capacity.handles() == 0;
            if all_terminal && capacity_empty {
                break;
            }
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(saturation_holders);

    if !gate_released {
        start_gate.store(true, Ordering::Release);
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
    });
    let retried_after_release = admission.full_witness.as_ref().is_some_and(|witness| {
        admission.first_release_after_full.is_some()
            && retried_accounts.contains(&witness.account)
            && snapshots.iter().any(|(account, guest)| {
                account == &witness.account
                    && guest.burst.query_completed_at_ms.is_some()
                    && guest.trace.selected_kind.as_deref() == Some("Reachable")
            })
    });
    let all_prepared = snapshots.len() == BANK_PICK_BURST_GUESTS
        && snapshots.iter().all(|(_, guest)| {
            guest.burst.initial_scene2_at_ms.is_some()
                && guest.burst.ready_scene2_at_ms.is_some()
                && guest.burst.ready_tile == Some(tile_tuple(BANK_PICK_BURST_ORIGIN))
                && guest.burst.ready_law_runes == Some(1)
        });
    let all_scripts_started = run_keys.len() == BANK_PICK_BURST_GUESTS;
    let all_selected = snapshots.len() == BANK_PICK_BURST_GUESTS
        && snapshots.iter().all(|(_, guest)| {
            guest.burst.query_started_at_ms.is_some()
                && guest.burst.query_submitted_at.is_some()
                && guest.burst.query_completed_at_ms.is_some()
                && guest.burst.query_from == Some(tile_tuple(BANK_PICK_BURST_ORIGIN))
                && guest.trace.selected_bank.as_deref() == Some(BANK_PICK_BURST_BANK)
                && guest.trace.selected_kind.as_deref() == Some("Reachable")
        });
    let interaction_guest = snapshots
        .iter()
        .find(|(account, _)| account == &interaction_account);
    let interaction_passed = interaction_guest.is_some_and(|(_, guest)| {
        validate_bank_pick_burst_interaction(&guest.trace, &guest.burst).is_ok()
    });
    let all_terminal = snapshots.len() == BANK_PICK_BURST_GUESTS
        && snapshots
            .iter()
            .all(|(_, guest)| matches!(guest.trace.outcome, Some(TellerOutcome::Passed)));
    let no_capacity_leaks = final_capacity == api::work::WorkCapacity::EMPTY;
    let final_service_healthy = final_worker_available && final_health.is_none();
    let reserve_evidence = admission.full_witness.as_ref().map(|witness| {
        serde_json::json!({
            "aggregate_reserved_bytes_for_two_actual_queries":
                witness.capacity.bytes().checked_sub(holder_capacity.bytes()),
            "per_query_reserved_bytes":
                witness.capacity.bytes().checked_sub(holder_capacity.bytes()).map(|bytes| bytes / 2),
            "total_declared_bytes_at_full": witness.capacity.bytes(),
            "full_sized_query_inputs_identical": witness.full_sized_query_inputs_identical,
            "actual_result_bytes": serde_json::Value::Null,
            "actual_result_bytes_unavailable_via": "public WorkAdmission and bank owner publications",
        })
    });
    let evidence = serde_json::json!({
        "scenario": "live_ten_guest_shared_bank_pick_full_retry_burst",
        "timestamp_unix_seconds": epoch,
        "engine": {
            "host": "127.0.0.1",
            "game_port": game_port,
            "http_port": http_port,
            "profile": "local-289",
        },
        "required_environment": {
            "LIVE": "1",
            "BOT_LIVE_NAME_PREFIX": prefix,
            "GATHERER_NAV_PACK": std::env::var("GATHERER_NAV_PACK").ok(),
            "GATHERER_ENGINE_DIR": std::env::var("GATHERER_ENGINE_DIR").ok(),
            "GATHERER_CATALOG_ROOT": std::env::var("GATHERER_CATALOG_ROOT").ok(),
            "GATHERER_GAME_PORT": game_port.to_string(),
            "GATHERER_HTTP_PORT": http_port.to_string(),
            "LIVE_EVIDENCE_DIR": evidence_root.display().to_string(),
        },
        "account_names": names,
        "common_readiness_gate_released": gate_released,
        "all_ten_ready_ingame_scene2_before_query": all_prepared,
        "all_ten_native_scripts_started": all_scripts_started,
        "workload": {
            "api": "production native script::bank::Select",
            "explicit_bank": BANK_PICK_BURST_BANK,
            "real_origin": tile_tuple(BANK_PICK_BURST_ORIGIN),
            "query_settle_budget": nav_planner::router::NODE_BUDGET,
            "result_policy": "all ten must return the selected bank with Reachable",
        },
        "selection_outcomes_observed": {
            "Reachable": snapshots.iter().filter(|(_, guest)| {
                guest.trace.selected_kind.as_deref() == Some("Reachable")
            }).count(),
            "AirFallback": snapshots.iter().filter(|(_, guest)| {
                guest.trace.selected_kind.as_deref() == Some("AirFallback")
            }).count(),
        },
        "admission": {
            "job_limit": BANK_PICK_BURST_FULL_JOBS,
            "real_product_terminal_holders": {
                "count": holder_receipts.len(),
                "started_after_all_ten_native_scripts": run_keys.len() == BANK_PICK_BURST_GUESTS,
                "jobs": holder_receipts,
                "capacity_before_queries": {
                    "jobs": holder_capacity.jobs(),
                    "bytes": holder_capacity.bytes(),
                    "handles": holder_capacity.handles(),
                },
                "released_after_full_at_ms": holders_released_at_ms,
                "successful_results_validated_on_release": holders_released_at_ms.is_some(),
            },
            "first_two_accepted": admission
                .full_witness
                .as_ref()
                .is_some_and(|witness| witness.accepted_accounts.len() == 2),
            "third_full_owner_witness": full_witness,
            "first_capacity_release_after_full": admission.first_release_after_full,
            "retry_after_capacity_publication": retried_after_release,
            "work_identity_events": admission.work_events,
            "capacity_snapshots": admission.capacity_snapshots,
            "reservations": reserve_evidence,
            "all_ten_selected": all_selected,
            "final_capacity": {
                "jobs": final_capacity.jobs(),
                "bytes": final_capacity.bytes(),
                "handles": final_capacity.handles(),
            },
            "final_service_healthy": final_service_healthy,
            "final_health": final_health,
            "no_leaked_charges_or_handles": no_capacity_leaks,
            "ticket_retirement": "all ten native Select owners settled; zero charged WorkCapacity",
        },
        "timing_ms": {
            "query_p50": bank_pick_burst_percentile(&query_latencies, 50),
            "query_p99": bank_pick_burst_percentile(&query_latencies, 99),
            "query_max": query_latencies.iter().copied().max(),
            "wall_time": started.elapsed().as_millis(),
        },
        "script_caused_game_behavior": {
            "account": interaction_account,
            "passed": interaction_passed,
            "initial_seed_is_not_success": true,
            "required_observations": [
                "native reachable selection",
                "real movement to the selected bank access tile",
                "loaded open bank session",
                "law rune inventory changed from 1 to 0 on deposit",
                "law rune inventory changed from 0 to 1 on withdrawal",
                "bank session closed",
            ],
        },
        "all_ten_terminal_outcomes_passed": all_terminal,
        "guests": guest_evidence,
        "limits": {
            "actual_route_result_bytes": "not exposed by existing public WorkAdmission or bank owner publications",
            "ticket_count": "not exposed; checked by all ten settled native Select owners and zero charged capacity",
        },
        "outcome": if all_prepared
            && all_scripts_started
            && admission.full_witness.is_some()
            && retried_after_release
            && all_selected
            && interaction_passed
            && all_terminal
            && final_service_healthy
        {
            "passed"
        } else {
            "failed"
        },
    });
    std::fs::write(
        &evidence_file,
        serde_json::to_vec_pretty(&evidence).expect("serialize ten-guest evidence JSON"),
    )
    .unwrap_or_else(|error| panic!("write {}: {error}", evidence_file.display()));
    println!(
        "ten-guest bank-pick evidence={} wall_ms={}",
        evidence_file.display(),
        started.elapsed().as_millis()
    );

    assert!(
        all_prepared,
        "not all ten guests reached scene-2 preparation: {evidence}"
    );
    assert!(
        all_scripts_started,
        "real Play did not start ten native script slots: {evidence}"
    );
    assert!(
        admission.full_witness.is_some(),
        "did not observe two accepted full-sized native bank-pick queries and the third Full refusal with its owner demand retained: {evidence}"
    );
    assert!(
        retried_after_release,
        "the retained third owner demand did not settle after a capacity publication: {evidence}"
    );
    assert!(
        all_selected,
        "not all ten real native Select demands returned the reachable Varrock West bank: {evidence}"
    );
    assert!(
        interaction_passed,
        "selected route did not cause the expected real movement and bank session/inventory changes: {evidence}"
    );
    assert!(
        all_terminal,
        "not all ten native scripts completed successfully: {evidence}"
    );
    assert!(
        no_capacity_leaks,
        "WorkAdmission capacity did not return to zero after all ten query terminals: {evidence}"
    );
    assert!(
        final_service_healthy,
        "shared WorkAdmission became unhealthy during the ten-guest burst: {evidence}"
    );
}
