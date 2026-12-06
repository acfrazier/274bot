//! Host-fed script lifecycle, receipt, and table-execution state for one
//! run, plus the pass-gate and shot-sink contracts the drivers install.

use std::sync::atomic::{AtomicU64, Ordering};

use api::snapshot::GameSnapshot;

use crate::evidence::{TableExecutionTrace, TableProofWitness};

/// A driver's last look before the runner publishes a PASS. It names a script
/// that the run started and that ended Failed, as `(slot, reason)`. The live
/// pump installs one that reads the lifecycle receipts of the started slots.
pub type PassGate = Box<dyn Fn() -> Option<(String, String)> + Send>;

#[derive(Debug, Clone)]
pub(super) struct TableExecutionLineage {
    pub(super) trace: TableExecutionTrace,
    pub(super) natural_end: Option<script::ScriptLifecycleReceipt>,
}
/// Host-fed script lifecycle, receipt, and table execution state for one run.
pub(super) struct HostScriptState {
    pub(super) script_started: bool,
    pub(super) script_idle: bool,
    pub(super) receipt_prefixes: Vec<&'static str>,
    pub(super) script_receipts: Vec<String>,
    pub(super) script_running: bool,
    /// The driver's last look before a PASS is published.
    pub(super) pass_gate: Option<PassGate>,
    pub(super) table_plan_id: u64,
    pub(super) table_executions: Vec<TableExecutionLineage>,
    pub(super) table_proof_witness: Option<TableProofWitness>,
    pub(super) pass_authorized: bool,
}

pub(super) fn next_table_plan_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed).max(1)
}

/// Receives each captured shot's name and the snapshot it was taken from.
pub type ShotSink = dyn FnMut(&str, &GameSnapshot) + Send;
