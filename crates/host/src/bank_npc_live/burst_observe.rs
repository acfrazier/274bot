use super::super::script_runtime::BankPickWorkObservation;
use super::burst_types::{
    account_for_work_identity, record_burst_work_identity, BankPickBurstAdmission,
    BankPickBurstFullWitness, BankPickBurstGuest, BankPickBurstServiceSample, BANK_PICK_BURST_BANK,
    BANK_PICK_BURST_FULL_JOBS, BANK_PICK_BURST_GUESTS,
};
use super::teller_types::TellerOutcome;
use parking_lot::Mutex;
use script::work_admission::WorkService;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

pub(super) fn sample_bank_pick_burst_owners(
    play: &super::super::Play,
    admission: &mut BankPickBurstAdmission,
    capacity_sequence: u64,
    started: Instant,
    runs: &[(api::selected::RunKey, String)],
) {
    let observations: Vec<_> = {
        let cells: Vec<_> = runs
            .iter()
            .filter_map(|(_, account)| {
                Some((
                    account.clone(),
                    super::super::script_runtime::nav_cell(&play.nav.navs, account)?,
                ))
            })
            .collect();
        let navs: HashMap<_, _> = cells
            .iter()
            .map(|(account, cell)| (account.clone(), cell.lock().expect("navs mutex poisoned")))
            .collect();
        let observations: Vec<_> = runs
            .iter()
            .filter_map(|(_, account)| {
                let owner = navs
                    .get(account)?
                    .aux
                    .bank_pick
                    .work_observation_for_test()?;
                Some((account.clone(), owner))
            })
            .collect();
        admission.full_sized_query_inputs_identical = runs.len() == BANK_PICK_BURST_GUESTS
            && observations.len() == BANK_PICK_BURST_GUESTS
            && match observations.first() {
                Some((account, _)) => {
                    let first = &navs[account].aux.bank_pick;
                    observations.iter().all(|(account, _)| {
                        first.query_inputs_match_for_test(&navs[account].aux.bank_pick)
                    })
                }
                None => false,
            };
        observations
    };
    for (_, owner) in &observations {
        if let BankPickWorkObservation::Accepted { identity, .. } = owner {
            record_burst_work_identity(
                admission,
                *identity,
                "accepted_owner",
                capacity_sequence,
                started.elapsed().as_millis(),
                runs,
            );
        }
    }
    admission.owner_observations = observations;
}

pub(super) fn sample_bank_pick_burst_work(
    shared: &Arc<parking_lot::Mutex<WorkService>>,
    admission: &mut BankPickBurstAdmission,
    started: Instant,
    runs: &[(api::selected::RunKey, String)],
) -> BankPickBurstServiceSample {
    let service = shared.lock();
    let (capacity_sequence, published_capacity) = service
        .publications()
        .capacity()
        .read(|sequence, capacity| (sequence.get(), *capacity));
    let service_capacity = service.capacity();
    let worker_available = service.worker_available();
    let health = service.health().map(|condition| format!("{condition:?}"));
    let elapsed_ms = started.elapsed().as_millis();
    if admission.last_capacity_sequence != Some(capacity_sequence)
        || admission.capacity_snapshots.is_empty()
    {
        push_capacity_snapshot(
            admission,
            elapsed_ms,
            capacity_sequence,
            &published_capacity,
            &service_capacity,
            &health,
        );
    }

    sample_progress_publication(admission, &service, capacity_sequence, elapsed_ms, runs);
    sample_terminal_publication(admission, &service, capacity_sequence, elapsed_ms, runs);
    if admission.first_release_after_full.is_none() {
        note_first_release(
            admission,
            capacity_sequence,
            &published_capacity,
            elapsed_ms,
        );
    }
    BankPickBurstServiceSample {
        capacity_sequence,
        capacity: published_capacity,
        worker_available,
        health,
    }
}

/// Samples the progress publication and records its identity once per sequence.
fn sample_progress_publication(
    admission: &mut BankPickBurstAdmission,
    service: &WorkService,
    capacity_sequence: u64,
    elapsed_ms: u128,
    runs: &[(api::selected::RunKey, String)],
) {
    let (progress_sequence, progress) = service
        .publications()
        .progress()
        .read(|sequence, progress| (sequence.get(), progress.clone()));
    if admission.last_progress_sequence != Some(progress_sequence) {
        admission.last_progress_sequence = Some(progress_sequence);
        if let Some(progress) = progress {
            record_burst_work_identity(
                admission,
                progress.identity(),
                "progress",
                capacity_sequence,
                elapsed_ms,
                runs,
            );
            admission.work_events.push(serde_json::json!({
                "kind": "progress_snapshot",
                "elapsed_ms": elapsed_ms,
                "publication_sequence": progress_sequence,
                "phase": progress.phase(),
                "completed": progress.completed(),
                "total": progress.total(),
                "identity": format!("{:?}", progress.identity()),
                "account": account_for_work_identity(progress.identity(), runs),
            }));
        }
    }
}

/// Samples the terminal publication and records its identity once per sequence.
fn sample_terminal_publication(
    admission: &mut BankPickBurstAdmission,
    service: &WorkService,
    capacity_sequence: u64,
    elapsed_ms: u128,
    runs: &[(api::selected::RunKey, String)],
) {
    let (terminal_sequence, terminal) = service
        .publications()
        .terminal()
        .read(|sequence, terminal| (sequence.get(), *terminal));
    if admission.last_terminal_sequence != Some(terminal_sequence) {
        admission.last_terminal_sequence = Some(terminal_sequence);
        if let Some(identity) = terminal {
            record_burst_work_identity(
                admission,
                identity,
                "terminal",
                capacity_sequence,
                elapsed_ms,
                runs,
            );
        }
    }
}

/// Record one capacity snapshot when the published capacity sequence moves, or
/// the first one.
fn push_capacity_snapshot(
    admission: &mut BankPickBurstAdmission,
    elapsed_ms: u128,
    capacity_sequence: u64,
    published: &api::work::WorkCapacity,
    service: &api::work::WorkCapacity,
    health: &Option<String>,
) {
    admission.last_capacity_sequence = Some(capacity_sequence);
    admission.capacity_snapshots.push(serde_json::json!({
        "elapsed_ms": elapsed_ms,
        "publication_sequence": capacity_sequence,
        "published": {
            "jobs": published.jobs(),
            "bytes": published.bytes(),
            "handles": published.handles(),
        },
        "service": {
            "jobs": service.jobs(),
            "bytes": service.bytes(),
            "handles": service.handles(),
        },
        "health": health,
    }));
}

/// Note the first release of the full capacity, once the witness shows the
/// capacity advanced past it and its owners retried.
fn note_first_release(
    admission: &mut BankPickBurstAdmission,
    capacity_sequence: u64,
    published: &api::work::WorkCapacity,
    elapsed_ms: u128,
) {
    if let Some(witness) = admission.full_witness.as_ref() {
        let capacity_advanced = capacity_sequence > witness.capacity_sequence;
        let release_visible = published.jobs() < witness.capacity.jobs();
        let retry_observed = admission.admitted_after_full.contains(&witness.account);
        if capacity_advanced && (release_visible || retry_observed) {
            admission.first_release_after_full = Some(serde_json::json!({
                "elapsed_ms": elapsed_ms,
                "publication_sequence": capacity_sequence,
                "jobs_at_observation": published.jobs(),
                "bytes_at_observation": published.bytes(),
                "handles_at_observation": published.handles(),
                "release_publication_observed_directly": release_visible,
                "release_then_reaccept_inferred_from_capacity_sequence_and_new_work_identity":
                    retry_observed && !release_visible,
            }));
        }
    }
}

pub(super) fn bank_pick_burst_account_snapshots(
    names: &[String],
    guests: &Mutex<HashMap<String, Arc<Mutex<BankPickBurstGuest>>>>,
) -> Vec<(String, BankPickBurstGuest)> {
    let map = guests.lock();
    let mut snapshots = Vec::new();
    for name in names {
        if let Some(guest) = map.get(name) {
            snapshots.push((name.clone(), guest.lock().clone()));
        }
    }
    snapshots
}

pub(super) fn observe_bank_pick_burst_full(
    admission: &mut BankPickBurstAdmission,
    sample: &BankPickBurstServiceSample,
    snapshots: &[(String, BankPickBurstGuest)],
    runs: &[(api::selected::RunKey, String)],
    started: Instant,
) {
    if admission.full_witness.is_some() {
        return;
    }
    if let Some(witness) = full_burst_witness(admission, sample, snapshots, runs, started) {
        admission.full_witness = Some(witness);
    }
}

/// Whether an account's burst query is submitted, not yet completed, and has no
/// outcome yet.
fn account_has_pending_query(snapshots: &[(String, BankPickBurstGuest)], account: &str) -> bool {
    snapshots.iter().any(|(name, guest)| {
        name == account
            && guest.burst.query_submitted_at.is_some()
            && guest.burst.query_completed_at_ms.is_none()
            && guest.trace.outcome.is_none()
    })
}

/// The full-capacity witness: both accepted owners hold work while a pending
/// account's query is refused at this capacity. `None` until the frame shows it.
fn full_burst_witness(
    admission: &BankPickBurstAdmission,
    sample: &BankPickBurstServiceSample,
    snapshots: &[(String, BankPickBurstGuest)],
    runs: &[(api::selected::RunKey, String)],
    started: Instant,
) -> Option<BankPickBurstFullWitness> {
    let capacity_sequence = sample.capacity_sequence;
    let capacity = sample.capacity;
    if !sample.worker_available
        || sample.health.is_some()
        || capacity.jobs() != BANK_PICK_BURST_FULL_JOBS
        || capacity.bytes() == 0
    {
        return None;
    }
    let mut accepted_accounts = Vec::new();
    for (account, owner) in &admission.owner_observations {
        if let BankPickWorkObservation::Accepted { identity, .. } = owner {
            if !account_has_pending_query(snapshots, account)
                || account_for_work_identity(*identity, runs).as_ref() != Some(account)
            {
                return None;
            }
            accepted_accounts.push(account.clone());
        }
    }
    accepted_accounts.sort();
    accepted_accounts.dedup();
    if accepted_accounts.len() != 2 {
        return None;
    }
    let mut refused = admission
        .owner_observations
        .iter()
        .filter_map(|(account, owner)| {
            let BankPickWorkObservation::Full {
                revision,
                capacity_sequence: refused_at,
                charge,
            } = owner
            else {
                return None;
            };
            (refused_at.get() == capacity_sequence && account_has_pending_query(snapshots, account))
                .then_some((account, *revision, *charge))
        })
        .collect::<Vec<_>>();
    refused.sort_by_key(|(account, _, _)| *account);
    let (account, retained_revision, retained_charge) = refused.first()?;
    Some(BankPickBurstFullWitness {
        account: (*account).clone(),
        elapsed_ms: started.elapsed().as_millis(),
        capacity_sequence,
        capacity,
        accepted_identity_accounts: accepted_accounts.clone(),
        accepted_accounts,
        pending_accounts: refused
            .iter()
            .map(|(account, _, _)| (*account).clone())
            .collect(),
        retained_revision: *retained_revision,
        retained_charge: *retained_charge,
        full_sized_query_inputs_identical: admission.full_sized_query_inputs_identical,
    })
}

/// The run-wide facts every guest row's burst JSON reads.
pub(super) struct GuestJsonFacts<'a> {
    pub(super) interaction_account: &'a str,
    pub(super) admitted_accounts: &'a HashSet<String>,
    pub(super) full_witness: Option<&'a BankPickBurstFullWitness>,
    pub(super) released_at_ms: Option<u128>,
    pub(super) retried_accounts: &'a HashSet<String>,
}

/// Whether an account is among the pending accounts the full witness recorded.
fn pending_at_full(full_witness: Option<&BankPickBurstFullWitness>, account: &str) -> bool {
    match full_witness {
        Some(witness) => witness.pending_accounts.iter().any(|row| row == account),
        None => false,
    }
}

pub(super) fn bank_pick_burst_guest_json(
    account: &str,
    guest: &BankPickBurstGuest,
    facts: &GuestJsonFacts<'_>,
) -> serde_json::Value {
    let &GuestJsonFacts {
        interaction_account,
        admitted_accounts,
        full_witness,
        released_at_ms,
        retried_accounts,
    } = facts;
    let query_latency_ms = guest
        .burst
        .query_started_at_ms
        .zip(guest.burst.query_completed_at_ms)
        .map(|(start, end)| end.saturating_sub(start));
    let admission = if full_witness.is_some_and(|witness| witness.account == account) {
        "Full, retained owner demand, retried after publication"
    } else if pending_at_full(full_witness, account) {
        "Full while capacity remained occupied, then settled"
    } else if admitted_accounts.contains(account) {
        "accepted and settled"
    } else {
        "no WorkAdmission identity observed"
    };
    serde_json::json!({
        "account": account,
        "preparation": {
            "final_phase": format!("{:?}", guest.phase),
            "initial_ingame_scene2_at_ms": guest.burst.initial_scene2_at_ms,
            "ready_ingame_scene2_at_ms": guest.burst.ready_scene2_at_ms,
            "ready_tile": guest.burst.ready_tile,
            "seeded_law_runes": guest.burst.ready_law_runes,
        },
        "query_input": {
            "api": "production native script::bank::Select",
            "from": guest.burst.query_from,
            "explicit_bank": BANK_PICK_BURST_BANK,
            "preferences": "default",
            "walk_options": "default",
            "production_search_settle_budget": nav_planner::router::NODE_BUDGET,
        },
        "query": {
            "started_at_ms": guest.burst.query_started_at_ms,
            "owner_demand_submitted_at_ms": guest.burst.query_submitted_at_ms,
            "selected_at_ms": guest.burst.query_completed_at_ms,
            "end_to_end_latency_ms": query_latency_ms,
        },
        "admission": {
            "observation": admission,
            "accepted_identity_observed": admitted_accounts.contains(account),
            "retry_identity_observed_after_full": retried_accounts.contains(account),
            "capacity_release_elapsed_ms": released_at_ms,
        },
        "selection": {
            "bank_index": guest.burst.selected_index,
            "bank": guest.trace.selected_bank,
            "kind": guest.trace.selected_kind,
            "access_kind": guest.trace.access_kind,
            "access_name": guest.trace.access_npc,
            "access_choice": guest.trace.access_choice,
            "access_tile": guest.trace.access_tile,
        },
        "interaction": {
            "script_caused": account == interaction_account,
            "walk_started_at_ms": guest.burst.walk_started_at_ms,
            "walk_completed_at_ms": guest.burst.walk_completed_at_ms,
            "walk_end": guest.burst.walk_end,
            "start_tile": guest.trace.started_at,
            "final_tile": guest.trace.final_tile,
            "bank_open_loaded": guest.trace.open_loaded,
            "inventory_law_runes_before": guest.trace.inventory_law_before,
            "bank_law_runes_before": guest.trace.bank_law_before,
            "deposit": {
                "complete": guest.trace.deposited,
                "inventory_after": guest.trace.inventory_law_after_deposit,
                "bank_after": guest.trace.bank_law_after_deposit,
            },
            "withdraw": {
                "complete": guest.trace.withdrew_complete,
                "inventory_after": guest.trace.inventory_law_after_withdraw,
                "bank_after": guest.trace.bank_law_after_withdraw,
            },
            "bank_closed": guest.trace.closed_observed,
            "final_bank_open": guest.trace.final_bank_open,
            "final_inventory_law_runes": guest.trace.final_inventory_law,
        },
        "terminal": {
            "outcome": match guest.trace.outcome {
                Some(TellerOutcome::Passed) => "passed",
                Some(TellerOutcome::Failed(_)) => "failed",
                None => "pending",
            },
            "at_ms": guest.burst.terminal_at_ms,
            "failure": guest.trace.failure,
        },
    })
}

pub(super) fn bank_pick_burst_percentile(values: &[u128], percentile: usize) -> Option<u128> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let rank = (sorted.len() * percentile).div_ceil(100).max(1);
    sorted.get(rank - 1).copied()
}
