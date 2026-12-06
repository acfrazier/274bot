//! Structured parameters, witness handles and the verdict/context contract of
//! a named predicate call.

use super::registry::{NamedPredicateError, DEFAULT_CLUE_DUEL_STATUS_TICKS};
use crate::scenarios::pair::{ClueFleetWitness, DuelRoundTrip, KqFleetWitness};
use crate::scenarios::production::GnomeRadiusWitness;
use api::selected::{ClientRevision, SkillMinimum};
use api::snapshot::{GameSnapshot, WorldTile};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

/// Pass/fail result of evaluating a bound named predicate gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PredicateVerdict {
    Pass,
    Fail { reason: String },
}

impl PredicateVerdict {
    pub fn is_pass(&self) -> bool {
        matches!(self, Self::Pass)
    }

    pub fn failure_reason(&self) -> Option<&str> {
        match self {
            Self::Pass => None,
            Self::Fail { reason } => Some(reason.as_str()),
        }
    }
}

/// Snapshot and host metadata supplied to a named predicate evaluation.
#[derive(Clone, Copy)]
pub struct PredicateContext<'a> {
    pub snapshot: &'a GameSnapshot,
    /// Actual connected client revision. Required by `revision_landing_idle`;
    /// `None` fails closed for that predicate.
    pub actual_revision: Option<ClientRevision>,
}

impl<'a> PredicateContext<'a> {
    pub fn snapshot_only(snapshot: &'a GameSnapshot) -> Self {
        Self {
            snapshot,
            actual_revision: None,
        }
    }

    pub fn with_revision(snapshot: &'a GameSnapshot, actual_revision: ClientRevision) -> Self {
        Self {
            snapshot,
            actual_revision: Some(actual_revision),
        }
    }
}

/// Shared companion-readiness barrier backing `companions_prepared` (row 1).
#[derive(Clone, Debug)]
pub struct CompanionPrepBarrier {
    ready: Arc<AtomicU8>,
    expected: u8,
}

impl CompanionPrepBarrier {
    /// Construct a barrier for `1..=7` companion slots.
    pub fn try_new(companions: usize) -> Result<Self, NamedPredicateError> {
        if !(1..=7).contains(&companions) {
            return Err(NamedPredicateError::InvalidParams {
                name: "companions_prepared",
                reason: format!("companion count {companions} is outside 1..=7"),
            });
        }
        Ok(Self {
            ready: Arc::new(AtomicU8::new(0)),
            expected: ((1_u16 << (companions + 1)) - 2) as u8,
        })
    }

    pub(crate) fn new(companions: usize) -> Self {
        Self::try_new(companions).expect("companion count must be within 1..=7")
    }

    /// Record companion slot `profile` (`1..=7`) as prepared.
    pub fn mark_ready(&self, profile: usize) {
        if (1..=7).contains(&profile) {
            self.ready.fetch_or(1 << profile, Ordering::Release);
        }
    }

    /// True once every expected companion slot has reported ready.
    pub fn all_ready(&self) -> bool {
        self.ready.load(Ordering::Acquire) & self.expected == self.expected
    }

    pub(super) fn state_masks(&self) -> (u8, u8) {
        (self.ready.load(Ordering::Acquire), self.expected)
    }
}

/// Parameters for `companions_prepared` (row 1).
#[derive(Debug, Clone)]
pub struct CompanionsPreparedParams {
    /// Explicit evidence string (preserves the three distinct fleet barrier labels).
    pub evidence: Cow<'static, str>,
    pub barrier: CompanionPrepBarrier,
}

/// Parameters for `quester_start_exact` (row 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuesterStartExactParams {
    pub stand: WorldTile,
    pub stats: Vec<SkillMinimum>,
    pub inventory: Vec<(i32, i32)>,
    pub equipment: Vec<i32>,
    pub hitpoints_may_be_hurt: bool,
}

/// Shared handle to a `ClueFleetWitness` (rows 3–6, 8, and row 9 summary).
#[derive(Clone, Default)]
pub struct ClueFleetWitnessHandle {
    pub(crate) inner: Arc<Mutex<ClueFleetWitness>>,
}

impl fmt::Debug for ClueFleetWitnessHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClueFleetWitnessHandle").finish()
    }
}

impl ClueFleetWitnessHandle {
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn from_arc(inner: Arc<Mutex<ClueFleetWitness>>) -> Self {
        Self { inner }
    }

    pub fn start(&self) {
        self.inner.lock().expect("clue witness mutex").start();
    }

    pub fn observe(&self, slot_index: usize, snapshot: &GameSnapshot) {
        self.inner
            .lock()
            .expect("clue witness mutex")
            .observe(slot_index, snapshot);
    }

    pub fn terminal_summary(&self) -> String {
        self.inner
            .lock()
            .expect("clue witness mutex")
            .terminal_summary()
    }
}

/// Parameters for `clue_duel_status_settled` (row 8).
#[derive(Debug, Clone)]
pub struct ClueDuelStatusSettledParams {
    pub witness: ClueFleetWitnessHandle,
    /// Observed ticks to wait after close (`DEFAULT_CLUE_DUEL_STATUS_TICKS` = 3).
    pub ticks: u32,
}

impl ClueDuelStatusSettledParams {
    pub fn with_default_ticks(witness: ClueFleetWitnessHandle) -> Self {
        Self {
            witness,
            ticks: DEFAULT_CLUE_DUEL_STATUS_TICKS,
        }
    }
}

/// Shared handle to a `KqFleetWitness` (rows 10–17, and row 18 summary).
#[derive(Clone, Default)]
pub struct KqFleetWitnessHandle {
    pub(crate) inner: Arc<Mutex<KqFleetWitness>>,
}

impl fmt::Debug for KqFleetWitnessHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KqFleetWitnessHandle").finish()
    }
}

impl KqFleetWitnessHandle {
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn from_arc(inner: Arc<Mutex<KqFleetWitness>>) -> Self {
        Self { inner }
    }

    pub fn start(&self) {
        self.inner.lock().expect("KQ witness mutex").start();
    }

    pub fn is_started(&self) -> bool {
        self.inner.lock().expect("KQ witness mutex").is_started()
    }

    pub fn observe(&self, slot_index: usize, snapshot: &GameSnapshot) {
        self.inner
            .lock()
            .expect("KQ witness mutex")
            .observe(slot_index, snapshot);
    }

    pub fn begin_finish(&self) {
        self.inner.lock().expect("KQ witness mutex").begin_finish();
    }

    pub fn finish_started(&self) -> bool {
        self.inner
            .lock()
            .expect("KQ witness mutex")
            .finish_started()
    }

    pub fn terminal_summary(&self) -> String {
        self.inner
            .lock()
            .expect("KQ witness mutex")
            .terminal_summary()
    }
}

/// Shared handle to a `GnomeRadiusWitness` (row 19).
#[derive(Clone, Default)]
pub struct GnomeRadiusWitnessHandle {
    pub(crate) inner: Arc<Mutex<GnomeRadiusWitness>>,
}

impl fmt::Debug for GnomeRadiusWitnessHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GnomeRadiusWitnessHandle").finish()
    }
}

impl GnomeRadiusWitnessHandle {
    pub fn new() -> Self {
        Self::default()
    }
}

/// One expected skill row for `quest_seed_exact` (row 20).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuestSeedStat {
    pub index: i32,
    pub level: i32,
    /// Missing stats fail only when `listed == true`.
    pub listed: bool,
}

/// Explicit plan parameters for `quest_seed_exact` (row 20).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestSeedExactParams {
    pub stand: WorldTile,
    pub stats: Vec<QuestSeedStat>,
    /// Skill index treated with Hitpoints effective-level rules (`> 0 && <= target`).
    pub hitpoints_index: Option<i32>,
    /// Exact expected inventory totals by item id (positive counts only).
    pub inventory: BTreeMap<i32, i32>,
    /// Exact expected worn equipment item ids.
    pub equipment: Vec<i32>,
    /// Quest-list display names expected at `QUEST_COLOUR_COMPLETE`.
    pub completed_quests: Vec<String>,
    /// Target quest-list display name expected at `QUEST_COLOUR_NOT_STARTED`.
    pub current_quest: String,
    /// Expected quest points value (checked only when `quest_points_varp` is `Some`).
    pub quest_points: i32,
    /// Optional quest-points varp index; absent skips QP check.
    pub quest_points_varp: Option<i32>,
}

/// Parameters for `standing_bank_closed` (row 21).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StandingBankClosedParams {
    pub stand: WorldTile,
}

/// Parameters for `bank_exact` (row 22).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BankExactParams {
    pub expected: BTreeMap<i32, i32>,
}

/// Shared pre-send chat-sequence baseline for `world_speed_changed` (row 23).
/// Fails closed until a baseline is explicitly captured or provided.
#[derive(Debug, Clone, Default)]
pub struct WorldSpeedBaseline {
    baseline: Arc<Mutex<Option<i32>>>,
}

impl WorldSpeedBaseline {
    /// Start with no baseline captured (fails closed until `capture` runs).
    pub fn unset() -> Self {
        Self::default()
    }

    /// Construct with an explicit pre-send chat-sequence baseline.
    pub fn fixed(baseline: i32) -> Self {
        Self {
            baseline: Arc::new(Mutex::new(Some(baseline))),
        }
    }

    /// Capture the newest chat-line sequence from `snapshot` before sending `::speed`.
    pub fn capture(&self, snapshot: &GameSnapshot) -> i32 {
        let seq = crate::quest_fast::chat_baseline(snapshot);
        *self.baseline.lock().expect("world speed baseline mutex") = Some(seq);
        seq
    }

    pub fn get(&self) -> Option<i32> {
        *self.baseline.lock().expect("world speed baseline mutex")
    }
}

/// Parameters for table-only `world_speed_changed` (row 23).
#[derive(Debug, Clone)]
pub struct WorldSpeedChangedParams {
    pub expected_ms: u32,
    pub baseline: WorldSpeedBaseline,
}

/// Parameters for `revision_landing_idle` (row 24).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevisionLandingIdleParams {
    pub expected_revision: ClientRevision,
    pub accepted_tiles: Vec<WorldTile>,
}

/// Shared handle to a `DuelRoundTrip` witness (extra non-registry helper).
#[derive(Clone, Default)]
pub struct DuelRoundTripHandle {
    pub(crate) inner: Arc<Mutex<DuelRoundTrip>>,
}

impl fmt::Debug for DuelRoundTripHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DuelRoundTripHandle").finish()
    }
}

impl DuelRoundTripHandle {
    pub fn new() -> Self {
        Self::default()
    }
}

/// Structured parameters supplied when calling a named predicate or arming step.
#[derive(Debug, Clone)]
pub enum NamedPredicateParams {
    None,
    CompanionsPrepared(CompanionsPreparedParams),
    QuesterStartExact(QuesterStartExactParams),
    ClueWitness(ClueFleetWitnessHandle),
    ClueDuelStatusSettled(ClueDuelStatusSettledParams),
    KqWitness(KqFleetWitnessHandle),
    GnomeRadius(GnomeRadiusWitnessHandle),
    QuestSeedExact(QuestSeedExactParams),
    StandingBankClosed(StandingBankClosedParams),
    BankExact(BankExactParams),
    WorldSpeedChanged(WorldSpeedChangedParams),
    RevisionLandingIdle(RevisionLandingIdleParams),
    DuelRoundTrip(DuelRoundTripHandle),
}
