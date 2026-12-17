use super::super::burst_observe::{
    bank_pick_burst_guest_json, bank_pick_burst_percentile, GuestJsonFacts,
};
use super::super::burst_types::{
    account_for_work_identity, BankPickBurstTrace, BANK_PICK_BURST_BANK, BANK_PICK_BURST_FULL_JOBS,
    BANK_PICK_BURST_ORIGIN,
};
use super::super::teller_script::tile_tuple;
use super::{BurstLoopState, BurstRig, LiveEnvironment, Settled, Verdicts};
use api::host_log;
use api::hostlog::{Category, Level};
use std::collections::HashSet;
use std::path::Path;
use std::time::Instant;

fn admitted_accounts(state: &BurstLoopState, settled: &Settled) -> HashSet<String> {
    state
        .admission
        .work_identities
        .iter()
        .filter_map(|identity| account_for_work_identity(*identity, &state.run_keys))
        .chain(
            settled
                .snapshots
                .iter()
                .filter(|(_, guest)| guest.burst.query_completed_at_ms.is_some())
                .map(|(account, _)| account.clone()),
        )
        .collect()
}

fn released_at_ms(state: &BurstLoopState) -> Option<u128> {
    state
        .admission
        .first_release_after_full
        .as_ref()
        .and_then(|release| release.get("elapsed_ms"))
        .and_then(serde_json::Value::as_u64)
        .map(u128::from)
}

fn burst_latency_ms(burst: &BankPickBurstTrace) -> Option<u128> {
    burst
        .query_started_at_ms
        .zip(burst.query_completed_at_ms)
        .map(|(query_start, query_end)| query_end.saturating_sub(query_start))
}

fn query_latencies(settled: &Settled) -> Vec<u128> {
    settled
        .snapshots
        .iter()
        .filter_map(|(_, guest)| burst_latency_ms(&guest.burst))
        .collect()
}

fn guest_evidence(
    rig: &BurstRig,
    state: &BurstLoopState,
    settled: &Settled,
) -> Vec<serde_json::Value> {
    let admitted_accounts = admitted_accounts(state, settled);
    let guest_facts = GuestJsonFacts {
        interaction_account: &rig.interaction_account,
        admitted_accounts: &admitted_accounts,
        full_witness: state.admission.full_witness.as_ref(),
        released_at_ms: released_at_ms(state),
        retried_accounts: &state.admission.admitted_after_full,
    };
    settled
        .snapshots
        .iter()
        .map(|(account, guest)| bank_pick_burst_guest_json(account, guest, &guest_facts))
        .collect()
}

fn full_witness_json(state: &BurstLoopState) -> Option<serde_json::Value> {
    state.admission.full_witness.as_ref().map(|witness| {
        serde_json::json!({
            "refusal": "Full",
            "refusal_observation":
                "two accepted Slot-scoped owner tickets plus the exact SubmissionRefusal::Full retained job at the same capacity publication",
            "completed_product_terminal_holders": state.holder_receipts.len(),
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
    })
}

fn reserve_evidence_json(state: &BurstLoopState) -> Option<serde_json::Value> {
    state.admission.full_witness.as_ref().map(|witness| {
        serde_json::json!({
            "aggregate_reserved_bytes_for_two_actual_queries":
                witness.capacity.bytes().checked_sub(state.holder_capacity.bytes()),
            "per_query_reserved_bytes":
                witness.capacity.bytes().checked_sub(state.holder_capacity.bytes()).map(|bytes| bytes / 2),
            "total_declared_bytes_at_full": witness.capacity.bytes(),
            "full_sized_query_inputs_identical": witness.full_sized_query_inputs_identical,
            "actual_result_bytes": serde_json::Value::Null,
            "actual_result_bytes_unavailable_via": "public WorkAdmission and bank owner publications",
        })
    })
}

fn admission_json(
    state: &BurstLoopState,
    settled: &Settled,
    verdicts: &Verdicts,
) -> serde_json::Value {
    serde_json::json!({
        "job_limit": BANK_PICK_BURST_FULL_JOBS,
        "real_product_terminal_holders": {
            "count": state.holder_receipts.len(),
            "started_after_all_ten_native_scripts": verdicts.all_scripts_started,
            "jobs": state.holder_receipts,
            "capacity_before_queries": {
                "jobs": state.holder_capacity.jobs(),
                "bytes": state.holder_capacity.bytes(),
                "handles": state.holder_capacity.handles(),
            },
            "released_after_full_at_ms": state.holders_released_at_ms,
            "successful_results_validated_on_release": state.holders_released_at_ms.is_some(),
        },
        "first_two_accepted": state
            .admission
            .full_witness
            .as_ref()
            .is_some_and(|witness| witness.accepted_accounts.len() == 2),
        "third_full_owner_witness": full_witness_json(state),
        "first_capacity_release_after_full": state.admission.first_release_after_full,
        "retry_after_capacity_publication": verdicts.retried_after_release,
        "work_identity_events": state.admission.work_events,
        "capacity_snapshots": state.admission.capacity_snapshots,
        "reservations": reserve_evidence_json(state),
        "all_ten_selected": verdicts.all_selected,
        "final_capacity": {
            "jobs": settled.capacity.jobs(),
            "bytes": settled.capacity.bytes(),
            "handles": settled.capacity.handles(),
        },
        "final_service_healthy": verdicts.final_service_healthy,
        "final_health": settled.health,
        "no_leaked_charges_or_handles": verdicts.no_capacity_leaks,
        "ticket_retirement": "all ten native Select owners settled; zero charged WorkCapacity",
    })
}

fn timing_json(rig: &BurstRig, settled: &Settled) -> serde_json::Value {
    let query_latencies = query_latencies(settled);
    serde_json::json!({
        "query_p50": bank_pick_burst_percentile(&query_latencies, 50),
        "query_p99": bank_pick_burst_percentile(&query_latencies, 99),
        "query_max": query_latencies.iter().copied().max(),
        "wall_time": rig.started.elapsed().as_millis(),
    })
}

fn selection_outcomes_json(settled: &Settled) -> serde_json::Value {
    serde_json::json!({
        "Reachable": settled.snapshots.iter().filter(|(_, guest)| {
            guest.trace.selected_kind.as_deref() == Some("Reachable")
        }).count(),
        "AirFallback": settled.snapshots.iter().filter(|(_, guest)| {
            guest.trace.selected_kind.as_deref() == Some("AirFallback")
        }).count(),
    })
}

pub(super) fn burst_evidence(
    rig: &BurstRig,
    env: &LiveEnvironment,
    state: &BurstLoopState,
    settled: &Settled,
    verdicts: &Verdicts,
    epoch: u64,
) -> serde_json::Value {
    serde_json::json!({
        "scenario": "live_ten_guest_shared_bank_pick_full_retry_burst",
        "timestamp_unix_seconds": epoch,
        "engine": {
            "host": "127.0.0.1",
            "game_port": env.game_port,
            "http_port": env.http_port,
            "profile": "local-289",
        },
        "required_environment": {
            "LIVE": "1",
            "BOT_LIVE_NAME_PREFIX": env.prefix,
            "GATHERER_NAV_PACK": std::env::var("GATHERER_NAV_PACK").ok(),
            "GATHERER_ENGINE_DIR": std::env::var("GATHERER_ENGINE_DIR").ok(),
            "GATHERER_CATALOG_ROOT": std::env::var("GATHERER_CATALOG_ROOT").ok(),
            "GATHERER_GAME_PORT": env.game_port.to_string(),
            "GATHERER_HTTP_PORT": env.http_port.to_string(),
            "LIVE_EVIDENCE_DIR": env.evidence_root.display().to_string(),
        },
        "account_names": rig.names,
        "common_readiness_gate_released": state.gate_released,
        "all_ten_ready_ingame_scene2_before_query": verdicts.all_prepared,
        "all_ten_native_scripts_started": verdicts.all_scripts_started,
        "workload": {
            "api": "production native script::bank::Select",
            "explicit_bank": BANK_PICK_BURST_BANK,
            "real_origin": tile_tuple(BANK_PICK_BURST_ORIGIN),
            "query_settle_budget": nav_planner::router::NODE_BUDGET,
            "result_policy": "all ten must return the selected bank with Reachable",
        },
        "selection_outcomes_observed": selection_outcomes_json(settled),
        "admission": admission_json(state, settled, verdicts),
        "timing_ms": timing_json(rig, settled),
        "script_caused_game_behavior": {
            "account": rig.interaction_account,
            "passed": verdicts.interaction_passed,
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
        "all_ten_terminal_outcomes_passed": verdicts.all_terminal,
        "guests": guest_evidence(rig, state, settled),
        "limits": {
            "actual_route_result_bytes": "not exposed by existing public WorkAdmission or bank owner publications",
            "ticket_count": "not exposed; checked by all ten settled native Select owners and zero charged capacity",
        },
        "outcome": if verdicts.passed() { "passed" } else { "failed" },
    })
}

/// Writes the evidence JSON, then prints where it landed and the wall time.
pub(super) fn write_evidence(path: &Path, evidence: &serde_json::Value, started: Instant) {
    std::fs::write(
        path,
        serde_json::to_vec_pretty(evidence).expect("serialize ten-guest evidence JSON"),
    )
    .unwrap_or_else(|error| panic!("write {}: {error}", path.display()));
    host_log!(
        stderr;
        Category::BankOp,
        Level::Info,
        "ten-guest bank-pick evidence={} wall_ms={}",
        path.display(),
        started.elapsed().as_millis()
    );
}

pub(super) fn assert_verdicts(verdicts: &Verdicts, evidence: &serde_json::Value) {
    assert!(
        verdicts.all_prepared,
        "not all ten guests reached scene-2 preparation: {evidence}"
    );
    assert!(
        verdicts.all_scripts_started,
        "real Play did not start ten native script slots: {evidence}"
    );
    assert!(
        verdicts.full_witness_observed,
        "did not observe two accepted full-sized native bank-pick queries and the third Full refusal with its owner demand retained: {evidence}"
    );
    assert!(
        verdicts.retried_after_release,
        "the retained third owner demand did not settle after a capacity publication: {evidence}"
    );
    assert!(
        verdicts.all_selected,
        "not all ten real native Select demands returned the reachable Varrock West bank: {evidence}"
    );
    assert!(
        verdicts.interaction_passed,
        "selected route did not cause the expected real movement and bank session/inventory changes: {evidence}"
    );
    assert!(
        verdicts.all_terminal,
        "not all ten native scripts completed successfully: {evidence}"
    );
    assert!(
        verdicts.no_capacity_leaks,
        "WorkAdmission capacity did not return to zero after all ten query terminals: {evidence}"
    );
    assert!(
        verdicts.final_service_healthy,
        "shared WorkAdmission became unhealthy during the ten-guest burst: {evidence}"
    );
}
