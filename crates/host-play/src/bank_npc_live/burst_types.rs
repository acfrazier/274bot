use super::super::script_runtime::BankPickWorkObservation;
use super::teller_types::{TellerOutcome, TellerTrace};
use api::interact;
use api::snapshot::WorldTile;
use client::client::Client;
use std::collections::HashSet;
use std::time::{Duration, Instant};

pub(super) const BANK_PICK_BURST_GUESTS: usize = 10;

pub(super) const BANK_PICK_BURST_FULL_JOBS: usize = 64;

pub(super) const BANK_PICK_BURST_HOLDERS: usize = BANK_PICK_BURST_FULL_JOBS - 2;

pub(super) const BANK_PICK_BURST_BANK: &str = "Varrock West";

pub(super) const BANK_PICK_BURST_ORIGIN: WorldTile = WorldTile {
    x: 3105,
    z: 3250,
    level: 0,
};

pub(super) const BANK_PICK_BURST_TIMEOUT: Duration = Duration::from_secs(180);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BankPickBurstPrep {
    WaitLogin,
    SkipTutorial,
    Logout,
    WaitRelog,
    Teleport,
    WaitStreet,
    ClearInventory,
    WaitClear,
    SeedLawRune,
    WaitSeed,
    Ready,
    Failed,
}

#[derive(Debug, Clone, Default)]
pub(super) struct BankPickBurstTrace {
    pub(super) initial_scene2_at_ms: Option<u128>,
    pub(super) ready_scene2_at_ms: Option<u128>,
    pub(super) ready_tile: Option<[i32; 3]>,
    pub(super) ready_law_runes: Option<i32>,
    pub(super) query_started_at_ms: Option<u128>,
    pub(super) query_submitted_at_ms: Option<u128>,
    pub(super) query_submitted_at: Option<Instant>,
    pub(super) query_completed_at_ms: Option<u128>,
    pub(super) query_from: Option<[i32; 3]>,
    pub(super) selected_index: Option<u16>,
    pub(super) walk_started_at_ms: Option<u128>,
    pub(super) walk_completed_at_ms: Option<u128>,
    pub(super) walk_end: Option<String>,
    pub(super) terminal_at_ms: Option<u128>,
}

#[derive(Clone)]
pub(super) struct BankPickBurstGuest {
    pub(super) phase: BankPickBurstPrep,
    pub(super) last_action: Instant,
    pub(super) offline_seen: bool,
    pub(super) trace: TellerTrace,
    pub(super) burst: BankPickBurstTrace,
}

impl BankPickBurstGuest {
    pub(super) fn new() -> Self {
        Self {
            phase: BankPickBurstPrep::WaitLogin,
            last_action: Instant::now()
                .checked_sub(Duration::from_secs(1))
                .expect("instant arithmetic stays in the clock range"),
            offline_seen: false,
            trace: TellerTrace::default(),
            burst: BankPickBurstTrace::default(),
        }
    }

    pub(super) fn fail(&mut self, message: String, started: Instant) {
        if self.trace.outcome.is_none() {
            self.trace.failure = Some(message.clone());
            self.trace.outcome = Some(TellerOutcome::Failed(message));
            self.burst.terminal_at_ms = Some(started.elapsed().as_millis());
        }
        self.phase = BankPickBurstPrep::Failed;
    }

    pub(super) fn pass(&mut self, started: Instant) {
        self.trace.outcome = Some(TellerOutcome::Passed);
        self.burst.terminal_at_ms = Some(started.elapsed().as_millis());
    }
}

pub(super) fn send_bank_pick_burst_cheat(client: &mut Client, command: &str) -> Result<(), String> {
    if interact::cheat(client, command).is_sent() {
        Ok(())
    } else {
        Err(format!("fixture cheat was not sent: {command}"))
    }
}

#[derive(Default)]
pub(super) struct BankPickBurstAdmission {
    pub(super) capacity_snapshots: Vec<serde_json::Value>,
    pub(super) work_events: Vec<serde_json::Value>,
    pub(super) work_identities: HashSet<api::identity::WorkIdentity>,
    pub(super) last_capacity_sequence: Option<u64>,
    pub(super) last_progress_sequence: Option<u64>,
    pub(super) last_terminal_sequence: Option<u64>,
    pub(super) owner_observations: Vec<(String, BankPickWorkObservation)>,
    pub(super) full_sized_query_inputs_identical: bool,
    pub(super) full_witness: Option<BankPickBurstFullWitness>,
    pub(super) first_release_after_full: Option<serde_json::Value>,
    pub(super) admitted_after_full: HashSet<String>,
}

#[derive(Clone)]
pub(super) struct BankPickBurstFullWitness {
    pub(super) account: String,
    pub(super) elapsed_ms: u128,
    pub(super) capacity_sequence: u64,
    pub(super) capacity: api::work::WorkCapacity,
    pub(super) accepted_accounts: Vec<String>,
    pub(super) accepted_identity_accounts: Vec<String>,
    pub(super) pending_accounts: Vec<String>,
    pub(super) retained_revision: api::work::InputRevision,
    pub(super) retained_charge: api::work::WorkCharge,
    pub(super) full_sized_query_inputs_identical: bool,
}

pub(super) fn account_for_work_identity(
    identity: api::identity::WorkIdentity,
    runs: &[(api::selected::RunKey, String)],
) -> Option<String> {
    runs.iter()
        .find(|(candidate, _)| match identity.scope() {
            api::identity::Scope::Slot(slot) => candidate.slot_key() == Some(slot),
            api::identity::Scope::Run(run) => *candidate == run,
            api::identity::Scope::Execution(execution) => *candidate == execution.run(),
            api::identity::Scope::Process | api::identity::Scope::Session(_) => false,
        })
        .map(|(_, account)| account.clone())
}

pub(super) fn record_burst_work_identity(
    admission: &mut BankPickBurstAdmission,
    identity: api::identity::WorkIdentity,
    kind: &str,
    publication_sequence: u64,
    elapsed_ms: u128,
    runs: &[(api::selected::RunKey, String)],
) {
    if !admission.work_identities.insert(identity) {
        return;
    }
    let account = account_for_work_identity(identity, runs);
    if let (Some(witness), Some(account)) = (admission.full_witness.as_ref(), account.as_ref()) {
        if account == &witness.account && publication_sequence > witness.capacity_sequence {
            admission.admitted_after_full.insert(account.clone());
        }
    }
    admission.work_events.push(serde_json::json!({
        "kind": kind,
        "elapsed_ms": elapsed_ms,
        "capacity_publication_sequence": publication_sequence,
        "account": account,
        "job_id": identity.job().get(),
        "scope": format!("{:?}", identity.scope()),
        "identity": format!("{identity:?}"),
    }));
}

/// One reading of the shared work service, taken under one lock.
pub(super) struct BankPickBurstServiceSample {
    pub(super) capacity_sequence: u64,
    pub(super) capacity: api::work::WorkCapacity,
    pub(super) worker_available: bool,
    pub(super) health: Option<String>,
}
