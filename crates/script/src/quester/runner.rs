//! Tick loop with colour-first, boundary-triggered journal evidence.
use super::compile::{
    AcquisitionTraceOutcome, CompiledPath, CompiledStep, PredicateContext, StepAttemptBudget,
    StepAttemptReceipt, StepContext, StepOutcome, StepRun, StepTraceEvent,
};
use super::families::combat::CombatReceipt;
use super::families::dialogue::{
    page_open, Dialogue, DialogueArgs, DialogueOptions, DialogueTarget,
};
use super::progress::{quest_colour, resolve_colour, resolve_journal};
use super::provision::{
    BankCloser, BankLease, Closed, ProvisionEvent, ProvisionPhase, Provisioner,
};
use super::queue::QueueStatus;
use super::registry::PathSource;
use super::select::{select, select_with_skips, sequence_for_stage, SelectionDecision};
use super::watchdog::{Watchdog, WatchdogAction};
use crate::combat::{begin_clear_owned_prayers, ClearPrayers, Hygiene, RaisedPrayers};
use crate::gatherer::oneop::{OneOp, OneOpArgs};
use crate::native::death::{death_cap_exceeded, default_max_deaths, DeathLatch};
use crate::native::{
    ActionError, ActionHandle, Interrupt, NativeOutput, NativePhase, NativeTick, Script,
    ScriptFailure, ScriptFlow, ScriptStatus, StatusField, StatusValue, StopReason,
};
use crate::preparation::{self, PreparationInput, PreparationKind, PreparedTask};
use crate::quest_journal::{JournalMachine, JournalRequest, ROOT_289};
use crate::CompiledId;
use api::game_data::SelectedGameData;
use api::identity::{Cancellation, Scope, SlotKey};
use api::quest_facts::QuestCatalog;
use api::quest_progress::{EvidenceStamp, JournalRead, QuestProgress};
use api::selected::{FactKey, Knowledge, RunKey, Truth};
use api::snapshot::QuestListStatus;
use api::{DetectedRandom, RandomClaim};
use std::num::NonZeroU32;
use std::sync::Arc;
use std::task::Poll;

use std::fmt::{self, Write as _};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Duration;
mod advance;
mod attempts;
mod journal;
mod pair;
mod provision;
mod queued;
mod reasons;
mod relocation;
mod script_impl;
mod status;
mod status_fields;
mod survival;
mod trace;

pub use self::queued::QueuedQuester;
use self::reasons::*;
use self::status_fields::*;
use self::trace::*;

// A read has at most three transactions (each can emit at most one row
// click). Adoption consumes a transaction too, but never adds a click.
const JOURNAL_READ_ATTEMPTS: u8 = 3;
const JOURNAL_RETRY_QUIET_TICKS: u64 = 3;
/// Completed steps one tick may carry into the next settle, read and selection.
/// Each pass needs a completion that did not spend the tick's interaction event.
const SAME_TICK_PASSES: u8 = 3;
/// Provisioning outcomes one tick may re-plan after.
const PROVISION_REPLANS: u8 = 3;
/// Three 8-tick close operations fit within 24 open-page observations.
/// Refused begins and spent interaction events use the same bound.
const PARK_PAGE_LIMIT: u8 = 24;
/// Consecutive failures, or server relocations without a settled step, of a
/// step that declares no `max_attempts` before the runner parks it. This is
/// the runner's own cap, not a content timer: a step that declares
/// `max_attempts` uses that count.
const UNBUDGETED_STEP_FAILURES: u8 = 5;
/// Interruptions of one dialogue step by a real attack that the Quester
/// absorbs before the step fails, when the step declares no `max_attempts`.
/// A step without a budget already parks after 5 failures in a row
/// (`record_step_failure`, `record_step_begin_failure`); an interrupted
/// conversation uses the same count. The Nth interruption fails the step.
const DIALOGUE_COMBAT_ATTEMPTS: u8 = 5;

/// A selected step's position, independent of its live machine handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StepSlot {
    in_prelude: bool,
    seq_index: usize,
    step_index: usize,
}

/// The step that a real attack last interrupted mid-conversation and how often.
/// Packed small: the Quester is a per-bot struct. A Path holds far fewer than
/// 65536 sequences or steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct InterruptedStep {
    in_prelude: bool,
    count: u8,
    seq_index: u16,
    step_index: u16,
}

impl InterruptedStep {
    fn new(slot: StepSlot, count: u8) -> Self {
        Self {
            in_prelude: slot.in_prelude,
            count,
            seq_index: u16::try_from(slot.seq_index).unwrap_or(u16::MAX),
            step_index: u16::try_from(slot.step_index).unwrap_or(u16::MAX),
        }
    }

    fn is(self, slot: StepSlot) -> bool {
        self.in_prelude == slot.in_prelude
            && usize::from(self.seq_index) == slot.seq_index
            && usize::from(self.step_index) == slot.step_index
    }
}

/// Survival owns this damage until selection names a different step.
#[derive(Debug, Clone, Copy, Default)]
struct SelectedHazard {
    slot: Option<StepSlot>,
    hazard: Option<crate::survival::StepHazard>,
    /// Whether hazard admission finished or the runner emitted an undeclared-damage warning.
    handled: bool,
}

impl SelectedHazard {
    fn select(&mut self, slot: StepSlot, hazard: Option<crate::survival::StepHazard>) {
        if self.slot == Some(slot) {
            return;
        }
        self.slot = Some(slot);
        self.hazard = hazard;
        self.handled = false;
    }

    fn clear(&mut self) {
        *self = Self::default();
    }
}

/// One provisioning poll as the runner sees it.
enum Provisioned {
    Ready,
    Wait,
    /// A bank receipt or a finished acquisition: re-plan.
    Landed,
}
/// Ticks an advancing combat step's progress read waits for its killed NPC to
/// leave the scene. Content writes progress from the death queue after
/// `npc_death` (`skill_combat/scripts/npc/npc_death.rs2:10-25`), while the step
/// completes on observed zero health.
const KILL_READ_BOUND_TICKS: u64 = 6;

/// The NPC an advancing combat step killed, while it is still in the scene.
fn killed_npc_in_scene(tick: &NativeTick<'_>, outcome: Option<&StepOutcome>) -> Option<u16> {
    let receipt = outcome?
        .receipt
        .as_ref()?
        .as_any()
        .downcast_ref::<CombatReceipt>()?;
    if receipt.report.end != crate::combat::CombatEnd::Killed {
        return None;
    }
    let target = receipt.report.engaged?;
    (target.kind == api::snapshot::ActorKind::Npc && npc_in_scene(tick, target.index))
        .then_some(target.index)
}

fn npc_in_scene(tick: &NativeTick<'_>, index: u16) -> bool {
    match tick.cx.snapshot().npcs() {
        Some(npcs) => npcs.value.iter().any(|npc| npc.index == usize::from(index)),
        None => false,
    }
}

// Continue drains a single progress read may spend on chat pages no step
// owns, and the active time they may take together. A page that reopens past
// either parks with its root and text.
const JOURNAL_CONTINUE_DRAINS: u8 = 3;
const JOURNAL_DRAIN_WINDOW: Duration = Duration::from_secs(30);
const QUEUE_QUEST_STATUS_WAIT: Duration = Duration::from_secs(30);
// Pair admission uses the broker's ten-minute inactivity budget in active time.
const PAIR_ADMISSION_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const JOURNAL_RETRY_LIMIT_BUSY: &str =
    "journal read retry limit reached (journal remained busy during read)";
const JOURNAL_RETRY_LIMIT_OWNERSHIP_LOST: &str =
    "journal read retry limit reached (journal ownership repeatedly lost)";
const JOURNAL_RETRY_LIMIT_MODAL_TIMEOUT: &str =
    "journal read retry limit reached (journal modal repeatedly timed out)";

/// Whether the frame's bank memory is known (`Hint` or `Session`): the gate
/// for a predicate scan — an `Unknown` bank is the only one a trip can teach.
fn bank_known(tick: &NativeTick<'_>) -> bool {
    tick.cx
        .snapshot()
        .bank_memory()
        .is_some_and(api::bank_memory::BankMemory::known)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuesterFailureKind {
    Other,
    ManualMovement,
    MaxDeaths,
    NeedsEvidence,
    HazardUnsurvivable,
}

struct ParkedStep {
    sequence_index: usize,
    step_index: usize,
    in_prelude: bool,
    id: Arc<str>,
}

/// Distinct trace lines a stage keeps before new lines are dropped. The floor
/// covers the run start and stages with no steps; a stage with steps gets
/// `RUN_TRACE_EVENT_PER_STEP × units + RUN_TRACE_EVENT_SLACK`, where a unit is
/// one of its own steps or one step of a recipe its `acquire` steps run.
const RUN_TRACE_EVENT_MIN: usize = 32;
/// Lines one trace unit can log: begin, skip and settled/failed, plus one
/// spare for a retried begin, a restart line or a skip predicate that waits.
const RUN_TRACE_EVENT_PER_STEP: usize = 4;
/// Lines for provisioning, the stage change itself and the run start.
const RUN_TRACE_EVENT_SLACK: usize = 8;
const RUN_TRACE_LINE_LIMIT: usize = 192;

/// The distinct-line budget of one stage, from its compiled trace units
/// (`CompiledSequence::trace_units`): every step line and every line of the
/// recipes its acquire steps run fits, and a short stage keeps the 32-line
/// floor.
fn stage_event_limit(units: usize) -> usize {
    RUN_TRACE_EVENT_MIN.max(
        units
            .saturating_mul(RUN_TRACE_EVENT_PER_STEP)
            .saturating_add(RUN_TRACE_EVENT_SLACK),
    )
}

/// Action chosen after settling an active step or journal read.
enum SettleAdvance {
    SelectNow,
    RereadNow,
    Continue,
}

/// Result of selecting the next eligible step in [`Quester::advance`].
enum StepSelectOutcome {
    Selected {
        index: usize,
        advances: bool,
        prelude: bool,
    },
    FinishQuest,
    Continue,
}

/// Control-flow decision after polling the active quest step or wait.
enum PollOkOutcome {
    ContinueNoUpdate,
    Reenter,
    Done,
}

pub struct Quester {
    run: RunKey,
    path: Arc<CompiledPath>,
    selected: Arc<SelectedGameData>,
    quests: Arc<QuestCatalog>,
    banks: Arc<api::named_banks::NamedBankFacts>,
    choices: super::choices::QuestChoices,
    stage: Option<FactKey>,
    progress: Option<Arc<QuestProgress>>,
    journal: Option<ActionHandle<JournalMachine>>,
    /// Continuation driver for an unowned chat continue page that blocks the
    /// journal read; see `drain_unowned_continue`.
    /// Boxed: the 536 B machine is rare and runs only for that page
    /// (`quester_struct_fits_the_per_bot_budget`).
    journal_drain: Option<Box<ActionHandle<Dialogue>>>,
    journal_drains: u8,
    journal_drain_since: Option<Duration>,
    custom_reader: Option<Box<dyn StepRun>>,
    custom_read_after: Option<EvidenceStamp>,
    pair_admission: Option<Box<dyn StepRun>>,
    pair_admission_since: Option<Duration>,
    pair_begin_since: Option<Duration>,
    pair_admitted: bool,
    gang_reader: super::gang::GangRead,
    last_read: Option<Arc<JournalRead>>,
    journal_text: Option<Arc<str>>,
    read_requested: bool,
    selection_since: Option<Duration>,
    /// Write only through [`Quester::move_scope`].
    seq_index: usize,
    step_index: usize,
    /// Resume index for an `Ordered` sequence: past the last settled step,
    /// held on a failed one, zero after a restart or a sequence change.
    cursor: usize,
    /// Set when survival cancels the step and drops progress. The next
    /// progress adoption keeps `cursor` (the step resumes) instead of
    /// resetting it as a restart does. Cleared by every other progress drop.
    survival_resume: bool,
    step: Option<Box<dyn StepRun>>,
    survival: crate::survival::SurvivalStep,
    survival_action: Option<ActionHandle<OneOp>>,
    survival_deferred: bool,
    survival_interrupting: bool,
    /// The running step is an authored `bank` step that began on a predicate
    /// scan's bank, left open for it; the lease stays held while it runs.
    bank_lent_to_step: bool,
    selected_hazard: SelectedHazard,
    park_page_ticks: u8,
    park_page_seen: bool,
    park_bound_hp: i32,
    /// D8 poison stop: the walk out of the danger area and the stop.
    poison_stop: super::poison_stop::PoisonStop,
    /// Freshness boundary for the active step; overwritten at each successful begin.
    step_after: EvidenceStamp,
    failed_acquisition_child: Option<(Arc<str>, Arc<str>)>,
    trace: RunTrace,
    parked_step: Option<ParkedStep>,
    clear_prayers: Option<ActionHandle<ClearPrayers>>,
    prayer_cleanup_pending: bool,
    prayer_cleanup_owned: RaisedPrayers,
    last_outcome: Option<StepOutcome>,
    /// Latest Combat family receipt, kept so `combat_end` skip_if can still
    /// select the caller walk-out.
    last_combat: Option<StepOutcome>,
    published_receipt: Option<Arc<dyn super::compile::FamilyReceipt>>,
    last_attempt_receipt: Option<Arc<dyn super::compile::FamilyReceipt>>,
    advances: bool,
    /// Write only through [`Quester::move_scope`].
    in_prelude: bool,
    /// The NPC-pin scope this Quester is in ([`super::npc_pin::NpcScope`]).
    /// Changed only by [`Quester::new_npc_scope`].
    npc_scope: super::npc_pin::NpcScope,
    settling: bool,
    /// The step run of the current attempt queued a game event (a click, a
    /// walk, a batch) through its begin or one of its polls. A settle timeout
    /// shows a completed attempt only when the step sent something: an outcome
    /// alone is not proof (a `wait` returns one and sends nothing).
    attempt_sent: bool,
    settle_deadline: Duration,
    chat_since: i32,
    needs_read: bool,
    unreadable_since: Option<Duration>,
    unreadable_reads: u8,
    journal_attempts: u8,
    journal_retry_pending: bool,
    /// The step that last failed with a dialogue page still open, as
    /// `(in_prelude, sequence, step)`. Its next begin continues that page
    /// from the current tile; every begin takes the value.
    open_page_retry: Option<(bool, usize, usize)>,
    /// The step that a real attack last interrupted mid-conversation, with
    /// its interruption count. A retry begins the step again after the fight.
    combat_interrupts: Option<InterruptedStep>,
    journal_quiet_since: Option<NonZeroU32>,
    empty_reads: u8,
    park_reason: &'static str,
    last_error: Option<Arc<str>>,
    last_error_kind: QuesterFailureKind,
    waiting: Option<(&'static str, Arc<str>)>,
    deaths: u16,
    prior_deaths: u16,
    max_deaths: u8,
    attempts: u8,
    step_attempts: u32,
    attempt_step: Option<FactKey>,
    /// Server moves during a walk or approach since a main step last settled.
    /// One streak for the run, not per step; a settled step or `cancel_step`
    /// clears it, a survival interruption does not.
    relocations: u8,
    fail_streak: u8,
    parked: bool,
    journal_opened: bool,
    dirty: bool,
    watchdog: Watchdog,
    death: DeathLatch,
    anchor: Option<api::WorldTile>,
    provisioner: Provisioner,
    active_loadout: Option<Arc<str>>,
    queue_fields: Arc<[StatusField]>,
    required_vs_live: Arc<[StatusField]>,
    tested_stats_warning: Arc<str>,
    /// An advancing combat step that killed its target reads progress once
    /// that NPC (index) has left the scene, or at the evidence tick bound.
    read_after_kill: Option<(u16, u64)>,
}
impl Quester {
    pub fn new(
        run: RunKey,
        path: Arc<CompiledPath>,
        selected: Arc<SelectedGameData>,
        quests: Arc<QuestCatalog>,
        banks: Arc<api::named_banks::NamedBankFacts>,
    ) -> Self {
        Self {
            run,
            path,
            selected,
            quests,
            banks,
            choices: super::choices::QuestChoices::default(),
            stage: None,
            progress: None,
            journal: None,
            journal_drain: None,
            journal_drains: 0,
            journal_drain_since: None,
            custom_reader: None,
            custom_read_after: None,
            pair_admission: None,
            pair_admission_since: None,
            pair_begin_since: None,
            pair_admitted: false,
            gang_reader: super::gang::GangRead::default(),
            last_read: None,
            journal_text: None,
            read_requested: false,
            selection_since: None,
            seq_index: 0,
            step_index: 0,
            cursor: 0,
            survival_resume: false,
            step: None,
            survival: crate::survival::SurvivalStep::default(),
            survival_action: None,
            survival_deferred: false,
            survival_interrupting: false,
            bank_lent_to_step: false,
            selected_hazard: SelectedHazard::default(),
            park_page_ticks: 0,
            park_page_seen: false,
            park_bound_hp: 0,
            poison_stop: super::poison_stop::PoisonStop::default(),
            step_after: api::quest_progress::EvidenceStamp {
                run,
                tick: 0,
                sequence: 0,
            },
            clear_prayers: None,
            prayer_cleanup_pending: false,
            prayer_cleanup_owned: RaisedPrayers::empty(),
            last_outcome: None,
            last_combat: None,
            published_receipt: None,
            last_attempt_receipt: None,
            advances: false,
            in_prelude: false,
            npc_scope: super::npc_pin::NpcScope::default().next(),
            settling: false,
            attempt_sent: false,
            settle_deadline: Duration::ZERO,
            chat_since: 0,
            needs_read: true,
            unreadable_since: None,
            unreadable_reads: 0,
            journal_attempts: 0,
            journal_retry_pending: false,
            open_page_retry: None,
            combat_interrupts: None,
            journal_quiet_since: None,
            empty_reads: 0,
            park_reason: "no progress",
            last_error: None,
            failed_acquisition_child: None,
            trace: RunTrace::default(),
            parked_step: None,
            last_error_kind: QuesterFailureKind::Other,
            waiting: None,
            deaths: 0,
            max_deaths: default_max_deaths(),
            prior_deaths: 0,
            attempts: 0,
            step_attempts: 0,
            attempt_step: None,
            relocations: 0,
            fail_streak: 0,
            parked: false,
            journal_opened: false,
            dirty: true,
            watchdog: Watchdog::default(),
            death: DeathLatch::default(),
            anchor: None,
            provisioner: Provisioner::new(),
            active_loadout: None,
            queue_fields: Arc::from([]),
            required_vs_live: Arc::from([]),
            tested_stats_warning: Arc::from(""),
            read_after_kill: None,
        }
    }

    /// The current sequence's trace units, or zero (the 32-line floor) when
    /// the runner has no sequence yet.
    fn stage_units(&self) -> usize {
        self.path
            .sequences
            .get(self.seq_index)
            .map_or(0, |sequence| sequence.trace_units)
    }

    fn trace_start(&mut self, output: &mut dyn NativeOutput) {
        if self.trace.started {
            return;
        }
        self.trace.started = true;
        let stage = self
            .stage
            .as_ref()
            .map_or("unknown", |stage| stage.0.as_ref());
        self.trace.record(
            output,
            api::hostlog::Level::Info,
            format_args!("quester {}: run start stage={stage}", self.path.id.0),
        );
    }

    fn trace_step_event(&mut self, output: &mut dyn NativeOutput, event: StepTraceEvent) {
        let quest = &self.path.id.0;
        let stage = self
            .stage
            .as_ref()
            .map_or("unknown", |stage| stage.0.as_ref());
        match event {
            StepTraceEvent::Acquisition {
                recipe,
                child_step,
                outcome,
            } => match outcome {
                AcquisitionTraceOutcome::Begin => self.trace.record(
                    output,
                    api::hostlog::Level::Info,
                    format_args!(
                        "quester {quest}: stage {stage} recipe {recipe} child {child_step} begin"
                    ),
                ),
                AcquisitionTraceOutcome::Skipped(predicate) => self.trace.record(
                    output,
                    api::hostlog::Level::Info,
                    format_args!(
                        "quester {quest}: stage {stage} recipe {recipe} child {child_step} skipped: {predicate} evaluated true"
                    ),
                ),
                AcquisitionTraceOutcome::Settled => self.trace.record(
                    output,
                    api::hostlog::Level::Info,
                    format_args!(
                        "quester {quest}: stage {stage} recipe {recipe} child {child_step} settled"
                    ),
                ),
                AcquisitionTraceOutcome::Failed(reason) => self.trace.record(
                    output,
                    api::hostlog::Level::Warn,
                    format_args!(
                        "quester {quest}: stage {stage} recipe {recipe} child {child_step} failed: {reason}"
                    ),
                ),
                AcquisitionTraceOutcome::Restarted { restart, max, goal } => self.trace.record(
                    output,
                    api::hostlog::Level::Info,
                    format_args!(
                        "quester {quest}: stage {stage} recipe {recipe} restart {restart}/{max} after child {child_step}: {goal} is still false"
                    ),
                ),
            },
            StepTraceEvent::WalkRetry {
                attempt,
                failure_detail,
            } => self.trace.record(
                output,
                api::hostlog::Level::Info,
                format_args!(
                    "quester {quest}: stage {stage} retrying walk attempt {attempt}: {failure_detail}"
                ),
            ),
            StepTraceEvent::CombatSubOperationEnd { target, end } => self.trace.record(
                output,
                api::hostlog::Level::Info,
                format_args!(
                    "quester {quest}: stage {stage} combat sub-operation target={target:?} end={end:?}"
                ),
            ),
        }
    }

    fn trace_parked(&mut self, output: &mut dyn NativeOutput) {
        if self.trace.terminal_logged {
            return;
        }
        let root_step = match &self.parked_step {
            Some(step) => Some(Arc::clone(&step.id)),
            None => self.current_step().map(|step| Arc::clone(&step.id.0)),
        };
        let active_child = self.step.as_ref().and_then(|run| {
            Some((
                Arc::clone(run.child_recipe_id()?),
                Arc::clone(&run.child_step_id()?.0),
            ))
        });
        let child = active_child.or_else(|| self.failed_acquisition_child.clone());
        let root_step = root_step.as_deref().unwrap_or("unknown");
        let (recipe, child_step) = child.as_ref().map_or(("", ""), |(recipe, child)| {
            (recipe.as_ref(), child.as_ref())
        });
        let reason = self.last_error.as_deref().unwrap_or(self.park_reason);
        self.trace.flush_repeats(output);
        self.trace.terminal(
            output,
            api::hostlog::Level::Warn,
            format_args!(
                "quester {}: park context step={root_step} child_recipe={recipe} child={child_step}",
                self.path.id.0
            ),
        );
        self.trace.terminal(
            output,
            api::hostlog::Level::Warn,
            format_args!("quester {}: park: {reason}", self.path.id.0),
        );
        self.trace.terminal_logged = true;
    }

    fn finish_quest(&mut self, tick: &mut NativeTick<'_>) -> ScriptFlow {
        self.selected_hazard.clear();
        self.step_index = self
            .path
            .sequences
            .get(self.seq_index)
            .map_or(self.path.prelude.len(), |sequence| sequence.steps.len());
        self.trace.flush_repeats(tick.output);
        self.trace.terminal(
            tick.output,
            api::hostlog::Level::Info,
            format_args!("quester {}: finish", self.path.id.0),
        );
        self.emit_status(tick.output, NativePhase::Complete);
        ScriptFlow::Complete
    }

    pub(super) fn bank_lease(&self) -> Option<BankLease> {
        self.provisioner.bank_lease()
    }

    /// The lease of a provisioning session that has ended with its bank open.
    /// A predicate scan's bank left open for the `bank` step after it stays
    /// held while that step runs; once it ends, the lease is handed over.
    pub(super) fn take_unowned_bank_lease(&mut self) -> Option<BankLease> {
        if self.bank_lent_to_step && self.step.is_some() {
            return None;
        }
        self.bank_lent_to_step = false;
        self.provisioner.take_unowned_lease()
    }

    pub fn journal_opened(&self) -> bool {
        self.journal_opened
    }

    pub fn deaths(&self) -> u16 {
        self.deaths
    }

    pub fn stage(&self) -> Option<&FactKey> {
        self.stage.as_ref()
    }

    pub fn progress(&self) -> Option<&QuestProgress> {
        self.progress.as_deref()
    }

    pub fn last_journal(&self) -> Option<&JournalRead> {
        self.last_read.as_deref()
    }

    fn progress_slice(&self) -> &[QuestProgress] {
        self.progress
            .as_deref()
            .map(std::slice::from_ref)
            .unwrap_or(&[])
    }

    fn blocked_failure(&self) -> ScriptFailure {
        ScriptFailure {
            code: Arc::from(match self.last_error_kind {
                QuesterFailureKind::ManualMovement => "manual-movement",
                QuesterFailureKind::MaxDeaths => "max-deaths",
                QuesterFailureKind::NeedsEvidence => "needs-evidence",
                QuesterFailureKind::HazardUnsurvivable => "hazard-unsurvivable",
                QuesterFailureKind::Other => "parked",
            }),
            message: self
                .last_error
                .clone()
                .unwrap_or_else(|| Arc::from(self.park_reason)),
        }
    }

    fn clear_last_error(&mut self) {
        self.last_error = None;
        self.last_error_kind = QuesterFailureKind::Other;
        self.failed_acquisition_child = None;
        self.parked_step = None;
    }

    fn set_last_error(&mut self, kind: QuesterFailureKind, message: Arc<str>) {
        self.last_error = Some(message);
        self.last_error_kind = kind;
        self.dirty = true;
    }
    fn capture_failed_acquisition_child(&mut self) {
        self.failed_acquisition_child = self.step.as_ref().and_then(|run| {
            Some((
                Arc::clone(run.child_recipe_id()?),
                Arc::clone(&run.child_step_id()?.0),
            ))
        });
    }

    fn record_failure(&mut self, error: ActionError) {
        let (kind, message) = match error {
            ActionError::NeedsEvidence(gates) => {
                let message = if gates.is_empty() {
                    match self.step.as_ref().and_then(|step| step.waiting_for()) {
                        Some((reason, name)) => {
                            Arc::<str>::from(format!("needs evidence: {reason}: {name}"))
                        }
                        None => Arc::from("needs evidence: no current wait detail"),
                    }
                } else {
                    quest_gate_evidence_detail(gates.as_ref())
                };
                self.set_last_error(QuesterFailureKind::NeedsEvidence, message);
                return;
            }
            ActionError::UserInput => (
                QuesterFailureKind::ManualMovement,
                super::families::manual_movement_message(),
            ),
            ActionError::Unavailable(reason)
            | ActionError::Failed(reason)
            | ActionError::Blocked(reason) => (QuesterFailureKind::Other, reason),
            ActionError::BankDeposit(reason) => {
                (QuesterFailureKind::Other, Arc::from(reason.message()))
            }
            ActionError::CombatInterrupted => (
                QuesterFailureKind::Other,
                Arc::from("dialogue interrupted by combat"),
            ),
            ActionError::Relocated(relocation) => {
                (QuesterFailureKind::Other, Arc::from(relocation.to_string()))
            }
            error => (
                QuesterFailureKind::Other,
                Arc::from(format!("step error: {error:?}")),
            ),
        };
        self.set_last_error(kind, message);
    }

    fn update_wait(&mut self) {
        let waiting = self.step.as_ref().and_then(|step| step.waiting_for());
        if self
            .waiting
            .as_ref()
            .map(|(reason, name)| (*reason, name.as_ref()))
            != waiting.map(|(reason, name)| (reason, name.as_ref()))
        {
            self.waiting = waiting.map(|(reason, name)| (reason, Arc::clone(name)));
            self.dirty = true;
        }
    }

    fn publish(&mut self, output: &mut dyn NativeOutput) {
        if self.parked {
            self.trace_parked(output);
        }
        let outcome = self
            .step
            .as_ref()
            .and_then(|step| step.in_flight_outcome())
            .or(self.last_outcome.as_ref());
        let combat_status = self.last_combat.as_ref().or(outcome);
        let receipt = combat_status.and_then(|outcome| outcome.receipt.as_ref());
        let unchanged = match (receipt, self.published_receipt.as_ref()) {
            (Some(current), Some(previous)) => Arc::ptr_eq(current, previous),
            (None, None) => true,
            _ => false,
        };
        if !unchanged {
            self.dirty = true;
        }
        if !self.dirty {
            return;
        }
        self.emit_status(
            output,
            if self.parked {
                NativePhase::Blocked
            } else if self.survival.parked().is_some() {
                NativePhase::Waiting
            } else {
                NativePhase::Working
            },
        );
    }
}
