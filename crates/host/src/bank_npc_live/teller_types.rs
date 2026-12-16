use super::super::evidence_writer::{EvidenceJob, EvidenceWriter};
use api::snapshot::WorldTile;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(super) const LAW_RUNE_ID: i32 = 563;

pub(super) const MAGE_CELLAR: WorldTile = WorldTile {
    x: 2535,
    z: 4713,
    level: 0,
};

pub(super) const MAGE_BANK_NAME: &str = "Mage Arena";

pub(super) const MAGE_NPC_NAME: &str = "Gundai";

// Source: content/scripts/areas/area_mage_arena/scripts/gundai.rs2:5.
pub(super) const MAGE_BANK_CHOICE: &str = "Cool, I'd like to access my bank account please.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TellerOutcome {
    Passed,
    Failed(String),
}

#[derive(Debug, Clone, Default)]
pub(super) struct TellerTrace {
    pub(super) started_at: Option<[i32; 3]>,
    pub(super) selected_bank: Option<String>,
    pub(super) selected_kind: Option<String>,
    pub(super) access_kind: Option<String>,
    pub(super) access_npc: Option<String>,
    pub(super) access_choice: Option<String>,
    pub(super) access_operation: Option<String>,
    pub(super) access_op_code: Option<i32>,
    pub(super) access_tile: Option<[i32; 3]>,
    pub(super) open_loaded: bool,
    pub(super) inventory_law_before: Option<i32>,
    pub(super) bank_law_before: Option<i32>,
    pub(super) deposited: Option<u32>,
    pub(super) inventory_law_after_deposit: Option<i32>,
    pub(super) bank_law_after_deposit: Option<i32>,
    pub(super) withdrew_complete: Option<bool>,
    pub(super) inventory_law_after_withdraw: Option<i32>,
    pub(super) bank_law_after_withdraw: Option<i32>,
    pub(super) closed_observed: bool,
    pub(super) final_tile: Option<[i32; 3]>,
    pub(super) final_bank_open: Option<bool>,
    pub(super) final_inventory_law: Option<i32>,
    pub(super) live_tile: Option<[i32; 3]>,
    pub(super) live_bank_open: Option<bool>,
    pub(super) live_inventory_law: Option<i32>,
    pub(super) failure: Option<String>,
    pub(super) outcome: Option<TellerOutcome>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TellerPrep {
    WaitLogin,
    SkipTutorial,
    Logout,
    WaitRelog,
    Teleport,
    WaitCellar,
    ClearInventory,
    WaitClear,
    SeedLawRune,
    WaitSeed,
    Ready,
    Failed,
}

pub(super) struct TellerLive {
    pub(super) phase: TellerPrep,
    pub(super) last_action: Instant,
    pub(super) started: Instant,
    pub(super) offline_seen: bool,
    pub(super) trace: TellerTrace,
    pub(super) evidence_dir: PathBuf,
    pub(super) terminal_at: Option<Instant>,
    pub(super) capture_started: bool,
    pub(super) capture_written: bool,
    pub(super) capture_error: Option<String>,
    /// Shared background evidence writer; the hook submits the rendered
    /// frame and marks the capture written only once the files are durable.
    pub(super) writer: Arc<EvidenceWriter>,
    pub(super) capture_job: Option<EvidenceJob>,
}

impl TellerLive {
    pub(super) fn new(evidence_dir: PathBuf, writer: Arc<EvidenceWriter>) -> Self {
        Self {
            phase: TellerPrep::WaitLogin,
            last_action: Instant::now()
                .checked_sub(Duration::from_secs(1))
                .expect("instant arithmetic stays in the clock range"),
            started: Instant::now(),
            offline_seen: false,
            trace: TellerTrace::default(),
            evidence_dir,
            terminal_at: None,
            capture_started: false,
            capture_written: false,
            capture_error: None,
            writer,
            capture_job: None,
        }
    }

    pub(super) fn fail(&mut self, message: String) {
        if !self.capture_started {
            self.trace.failure = Some(message.clone());
            self.trace.outcome = Some(TellerOutcome::Failed(message));
            self.terminal_at = Some(Instant::now());
        }
        self.phase = TellerPrep::Failed;
    }

    pub(super) fn pass(&mut self) {
        self.trace.outcome = Some(TellerOutcome::Passed);
        self.terminal_at = Some(Instant::now());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TellerStep {
    Select,
    Open,
    Deposit,
    Withdraw,
    Close,
    Done,
}
