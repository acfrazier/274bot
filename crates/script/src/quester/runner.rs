//! §3.2 tick loop with colour-first, boundary-triggered journal evidence.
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

// A read has at most three transactions (each can emit at most one row
// click). Adoption consumes a transaction too, but never adds a click.
const JOURNAL_READ_ATTEMPTS: u8 = 3;
const JOURNAL_RETRY_QUIET_TICKS: u64 = 3;
/// Completed steps a single tick may carry into the next settle, read and
/// selection (TICK-FIX #5). Each pass needs a step that completed without
/// spending the tick's interaction event; the per-tick transition budget
/// bounds the native work underneath as well.
const SAME_TICK_PASSES: u8 = 3;
/// Provisioning outcomes one tick may re-plan after (TICK-FIX #7).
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
/// leave the scene. The content writes quest progress from the NPC's death
/// queue after `npc_death` (`skill_combat/scripts/npc/npc_death.rs2:10-25`:
/// `npc_arrivedelay` up to 2 ticks, the death anim, `npc_delay(1)`,
/// `npc_del`), e.g. Priest in Peril's guardian dog sets `%priestperil` after
/// it (`area_mausoleum/scripts/temple_guardian.rs2:1-12`), while the combat
/// step completes on the observed zero health.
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
    tick.cx
        .snapshot()
        .npcs()
        .is_some_and(|npcs| npcs.value.iter().any(|npc| npc.index == usize::from(index)))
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

/// One distinct trace line of the current stage: two independent 64-bit
/// digests of the line and how many times it repeated. The line text is not
/// kept here; only an entry that repeats keeps its text, in
/// `RunTrace::repeated`. A hit needs both digests, so a collision in one
/// cannot hide a different line or fold its count into another line's
/// summary; a real collision in both is accepted rather than checked.
struct TraceEntry {
    hash: u64,
    /// An FNV-1a digest where `hash` is SipHash-1-3: two functions, so one
    /// collision does not repeat in the other.
    check: u64,
    repeats: u32,
}

/// The text of a trace entry that repeated, kept so `flush_repeats` can print
/// the line with its count. A stage of distinct lines keeps none.
struct RepeatedLine {
    entry: usize,
    line: Box<str>,
}

struct RunTrace {
    entries: Vec<TraceEntry>,
    /// Texts of the current stage's entries that repeated; see `TraceEntry`.
    repeated: Vec<RepeatedLine>,
    /// Distinct lines the current stage keeps; see `stage_event_limit`.
    limit: usize,
    started: bool,
    truncated: bool,
    terminal_logged: bool,
}

impl Default for RunTrace {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            repeated: Vec::new(),
            limit: RUN_TRACE_EVENT_MIN,
            started: false,
            truncated: false,
            terminal_logged: false,
        }
    }
}

struct TraceLineWriter<'a> {
    line: &'a mut String,
    remaining: usize,
    truncated: bool,
}

impl fmt::Write for TraceLineWriter<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let mut end = 0;
        for (index, character) in text.char_indices() {
            let next = index + character.len_utf8();
            if next > self.remaining {
                break;
            }
            end = next;
        }
        self.line.push_str(&text[..end]);
        self.remaining -= end;
        if end == text.len() {
            Ok(())
        } else {
            self.truncated = true;
            Err(fmt::Error)
        }
    }
}

fn trace_line(args: fmt::Arguments<'_>, limit: usize) -> (String, bool) {
    let mut line = String::new();
    let mut writer = TraceLineWriter {
        line: &mut line,
        remaining: limit.saturating_sub(3),
        truncated: false,
    };
    let _ = writer.write_fmt(args);
    let truncated = writer.truncated;
    if truncated {
        line.push_str("...");
    }
    (line, truncated)
}

/// The table's identity for one trace line. `DefaultHasher` is deterministic
/// for a run, so equal lines always meet the same entry.
fn trace_hash(line: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    line.hash(&mut hasher);
    hasher.finish()
}

/// The second, independent digest of a trace line: 64-bit FNV-1a, where
/// `trace_hash` is SipHash-1-3. A repeat needs both to match, so neither
/// function's collision alone can hide a different line.
fn trace_check(line: &str) -> u64 {
    let mut check: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in line.bytes() {
        check ^= u64::from(byte);
        check = check.wrapping_mul(0x0000_0100_0000_01b3);
    }
    check
}

impl RunTrace {
    fn record(
        &mut self,
        output: &mut dyn NativeOutput,
        level: api::hostlog::Level,
        args: fmt::Arguments<'_>,
    ) {
        let (line, truncated) = trace_line(args, RUN_TRACE_LINE_LIMIT);
        self.truncated |= truncated;
        let hash = trace_hash(&line);
        let check = trace_check(&line);
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.hash == hash && entry.check == check)
        {
            let repeats = self.entries[index].repeats.saturating_add(1);
            self.entries[index].repeats = repeats;
            if repeats == 1 {
                // The first repeat keeps the line text this log call already
                // built; both digests matched, so it is the first line's text,
                // and `flush_repeats` prints it with the count.
                self.repeated.push(RepeatedLine {
                    entry: index,
                    line: line.into_boxed_str(),
                });
            }
            return;
        }
        if self.entries.len() >= self.limit {
            self.truncated = true;
            return;
        }
        output.log(level, &line);
        self.entries.push(TraceEntry {
            hash,
            check,
            repeats: 0,
        });
    }

    /// Start a stage's fresh budget, sized from its compiled trace units. The
    /// ending stage's folded repeats and truncation warning are emitted first;
    /// then its lines are dropped, so one bot's memory stays bounded by its
    /// largest stage and a later stage logs its lines even when an earlier
    /// one was truncated.
    fn begin_stage(&mut self, output: &mut dyn NativeOutput, units: usize) {
        self.flush_repeats(output);
        self.entries.clear();
        self.limit = stage_event_limit(units);
    }

    fn flush_repeats(&mut self, output: &mut dyn NativeOutput) {
        self.repeated
            .sort_unstable_by_key(|repeated| repeated.entry);
        for repeated in std::mem::take(&mut self.repeated) {
            let Some(entry) = self.entries.get_mut(repeated.entry) else {
                continue;
            };
            if entry.repeats == 0 {
                continue;
            }
            let (line, _) = trace_line(
                format_args!(
                    "{} (repeated {} additional times)",
                    repeated.line, entry.repeats
                ),
                RUN_TRACE_LINE_LIMIT + 64,
            );
            output.log(api::hostlog::Level::Warn, &line);
            entry.repeats = 0;
        }
        if self.truncated {
            output.log(
                api::hostlog::Level::Warn,
                "quester trace truncated after the event limit",
            );
            self.truncated = false;
        }
    }

    fn terminal(
        &mut self,
        output: &mut dyn NativeOutput,
        level: api::hostlog::Level,
        args: fmt::Arguments<'_>,
    ) {
        let (line, truncated) = trace_line(args, RUN_TRACE_LINE_LIMIT);
        output.log(level, &line);
        if truncated {
            output.log(
                api::hostlog::Level::Warn,
                "quester terminal trace event was truncated",
            );
        }
    }
}
fn trace_root_event(
    trace: &mut RunTrace,
    output: &mut dyn NativeOutput,
    level: api::hostlog::Level,
    quest: &str,
    stage: &str,
    step: &CompiledStep,
    event: fmt::Arguments<'_>,
) {
    trace.record(
        output,
        level,
        format_args!(
            "quester {quest}: stage {stage} step {} ({}) {event}",
            step.id.0.as_ref(),
            step.kind.as_ref()
        ),
    );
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

/// `modal root R (first text)`: the open chat page a journal park names.
fn chat_page_label(tick: &NativeTick<'_>) -> String {
    let Some(chat) = tick.cx.snapshot().chat_modal() else {
        return String::from("an unobserved chat page");
    };
    let mut label = format!("modal root {}", chat.value.root);
    if let Some(text) = chat.value.texts.iter().find(|text| !text.is_empty()) {
        let _ = write!(label, " ({text})");
    }
    label
}

fn trace_error_reason(error: &ActionError) -> &str {
    match error {
        ActionError::Unavailable(reason)
        | ActionError::Failed(reason)
        | ActionError::Blocked(reason) => reason.as_ref(),
        ActionError::BankDeposit(reason) => reason.message(),
        ActionError::NeedsEvidence(_) => "needs evidence",
        ActionError::CombatInterrupted => "dialogue interrupted by combat",
        ActionError::Relocated(_) => "the server moved the player during the walk",
        ActionError::UserInput => super::families::MANUAL_MOVEMENT_MESSAGE,
        _ => "step error",
    }
}
fn quest_gate_evidence_detail(gates: &[api::selected::QuestGate]) -> Arc<str> {
    let mut detail = String::from("needs evidence:");
    for (index, gate) in gates.iter().enumerate() {
        if index > 0 {
            detail.push(';');
        }
        detail.push_str(" quest ");
        match gate {
            api::selected::QuestGate::Complete(quest) => {
                let _ = write!(detail, "{}; completion; evidence state unknown", quest.0);
            }
            api::selected::QuestGate::Window(window)
            | api::selected::QuestGate::WindowOrComplete(window) => {
                let _ = write!(
                    detail,
                    "{}; signal {}; window; minimum ",
                    window.quest.0, window.signal.0
                );
                match window.values.min {
                    Some(minimum) => {
                        let _ = write!(detail, "{minimum}");
                    }
                    None => detail.push_str("none"),
                }
                detail.push_str("; maximum ");
                match window.values.max {
                    Some(maximum) => {
                        let _ = write!(detail, "{maximum}");
                    }
                    None => detail.push_str("none"),
                }
                detail.push_str("; evidence state unknown");
            }
        }
    }
    Arc::from(detail)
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
    /// Latest Combat family receipt, kept after later non-combat steps begin
    /// so Path `combat_end` skip_if can still select the caller walk-out
    /// (design-combat.md:664).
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
    /// How many times the server has moved the player during a walk or
    /// approach since a main step last settled. It is one streak for the run,
    /// not one per step: it outlives the steps that run in between (a prelude
    /// jail escape, a re-read) and two steps the server alternately moves the
    /// player away from still end at the budget of the step moved last. A
    /// settled non-prelude step clears it (see [`Self::record_step_success`]),
    /// so does [`Self::cancel_step`]; a survival interruption does not.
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
fn skill_status_fields(gates: &[super::eligibility::SkillGate]) -> Arc<[StatusField]> {
    // Fixed keys keep the producer compact and allow S5 to consume integers
    // without parsing display text. A missing live field means unobserved.
    const KEYS: [(&str, &str); 25] = [
        ("required_attack", "live_attack"),
        ("required_defence", "live_defence"),
        ("required_strength", "live_strength"),
        ("required_hitpoints", "live_hitpoints"),
        ("required_ranged", "live_ranged"),
        ("required_prayer", "live_prayer"),
        ("required_magic", "live_magic"),
        ("required_cooking", "live_cooking"),
        ("required_woodcutting", "live_woodcutting"),
        ("required_fletching", "live_fletching"),
        ("required_fishing", "live_fishing"),
        ("required_firemaking", "live_firemaking"),
        ("required_crafting", "live_crafting"),
        ("required_smithing", "live_smithing"),
        ("required_mining", "live_mining"),
        ("required_herblore", "live_herblore"),
        ("required_agility", "live_agility"),
        ("required_thieving", "live_thieving"),
        ("required_slayer", "live_slayer"),
        ("required_farming", "live_farming"),
        ("required_runecraft", "live_runecraft"),
        ("required_skill_21", "live_skill_21"),
        ("required_skill_22", "live_skill_22"),
        ("required_skill_23", "live_skill_23"),
        ("required_skill_24", "live_skill_24"),
    ];
    let mut fields = vec![StatusField {
        key: "required_vs_live",
        label: "Skill gates",
        value: StatusValue::Integer(gates.len() as i64),
    }];
    for (skill, (required_key, live_key)) in KEYS.iter().copied().enumerate() {
        let Some(gate) = gates
            .iter()
            .filter(|gate| usize::from(gate.skill) == skill)
            .max_by_key(|gate| gate.required)
        else {
            continue;
        };
        fields.push(StatusField {
            key: required_key,
            label: "Required base level",
            value: StatusValue::Integer(i64::from(gate.required)),
        });
        if let Some(live) = gate.live {
            fields.push(StatusField {
                key: live_key,
                label: "Live base level",
                value: StatusValue::Integer(i64::from(live)),
            });
        }
    }
    fields.into()
}

fn append_combat_status(fields: &mut Vec<StatusField>, outcome: Option<&StepOutcome>) {
    let Some(receipt) = outcome
        .and_then(|outcome| outcome.receipt.as_ref())
        .and_then(|receipt| receipt.as_any().downcast_ref::<CombatReceipt>())
    else {
        return;
    };
    let report = receipt.report;
    fields.push(StatusField {
        key: "combat_end",
        label: "Combat end",
        value: StatusValue::Text(Arc::from(format!("{:?}", report.end))),
    });
    fields.push(StatusField {
        key: "combat_target_gone_restarts",
        label: "Combat target-gone restarts",
        value: StatusValue::Integer(i64::from(receipt.target_gone_restarts)),
    });
    fields.push(StatusField {
        key: "combat_kills",
        label: "Confirmed kills in step",
        value: StatusValue::Integer(i64::from(receipt.kills)),
    });
    if let Some(mode) = report.melee_mode_fallback {
        static MODES: std::sync::LazyLock<[Arc<str>; 4]> = std::sync::LazyLock::new(|| {
            [
                Arc::from("accurate"),
                Arc::from("aggressive"),
                Arc::from("defensive"),
                Arc::from("controlled"),
            ]
        });
        fields.push(StatusField {
            key: "combat_melee_mode_fallback",
            label: "Combat melee-mode fallback",
            value: StatusValue::Text(Arc::clone(&MODES[mode as usize])),
        });
    }
    for (key, label, value) in [
        (
            "combat_evidence_run_slot",
            "Combat evidence run slot",
            report.evidence.run.slot,
        ),
        (
            "combat_evidence_run",
            "Combat evidence run",
            report.evidence.run.run,
        ),
        (
            "combat_evidence_session",
            "Combat evidence session",
            report.evidence.run.session,
        ),
        (
            "combat_evidence_tick",
            "Combat evidence tick",
            report.evidence.tick,
        ),
        (
            "combat_evidence_sequence",
            "Combat evidence sequence",
            report.evidence.sequence,
        ),
    ] {
        fields.push(StatusField {
            key,
            label,
            value: StatusValue::Integer(i64::try_from(value).unwrap_or(i64::MAX)),
        });
    }
    fields.push(StatusField {
        key: "combat_engaged",
        label: "Combat actor engaged",
        value: StatusValue::Truth(if report.engaged.is_some() {
            Truth::True
        } else {
            Truth::False
        }),
    });
    fields.push(StatusField {
        key: "combat_engaged_npc_type",
        label: "Combat NPC type",
        value: StatusValue::Integer(i64::from(report.engaged_npc_type)),
    });
    if let Some(actor) = report.engaged {
        fields.push(StatusField {
            key: "combat_engaged_kind",
            label: "Combat actor kind",
            value: StatusValue::Text(Arc::from(format!("{:?}", actor.kind))),
        });
        fields.push(StatusField {
            key: "combat_engaged_index",
            label: "Combat actor index",
            value: StatusValue::Integer(i64::from(actor.index)),
        });
    }
    for (key, label, value) in [
        ("combat_ticks", "Combat ticks", i64::from(report.ticks)),
        ("combat_swings", "Combat swings", i64::from(report.swings)),
        ("combat_casts", "Combat casts", i64::from(report.casts)),
        (
            "combat_damage_taken",
            "Combat damage taken",
            i64::from(report.damage_taken),
        ),
        ("combat_food", "Combat food", i64::from(report.food)),
        (
            "combat_prayer_doses",
            "Combat prayer doses",
            i64::from(report.prayer_doses),
        ),
        (
            "combat_boost_doses",
            "Combat boost doses",
            i64::from(report.boost_doses),
        ),
        (
            "combat_antifire_doses",
            "Combat antifire doses",
            i64::from(report.antifire_doses),
        ),
        (
            "combat_hits_while_protected",
            "Hits while protected",
            i64::from(report.hits_while_protected),
        ),
        (
            "combat_protect_switches",
            "Protect switches",
            i64::from(report.protect_switches),
        ),
        (
            "combat_intruders",
            "Combat intruders",
            i64::from(report.intruders),
        ),
        (
            "combat_ammo_pickups",
            "Combat ammo pickups",
            i64::from(report.ammo_pickups),
        ),
        (
            "combat_restorations",
            "Combat restorations",
            i64::from(report.restorations),
        ),
        (
            "combat_locked_ticks",
            "Combat locked ticks",
            i64::from(report.locked_ticks),
        ),
        (
            "combat_multi_op_plans",
            "Combat multi-operation plans",
            i64::from(report.multi_op_plans),
        ),
        (
            "combat_flick_resets",
            "Combat flick resets",
            i64::from(report.flick_resets),
        ),
        (
            "combat_flick_misses",
            "Combat flick misses",
            i64::from(report.flick_misses),
        ),
    ] {
        fields.push(StatusField {
            key,
            label,
            value: StatusValue::Integer(value),
        });
    }
    fields.push(StatusField {
        key: "combat_flick_fallback",
        label: "Combat flick fallback",
        value: StatusValue::Truth(if report.flick_fallback {
            Truth::True
        } else {
            Truth::False
        }),
    });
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
        let root_step = self
            .parked_step
            .as_ref()
            .map(|step| Arc::clone(&step.id))
            .or_else(|| self.current_step().map(|step| Arc::clone(&step.id.0)));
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

    /// Poll provisioning; `true` once it is Ready. A bank receipt or a
    /// finished acquisition re-plans on the tick it lands (TICK-FIX #7,
    /// E-Q7/D5) while the tick's event is unspent: a step that was waiting
    /// on its predicate scan is polled now, an idle runner plans the next
    /// bank trip or recipe now.
    fn poll_provision(&mut self, tick: &mut NativeTick<'_>) -> bool {
        for _ in 0..PROVISION_REPLANS {
            let provisioned = self.poll_provision_once(tick);
            if self.survival_interrupting {
                return false;
            }
            match provisioned {
                Provisioned::Ready => return true,
                Provisioned::Wait => return false,
                Provisioned::Landed => {
                    if !tick.cx.may_continue_this_tick() {
                        return false;
                    }
                    // A step waiting on its scan polls only after provisioning
                    // closed the bank its own trips opened.
                    if self.step.is_some() && !self.provisioner.session_open() {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// The step provisioning prepares for: the running step, or the one
    /// selection would begin now.
    fn provisioning_step(&self, tick: &NativeTick<'_>) -> Option<&CompiledStep> {
        if self.provisioner.has_run() {
            return None;
        }
        if self.step.is_some() {
            return self.current_step();
        }
        let pred = PredicateContext {
            cx: &tick.cx,
            pairs: tick.pairs,
            quests: &self.quests,
            progress: self
                .progress
                .as_deref()
                .map(std::slice::from_ref)
                .unwrap_or(&[]),
            required_after: tick.cx.evidence(),
            chat_since: super::families::reach::last_chat_seq(&tick.cx),
            outcome: self.last_combat.as_ref().or(self.last_outcome.as_ref()),
        };
        match select(&self.path, self.seq_index, self.cursor, &pred) {
            SelectionDecision::Selected(selected) | SelectionDecision::Unknown(selected) => {
                Some(selected.step)
            }
            SelectionDecision::Exhausted => None,
        }
    }

    fn poll_provision_once(&mut self, tick: &mut NativeTick<'_>) -> Provisioned {
        let next = self.provisioning_step(tick);
        let next_step_banks = next.is_some_and(|step| step.kind.as_ref() == "bank");
        let incoming = match self.step.as_ref() {
            Some(run) => run.incoming_capacity(),
            None => next.and_then(|step| step.incoming.as_ref()),
        }
        .map(Arc::clone);
        let food_plan = next.map(|step| Arc::clone(&step.plan));
        if food_plan.is_none() && !self.provisioner.has_run() && !self.provisioner.session_open() {
            // Exhaustion leaves no step to supply. Existing trips still settle,
            // but a completed crossing must not become a new route-free demand.
            return Provisioned::Ready;
        }
        let required_after = tick.cx.evidence();
        let bank_phase = self.provisioner.bank_phase();
        let bank_starts = self.provisioner.bank_starts();
        let revision = self.provisioner.status_revision();
        let return_to = food_plan
            .as_ref()
            .and_then(|plan| plan.provisioning_anchor());
        if !self.provisioner.has_run() {
            // A bank or acquisition run temporarily hides the selected step.
            // It does not replace that step's immutable food route plan.
            self.provisioner.set_food_plan(food_plan);
        }
        self.provisioner.set_next_step_banks(next_step_banks);
        let mut cx = StepContext {
            tick,
            quests: &self.quests,
            progress: self
                .progress
                .as_deref()
                .map(std::slice::from_ref)
                .unwrap_or(&[]),
            required_after,
            banks: &self.banks,
            choices: &self.choices,
        };
        let result = self.provisioner.poll_with_incoming(
            &mut cx,
            &self.path.provisioning,
            self.active_loadout.as_deref(),
            self.stage.as_ref(),
            return_to,
            incoming.as_deref(),
        );
        while let Some(event) = self.provisioner.take_trace_event() {
            self.trace_step_event(tick.output, event);
        }
        // A trip may begin and settle (or fail) within one poll now that a
        // started trip is polled on its start tick, so both lines are traced.
        let started = (self.provisioner.bank_starts() != bank_starts)
            .then(|| self.provisioner.status().phase);
        let ended = bank_phase.or(started);
        let mut bank_events: [Option<(ProvisionPhase, &str)>; 2] = [None, None];
        if let Some(phase) = started {
            bank_events[0] = Some((phase, "begin"));
        }
        bank_events[1] = match (&result, ended) {
            (Poll::Ready(Ok(ProvisionEvent::BankReceipt(_))), Some(phase)) => {
                Some((phase, "settled"))
            }
            (Poll::Ready(Err(_)), Some(phase)) => Some((phase, "failed")),
            _ => None,
        };
        for (phase, event) in bank_events.into_iter().flatten() {
            let action = match phase {
                ProvisionPhase::Scanning => "scan",
                ProvisionPhase::Spillover => "deposit-capacity",
                ProvisionPhase::Withdrawing => "withdraw",
                ProvisionPhase::Closing => "close",
                _ => "other",
            };
            self.trace.record(
                tick.output,
                api::hostlog::Level::Info,
                format_args!(
                    "quester {}: provision bank {action} {event}",
                    self.path.id.0
                ),
            );
        }
        self.dirty |= self.provisioner.status_revision() != revision;
        match result {
            Poll::Pending => {
                if self.provisioner.needs_progress_read() {
                    self.needs_read = true;
                    self.dirty = true;
                }
                Provisioned::Wait
            }
            Poll::Ready(Ok(ProvisionEvent::Ready)) => Provisioned::Ready,
            Poll::Ready(Ok(ProvisionEvent::BankReceipt(_))) => {
                // The open table reached the account's bank memory through the
                // host's per-frame observe (design-bank-snapshot §1.3); the
                // step only needs to know its scan is over.
                if let Some(step) = self.step.as_mut() {
                    step.bank_scan_completed();
                }
                self.dirty = true;
                Provisioned::Landed
            }
            Poll::Ready(Ok(ProvisionEvent::Acquired)) => {
                // Inventory changes outside the bank do not change its stock.
                self.dirty = true;
                Provisioned::Landed
            }
            Poll::Ready(Ok(ProvisionEvent::Blocked { item })) => {
                self.parked = true;
                self.record_failure(ActionError::Blocked(item));
                Provisioned::Wait
            }
            Poll::Ready(Err(
                error @ (ActionError::Blocked(_)
                | ActionError::CombatInterrupted
                | ActionError::NeedsEvidence(_)
                | ActionError::UserInput),
            )) => {
                self.parked = true;
                self.record_failure(error);
                Provisioned::Wait
            }
            Poll::Ready(Err(error)) => {
                // Synthetic provisioning work uses the authored step failure
                // policy too; it must not turn one transient family refusal into
                // an immediate parked quest.
                self.provisioner.cancel();
                self.record_step_failure(error, tick);
                Provisioned::Wait
            }
        }
    }

    fn start_predicate_bank_scan(&mut self, tick: &mut NativeTick<'_>) {
        let required_after = tick.cx.evidence();
        {
            let mut cx = StepContext {
                tick,
                quests: &self.quests,
                progress: self
                    .progress
                    .as_deref()
                    .map(std::slice::from_ref)
                    .unwrap_or(&[]),
                required_after,
                banks: &self.banks,
                choices: &self.choices,
            };
            self.provisioner
                .start_predicate_scan(&mut cx, &self.path.provisioning);
        }
        self.dirty = true;
        self.trace.record(
            tick.output,
            api::hostlog::Level::Info,
            format_args!("quester {}: provision bank scan begin", self.path.id.0),
        );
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

    fn emit_status(&mut self, output: &mut dyn NativeOutput, phase: NativePhase) {
        let phase = if !self.queue_fields.is_empty()
            && (phase == NativePhase::Complete
                || (phase == NativePhase::Blocked
                    && !matches!(
                        self.last_error_kind,
                        QuesterFailureKind::ManualMovement
                            | QuesterFailureKind::MaxDeaths
                            | QuesterFailureKind::NeedsEvidence
                    ))) {
            NativePhase::Working
        } else {
            phase
        };
        self.dirty = false;
        let outcome = self
            .step
            .as_ref()
            .and_then(|step| step.in_flight_outcome())
            .or(self.last_outcome.as_ref());
        let combat_status = self.last_combat.as_ref().or(outcome);
        let receipt = combat_status.and_then(|outcome| outcome.receipt.as_ref());
        self.published_receipt = receipt.map(Arc::clone);
        let stage = self
            .stage
            .as_ref()
            .map(|s| StatusValue::Text(Arc::from(s.0.as_ref())))
            .unwrap_or(StatusValue::Text(Arc::from("unknown")));
        let mut fields = vec![
            StatusField {
                key: "display",
                label: "Quest",
                value: StatusValue::Text(Arc::clone(&self.path.display_name)),
            },
            StatusField {
                key: "stage",
                label: "Stage",
                value: stage,
            },
            StatusField {
                key: "deaths",
                label: "Deaths",
                value: StatusValue::Integer(i64::from(self.prior_deaths) + i64::from(self.deaths)),
            },
            StatusField {
                key: "needs_read",
                label: "Reading progress",
                value: StatusValue::Truth(if self.needs_read || self.read_requested {
                    Truth::True
                } else {
                    Truth::False
                }),
            },
            StatusField {
                key: "survival",
                label: "Survival",
                value: StatusValue::Text(format!("{}", self.survival.report()).into()),
            },
        ];
        let parked_step = if self.parked {
            self.parked_step.as_ref()
        } else {
            None
        };
        let display_sequence_index =
            parked_step.map_or(self.seq_index, |parked| parked.sequence_index);
        let display_step_index = parked_step.map_or(self.step_index, |parked| parked.step_index);
        let sequence = self.path.sequences.get(display_sequence_index);
        let current = parked_step
            .and_then(|parked| {
                if parked.in_prelude {
                    self.path.prelude.get(parked.step_index)
                } else {
                    self.path
                        .sequences
                        .get(parked.sequence_index)?
                        .steps
                        .get(parked.step_index)
                }
            })
            .or_else(|| self.current_step());
        let colour = if self.stage.as_ref() == Some(&self.path.colour_complete) {
            "complete"
        } else if self.stage.as_ref() == Some(&self.path.colour_not_started) {
            "not_started"
        } else if self.stage.is_some() {
            "in_progress"
        } else {
            "unknown"
        };
        use super::provision::ProvisionPhase;
        let provision = self.provisioner.status();
        let action = if self.parked {
            "blocked"
        } else if matches!(
            provision.phase,
            ProvisionPhase::Scanning
                | ProvisionPhase::Spillover
                | ProvisionPhase::Withdrawing
                | ProvisionPhase::Closing
        ) {
            "banking"
        } else if self.waiting.is_some() || self.needs_read || self.settling {
            "waiting"
        } else {
            match current.map(|step| step.kind.as_ref()) {
                Some("walk") => "walking",
                Some("talk") => "talking",
                Some("combat") => "fighting",
                Some("bank" | "loadout") => "banking",
                _ => "working",
            }
        };
        for (key, label, text) in [
            ("quest_id", "Quest ID", self.path.id.0.as_ref()),
            ("colour", "Quest colour", colour),
            ("action_state", "Action", action),
        ] {
            fields.push(StatusField {
                key,
                label,
                value: StatusValue::Text(Arc::from(text)),
            });
        }
        fields.push(StatusField {
            key: "step_id",
            label: "Step",
            value: StatusValue::Text(parked_step.map_or_else(
                || current.map_or_else(|| Arc::from(""), |step| Arc::clone(&step.id.0)),
                |parked| Arc::clone(&parked.id),
            )),
        });
        let active_child = self.step.as_ref().and_then(|run| {
            Some((
                Arc::clone(run.child_recipe_id()?),
                Arc::clone(&run.child_step_id()?.0),
            ))
        });
        let child = active_child.or_else(|| self.failed_acquisition_child.clone());
        static EMPTY_CHILD: std::sync::LazyLock<Arc<str>> =
            std::sync::LazyLock::new(|| Arc::from(""));
        fields.push(StatusField {
            key: "child_recipe_id",
            label: "Acquisition recipe",
            value: StatusValue::Text(child.as_ref().map_or_else(
                || Arc::clone(&EMPTY_CHILD),
                |(recipe, _)| Arc::clone(recipe),
            )),
        });
        fields.push(StatusField {
            key: "child_step_id",
            label: "Acquisition child",
            value: StatusValue::Text(
                child
                    .as_ref()
                    .map_or_else(|| Arc::clone(&EMPTY_CHILD), |(_, step)| Arc::clone(step)),
            ),
        });
        let remaining_steps = parked_step.filter(|parked| parked.in_prelude).map_or_else(
            || sequence.map_or(0, |seq| seq.steps.len().saturating_sub(display_step_index)),
            |_| self.path.prelude.len().saturating_sub(display_step_index),
        );
        for (key, label, value) in [
            ("sequence", "Sequence", display_sequence_index as i64),
            (
                "sequence_count",
                "Sequence count",
                self.path.sequences.len() as i64,
            ),
            ("step_index", "Step index", display_step_index as i64),
            ("remaining_steps", "Remaining steps", remaining_steps as i64),
            ("attempts", "Attempts", i64::from(self.attempts)),
            (
                "no_progress",
                "Unchanged steps",
                i64::from(self.watchdog.unchanged()),
            ),
        ] {
            fields.push(StatusField {
                key,
                label,
                value: StatusValue::Integer(value),
            });
        }
        let budget_stop_spent = parked_step.is_some()
            && current
                .and_then(|step| step.attempt_budget.as_ref())
                .is_some_and(|budget| self.step_attempts >= budget.max_attempts);
        if let Some(receipt) = self.last_attempt_receipt.as_deref() {
            if let Some(attempts) = receipt.attempt_count() {
                fields.push(StatusField {
                    key: "step_attempts",
                    label: "Step attempts",
                    value: StatusValue::Integer(i64::from(attempts)),
                });
            }
            if budget_stop_spent {
                if let Some(stop) = receipt.attempt_stop() {
                    fields.push(StatusField {
                        key: "step_stop",
                        label: "Step stop",
                        value: StatusValue::Text(Arc::clone(stop)),
                    });
                }
            }
        }
        fields.extend_from_slice(&self.queue_fields);
        fields.extend_from_slice(&self.required_vs_live);
        fields.push(StatusField {
            key: "tested_stats_warning",
            label: "Tested stats warning",
            value: StatusValue::Text(Arc::clone(&self.tested_stats_warning)),
        });
        fields.push(StatusField {
            key: "selected_revision",
            label: "Selected revision",
            value: StatusValue::Integer(i64::from(self.selected.revision())),
        });
        fields.push(StatusField {
            key: "tactic",
            label: "Combat tactic",
            value: StatusValue::Text(
                current
                    .and_then(|step| step.tactic.clone())
                    .unwrap_or_else(|| Arc::from("")),
            ),
        });
        fields.push(StatusField {
            key: "role",
            label: "Role",
            value: StatusValue::Text(
                self.path
                    .role
                    .as_ref()
                    .map_or_else(|| Arc::from(""), |role| Arc::clone(&role.0)),
            ),
        });
        fields.push(StatusField {
            key: "step_comment",
            label: "Step comment",
            value: StatusValue::Text(
                current
                    .and_then(|step| step.comment.clone())
                    .unwrap_or_else(|| Arc::from("")),
            ),
        });
        fields.extend([
            StatusField {
                key: "provision",
                label: "Provisioning",
                value: StatusValue::Text(format!("{:?}", provision.phase).into()),
            },
            StatusField {
                key: "provision_item",
                label: "Provision item",
                value: StatusValue::Text(Arc::from(provision.item.unwrap_or(""))),
            },
            StatusField {
                key: "provision_need",
                label: "Needed",
                value: StatusValue::Integer(i64::from(provision.need)),
            },
            StatusField {
                key: "provision_pack",
                label: "In pack",
                value: StatusValue::Integer(i64::from(provision.pack)),
            },
            StatusField {
                key: "bank_known",
                label: "Bank observed",
                value: StatusValue::Truth(if provision.bank_known {
                    Truth::True
                } else {
                    Truth::Unknown
                }),
            },
            StatusField {
                key: "provision_attempts",
                label: "Provision attempts",
                value: StatusValue::Integer(i64::from(provision.attempts)),
            },
            StatusField {
                key: "active_loadout",
                label: "Active loadout",
                value: StatusValue::Text(
                    self.active_loadout.clone().unwrap_or_else(|| Arc::from("")),
                ),
            },
        ]);
        fields.extend([
            StatusField {
                key: "coin_float",
                label: "Coin float",
                value: StatusValue::Integer(i64::from(self.path.provisioning.coin_float)),
            },
            StatusField {
                key: "coin_drawn",
                label: "Coin float drawn",
                value: StatusValue::Truth(if self.provisioner.coin_drawn() {
                    Truth::True
                } else {
                    Truth::False
                }),
            },
            StatusField {
                key: "carry_drawn",
                label: "Carry drawn row bits",
                value: StatusValue::Text(format!("{:016x}", self.provisioner.carry_drawn()).into()),
            },
        ]);
        if let Some(bank) = provision.bank {
            fields.push(StatusField {
                key: "provision_bank",
                label: "In bank",
                value: StatusValue::Integer(i64::from(bank)),
            });
        }
        append_combat_status(&mut fields, combat_status);
        if let Some(receipt) = outcome
            .and_then(|outcome| outcome.receipt.as_ref())
            .and_then(|receipt| {
                receipt
                    .as_any()
                    .downcast_ref::<super::families::timed_ground::TimedGroundReceipt>()
            })
        {
            fields.extend([
                StatusField {
                    key: "ground_waited_ticks",
                    label: "Ground pickup observed ticks",
                    value: StatusValue::Integer(
                        i64::try_from(receipt.waited_ticks).unwrap_or(i64::MAX),
                    ),
                },
                StatusField {
                    key: "ground_held",
                    label: "Ground pickup held",
                    value: StatusValue::Integer(i64::from(receipt.held)),
                },
            ]);
        }
        if let Some(progress) = &self.progress {
            fields.push(StatusField {
                key: "quest",
                label: "Progress",
                value: StatusValue::Quest(Arc::clone(progress)),
            });
            fields.push(StatusField {
                key: "rule",
                label: "Matched rule",
                value: StatusValue::Text(match &progress.rule {
                    Knowledge::Known(rule) => Arc::clone(&rule.0),
                    Knowledge::Unknown(_) | Knowledge::Partial { .. } => Arc::from("unknown"),
                }),
            });
        }
        if let Some(text) = self.journal_text.take() {
            fields.push(StatusField {
                key: "journal_lines",
                label: "Journal",
                value: StatusValue::Text(text),
            });
        }
        if let Some(hint) = self
            .stage
            .as_ref()
            .and_then(|stage| self.path.progress.varp_hint(stage))
        {
            fields.push(StatusField {
                key: "varp_hint",
                label: "Fixture stage hint",
                value: StatusValue::Integer(i64::from(hint)),
            });
        }
        let detail = self
            .waiting
            .as_ref()
            .map(|(reason, name)| ("waiting_for", *reason, name))
            .or_else(|| {
                self.last_error
                    .as_ref()
                    .map(|reason| ("last_failure", "Last failure", reason))
            });
        if let Some((key, label, value)) = detail {
            fields.push(StatusField {
                key,
                label,
                value: StatusValue::Text(Arc::clone(value)),
            });
        }
        if self.parked {
            fields.push(StatusField {
                key: "block_reason",
                label: "Blocked",
                value: StatusValue::Text(self.blocked_failure().message),
            });
        }
        if let Some(stopped) = self
            .poison_stop
            .stopped()
            .filter(|_| self.survival.parked().is_some())
        {
            fields.push(StatusField {
                key: "survival_stop",
                label: "Stopped",
                value: StatusValue::Text(Arc::clone(&stopped.reason)),
            });
        }
        output.status(ScriptStatus {
            run: self.run,
            card: CompiledId("Quester"),
            phase,
            active_settings: 1,
            pending_settings: None,
            fields: fields.into(),
            survival: self.survival_report(),
            failure: (phase == NativePhase::Blocked).then(|| self.blocked_failure()),
        });
    }

    fn capture_prayer_cleanup(&mut self) {
        let raised = self
            .step
            .as_ref()
            .map_or_else(RaisedPrayers::empty, |step| step.prayer_cleanup());
        self.prayer_cleanup_owned.merge(raised);
        self.prayer_cleanup_pending = !self.prayer_cleanup_owned.is_empty();
    }
    fn guarded_survival_step(&self) -> bool {
        self.step.is_some()
            && self
                .current_step()
                .is_some_and(|step| matches!(step.kind.as_ref(), "walk" | "combat"))
    }

    fn survival_report(&self) -> crate::survival::SurvivalReport {
        self.survival
            .report()
            .with_action(self.step.as_ref().and_then(|step| step.survival_action()))
    }

    fn survival_transfer_in_flight(&self) -> bool {
        self.step
            .as_ref()
            .is_some_and(|step| step.transfer_in_flight())
            || self.provisioner.transfer_in_flight()
    }

    fn interrupt_survival_transfer(&mut self, tick: &mut NativeTick<'_>) {
        if self.survival_interrupting {
            return;
        }
        if let Some(step) = &mut self.step {
            if step.transfer_in_flight() {
                step.interrupt_transfer(tick.actions);
                self.survival_interrupting = true;
                return;
            }
        }
        if self.provisioner.transfer_in_flight() {
            self.provisioner.interrupt_transfer(tick.actions);
            self.survival_interrupting = true;
        }
    }

    fn cancel_detached_work_for_survival(&mut self, tick: &mut NativeTick<'_>) {
        let mut cancelled_read = self.journal.take().is_some();
        cancelled_read |= self.journal_drain.take().is_some();
        if let Some(mut reader) = self.custom_reader.take() {
            reader.cancel(tick.actions);
            cancelled_read = true;
        }
        self.custom_read_after = None;
        if cancelled_read {
            self.needs_read = true;
            self.read_after_kill = None;
        }
        if let Some(mut admission) = self.pair_admission.take() {
            admission.cancel(tick.actions);
            self.pair_admitted = false;
        }
        self.pair_admission_since = None;
        self.pair_begin_since = None;
        self.gang_reader.cancel();
    }

    /// Drop the Provisioner's runs for survival, keeping the prayers its
    /// acquisition run raised for the owned prayer cleanup.
    fn cancel_provisioner_for_survival(&mut self) {
        self.prayer_cleanup_owned
            .merge(self.provisioner.prayer_cleanup());
        self.prayer_cleanup_pending = !self.prayer_cleanup_owned.is_empty();
        self.provisioner.cancel();
    }

    fn cancel_step_for_survival(&mut self, tick: &mut NativeTick<'_>) {
        self.capture_prayer_cleanup();
        if let Some(mut step) = self.step.take() {
            step.cancel(tick.actions);
        }
        self.cancel_provisioner_for_survival();
        self.last_outcome = None;
        self.cancel_detached_work_for_survival(tick);
        self.advances = false;
        self.attempts = 0;
        self.settling = false;
        self.settle_deadline = Duration::ZERO;
        self.needs_read = true;
        self.progress = None;
        // Survival, not a restart: the step it cancels resumes at its own
        // ordered cursor once progress is read again (`adopt_progress`).
        self.survival_resume = true;
        self.parked_step = None;
        if self.waiting.take().is_some() {
            self.dirty = true;
        }
        self.clear_last_error();
        self.dirty = true;
    }

    fn cancel_prayer_clear_for_survival(&mut self, tick: &mut NativeTick<'_>) {
        if let Some(handle) = self.clear_prayers.take() {
            tick.actions.cancel(handle);
        }
        self.prayer_cleanup_pending = !self.prayer_cleanup_owned.is_empty();
    }

    fn begin_survival_click(&mut self, mut args: OneOpArgs, tick: &mut NativeTick<'_>) {
        if !tick.cx.may_continue_this_tick() {
            self.survival_deferred = true;
            return;
        }
        if let Some(close) = OneOpArgs::close_modal_if_open(tick.cx.snapshot()) {
            args = close;
        }
        let kind = args.kind;
        match tick.actions.begin::<OneOp>(args, &mut tick.cx) {
            Ok(handle) => {
                if api::hostlog::enabled(api::hostlog::Category::ScriptTrace) {
                    if let Some(((kind, deadline), snapshot)) = handle
                        .inspect(OneOp::trace_state)
                        .zip(tick.frame().snapshot())
                    {
                        api::host_log!(
                            api::hostlog::Category::ScriptTrace,
                            api::hostlog::Level::Debug,
                            "quester survival op event=begin tick={} kind={kind:?} applied=pending deadline={deadline} player_info={}",
                            tick.cx.evidence().tick,
                            snapshot.gens().player_info
                        );
                    }
                }
                self.survival_action = Some(handle);
                self.survival_deferred = false;
                self.survival.record_sent(kind, &tick.cx);
                self.dirty = true;
            }
            Err(
                ActionError::Busy
                | ActionError::Held
                | ActionError::Stale
                | ActionError::Cancelled
                | ActionError::BudgetExhausted,
            ) => self.survival_deferred = true,
            Err(error) => {
                self.parked = true;
                self.record_failure(error);
                self.dirty = true;
            }
        }
    }

    /// Cancel the work a survival click or park replaces (design A6.5 Quester
    /// items 3, 5 and 6). A park also ends a settle wait and asks for a fresh
    /// read, as the un-park's `Interrupt::Resume` shape does: the park can
    /// outlast the settle deadline.
    fn cancel_work_for_survival(&mut self, tick: &mut NativeTick<'_>, park: bool) {
        if self.step.is_some() || park {
            self.cancel_step_for_survival(tick);
        } else if self.provisioner.has_run() {
            self.cancel_provisioner_for_survival();
            self.cancel_detached_work_for_survival(tick);
        } else {
            self.cancel_detached_work_for_survival(tick);
        }
    }

    fn poll_survival(&mut self, tick: &mut NativeTick<'_>) {
        let before = self.survival.report();
        let was_parked = self.survival.parked().is_some();
        let (here, here_inside, _) = self.danger_sides(tick);
        if let (Some(here), Some(false)) = (here, here_inside) {
            let scope = self.danger_scope();
            self.poison_stop.record_safe(here, scope);
        }
        let want = self.survival.want(
            &tick.cx,
            crate::survival::step::Upkeep {
                eat_floor: 0,
                hazard: self.selected_hazard.hazard,
            },
        );
        self.warn_undeclared_hazard(tick);
        if was_parked && self.survival.parked().is_none() {
            // The un-park resumes the way `Interrupt::Resume` does (design
            // A6.5 item 2): a fresh read, with no step.
            self.needs_read = true;
            self.park_page_ticks = 0;
            self.park_page_seen = false;
            if let Some(stopped) = self.poison_stop.end_stop() {
                tick.output.log(
                    api::hostlog::Level::Info,
                    &format!(
                        "quester poison stop ended: the poison can no longer kill; resuming ({})",
                        stopped.reason
                    ),
                );
                self.dirty = true;
            }
        }
        self.apply_survival_want(want, tick);
        if self.survival.report() != before {
            self.dirty = true;
        }
    }

    fn apply_survival_want(
        &mut self,
        want: crate::survival::step::SurvivalWant,
        tick: &mut NativeTick<'_>,
    ) {
        if self.survival_action.is_none() {
            match want {
                crate::survival::step::SurvivalWant::Nothing => {
                    if self.poison_stop.need_gone() {
                        tick.output.log(
                            api::hostlog::Level::Info,
                            "quester poison stop ended before the stop: the poison can no longer kill; resuming",
                        );
                        self.needs_read = true;
                        self.dirty = true;
                    }
                    if !self.survival_interrupting {
                        self.survival_deferred = false;
                    }
                }
                crate::survival::step::SurvivalWant::Hold => self.survival_deferred = true,
                crate::survival::step::SurvivalWant::Click(args) => {
                    self.cancel_prayer_clear_for_survival(tick);
                    if self.guarded_survival_step() {
                        self.survival.defer();
                        self.survival_deferred = true;
                    } else if self.survival_transfer_in_flight() {
                        self.interrupt_survival_transfer(tick);
                        self.survival.defer();
                        self.survival_deferred = true;
                    } else {
                        self.cancel_work_for_survival(tick, false);
                        self.begin_survival_click(args, tick);
                    }
                }
                crate::survival::step::SurvivalWant::Need(_) if self.poison_stop.busy() => {}
                crate::survival::step::SurvivalWant::Need(need) => {
                    if let Some(plan) = self.poison_stop_plan(need, tick) {
                        self.apply_poison_stop(plan, need, tick);
                    } else if self.guarded_survival_step() {
                        self.survival_deferred = true;
                    } else if self.survival_transfer_in_flight() {
                        self.interrupt_survival_transfer(tick);
                        self.survival.defer();
                        self.survival_deferred = true;
                    } else {
                        self.park_for_survival(need, None, tick);
                    }
                }
            }
        }
    }

    /// Park on a survival need. A D8 poison stop also records where it
    /// stopped and logs the reason once.
    fn park_for_survival(
        &mut self,
        need: crate::survival::math::SurvivalNeed,
        stopped: Option<super::poison_stop::Stopped>,
        tick: &mut NativeTick<'_>,
    ) {
        self.cancel_prayer_clear_for_survival(tick);
        self.cancel_work_for_survival(tick, true);
        self.survival.park(need, &tick.cx);
        self.park_page_ticks = 0;
        self.park_page_seen = false;
        self.park_bound_hp = tick
            .cx
            .condition()
            .map_or(0, |condition| i32::from(condition.hp));
        self.log_hazard_park_bound("edge", tick);
        if let Some(stopped) = stopped {
            tick.output.log(
                api::hostlog::Level::Warn,
                &format!("quester poison stop: {}", stopped.reason),
            );
            self.poison_stop.stop(stopped);
            self.dirty = true;
        }
    }

    /// The player's tile, whether it is inside the stage's danger area, and
    /// whether the running walk step's target is (D8, `poison_stop`).
    fn danger_sides(
        &self,
        tick: &NativeTick<'_>,
    ) -> (Option<api::WorldTile>, Option<bool>, Option<bool>) {
        let (stage, walk) = self.danger_cross();
        let area = super::poison_stop::DangerArea {
            stage,
            step: walk.map_or(&[][..], |(_, cross)| cross),
        };
        let zones = tick.frame().compiled().nav.and_then(|nav| nav.zones());
        let here = tick.cx.snapshot().here().map(|here| here.value);
        let here_inside = here.and_then(|here| area.contains(zones, here));
        // A cancelled step keeps its zones in the episode's area, but its
        // target is no walk out any more.
        let target_inside = walk
            .filter(|_| self.running_step_plan().is_some())
            .and_then(|(target, _)| area.contains(zones, target));
        (here, here_inside, target_inside)
    }

    /// Whether `tile` is inside the current danger area.
    fn danger_contains(&self, tick: &NativeTick<'_>, tile: api::WorldTile) -> Option<bool> {
        let (stage, walk) = self.danger_cross();
        super::poison_stop::DangerArea {
            stage,
            step: walk.map_or(&[][..], |(_, cross)| cross),
        }
        .contains(
            tick.frame().compiled().nav.and_then(|nav| nav.zones()),
            tile,
        )
    }

    /// The running step's plan.
    fn running_step_plan(&self) -> Option<&dyn super::compile::StepPlan> {
        self.step
            .as_ref()
            .and(self.current_step())
            .map(|step| step.plan.as_ref())
    }

    /// The stage `cross` ids, and the walk step's target and `cross`: the
    /// D8 episode's own step once one began, else the running step.
    fn danger_cross(&self) -> (&[Arc<str>], Option<super::poison_stop::WalkTarget<'_>>) {
        let stage = self
            .stage_sequence()
            .map_or(&[][..], |index| &self.path.sequences[index].cross[..]);
        let plan = match self.poison_stop.episode_step() {
            Some(step) => step,
            None => self.running_step_plan(),
        };
        (stage, plan.and_then(|plan| plan.walk_target()))
    }

    fn stage_sequence(&self) -> Option<usize> {
        self.stage
            .as_ref()
            .and_then(|stage| sequence_for_stage(&self.path, &stage.0))
    }

    /// The identity of the current danger area (`poison_stop::Scope`).
    fn danger_scope(&self) -> super::poison_stop::Scope {
        let (stage, walk) = self.danger_cross();
        super::poison_stop::DangerArea {
            stage,
            step: walk.map_or(&[][..], |(_, cross)| cross),
        }
        .scope(self.stage_sequence())
    }

    /// The last safe tile of this danger area, checked against its zones
    /// now.
    fn valid_safe_tile(&self, tick: &NativeTick<'_>) -> Option<api::WorldTile> {
        let safe = self.poison_stop.safe_for(self.danger_scope())?;
        (self.danger_contains(tick, safe) == Some(false)).then_some(safe)
    }

    /// The D8 response to a survival need, or `None` when the need is not
    /// the D8 state or another owner handles it: a fight's combat machine
    /// owns its own no-food stop, and a bank transfer is interrupted first.
    fn poison_stop_plan(
        &self,
        need: crate::survival::math::SurvivalNeed,
        tick: &NativeTick<'_>,
    ) -> Option<super::poison_stop::StopPlan> {
        let food = tick.cx.condition()?.food;
        if !super::poison_stop::stranded(need, &food)
            || self.survival_transfer_in_flight()
            || (self.step.is_some()
                && self
                    .current_step()
                    .is_some_and(|step| step.kind.as_ref() == "combat"))
        {
            return None;
        }
        let (here, here_inside, target_inside) = self.danger_sides(tick);
        let safe = self
            .valid_safe_tile(tick)
            .filter(|safe| Some(*safe) != here);
        Some(super::poison_stop::plan(here_inside, target_inside, safe))
    }

    fn apply_poison_stop(
        &mut self,
        plan: super::poison_stop::StopPlan,
        need: crate::survival::math::SurvivalNeed,
        tick: &mut NativeTick<'_>,
    ) {
        use super::poison_stop::StopPlan;
        match plan {
            StopPlan::KeepWalking => {
                self.survival_deferred = true;
                let step = self.running_step_arc();
                if self.poison_stop.walk_out(step) {
                    tick.output.log(
                        api::hostlog::Level::Warn,
                        "quester poison stop: poisoned at low HP with no food and no antipoison; the current walk leaves the danger area, stopping outside it",
                    );
                }
            }
            StopPlan::Park => self.begin_stand(need, None, None, tick),
            StopPlan::ParkInDanger(why) => self.begin_stand(need, Some(why), None, tick),
            StopPlan::Retreat(safe) => self.begin_retreat(safe, need, tick),
        }
    }

    fn running_step_arc(&self) -> Option<Arc<dyn super::compile::StepPlan>> {
        self.step
            .as_ref()
            .and(self.current_step())
            .map(|step| Arc::clone(&step.plan))
    }

    /// End host work and the server's queued movement: the stop's stand
    /// click follows (`poison_stop::StandStill`). The stop is reported only
    /// when the player is seen standing still.
    fn begin_stand(
        &mut self,
        need: crate::survival::math::SurvivalNeed,
        expect: Option<super::poison_stop::InDanger>,
        failure: Option<Arc<str>>,
        tick: &mut NativeTick<'_>,
    ) {
        let step = self.running_step_arc();
        self.poison_stop.begin_episode(step);
        self.cancel_prayer_clear_for_survival(tick);
        self.cancel_work_for_survival(tick, true);
        self.poison_stop.stand(need, expect, failure);
        self.dirty = true;
        self.send_stand_click(tick);
    }

    /// Send the next stand click, or stop unconfirmed when the episode's
    /// click budget is spent.
    fn send_stand_click(&mut self, tick: &mut NativeTick<'_>) {
        use super::poison_stop::{StandStill, Stopped, MAX_STAND_CLICKS};
        if self
            .poison_stop
            .standing_mut()
            .is_none_or(|standing| standing.handle.is_some())
        {
            return;
        }
        let here = tick.cx.snapshot().here().map(|here| here.value);
        if self.poison_stop.clicks() >= MAX_STAND_CLICKS {
            if let Some(standing) = self.poison_stop.end_standing() {
                self.park_for_survival(
                    standing.need,
                    Some(Stopped::unconfirmed(here, standing.failure.as_deref())),
                    tick,
                );
            }
            return;
        }
        // No tile: not in game. The click waits for the scene.
        let Some(here) = here else {
            return;
        };
        match tick.actions.begin::<StandStill>(here, &mut tick.cx) {
            Ok(handle) => {
                self.poison_stop.take_click();
                if let Some(standing) = self.poison_stop.standing_mut() {
                    standing.handle = Some(handle);
                }
                tick.output.log(
                    api::hostlog::Level::Info,
                    &format!(
                        "quester poison stop: stand click {}/{MAX_STAND_CLICKS} at {},{},{}",
                        self.poison_stop.clicks(),
                        here.x,
                        here.z,
                        here.level
                    ),
                );
            }
            // Another action is still live, or this tick's budget is spent.
            Err(
                ActionError::Busy
                | ActionError::Held
                | ActionError::Stale
                | ActionError::Cancelled
                | ActionError::BudgetExhausted,
            ) => {}
            Err(error) => {
                self.poison_stop.take_click();
                if let Some(standing) = self.poison_stop.standing_mut() {
                    standing.failure = Some(Arc::from(error.to_string()));
                }
            }
        }
    }

    /// Poll the stand-still, and watch a stop's tile: a tile change ends the
    /// stop's claim and the survival poll plans again.
    fn poll_poison_stand(&mut self, tick: &mut NativeTick<'_>) {
        if let Some(stood) = self.poison_stop.watched_tile() {
            let here = tick.cx.snapshot().here().map(|here| here.value);
            if let Some(here) = here.filter(|here| *here != stood) {
                tick.output.log(
                    api::hostlog::Level::Warn,
                    &format!(
                        "quester poison stop: the player moved from {},{},{} to {},{},{} after the stop; planning again",
                        stood.x, stood.z, stood.level, here.x, here.z, here.level
                    ),
                );
                self.survival.unpark(&tick.cx);
                self.poison_stop.replan();
                self.dirty = true;
            }
            return;
        }
        let result = {
            let Some(standing) = self.poison_stop.standing_mut() else {
                return;
            };
            match standing.handle.as_ref() {
                None => None,
                Some(handle) => match tick.actions.poll(handle, &mut tick.cx) {
                    Poll::Pending => return,
                    Poll::Ready(result) => Some(result),
                },
            }
        };
        match result {
            None => self.send_stand_click(tick),
            Some(Ok(tile)) => self.confirm_stand(tile, tick),
            Some(Err(error)) => {
                let detail = match error {
                    ActionError::Failed(detail) => detail,
                    other => Arc::from(other.to_string()),
                };
                tick.output.log(
                    api::hostlog::Level::Info,
                    &format!("quester poison stop: the stand-still was not seen ({detail})"),
                );
                if let Some(standing) = self.poison_stop.standing_mut() {
                    standing.handle = None;
                    standing.failure = Some(detail);
                }
                self.send_stand_click(tick);
            }
        }
    }

    /// The player stands still on `tile`. Judge that tile against the
    /// current zones before the stop claims safety.
    fn confirm_stand(&mut self, tile: api::WorldTile, tick: &mut NativeTick<'_>) {
        use super::poison_stop::{InDanger, Stopped};
        let inside = self.danger_contains(tick, tile);
        let Some(standing) = self.poison_stop.end_standing() else {
            return;
        };
        let stopped = match (inside, standing.expect) {
            (Some(false), _) => Stopped::new(Some(tile), None, None),
            (None, _) => Stopped::new(Some(tile), Some(InDanger::AreaUnknown), None),
            (Some(true), Some(why)) => {
                Stopped::new(Some(tile), Some(why), standing.failure.as_deref())
            }
            (Some(true), None) => {
                // The walk out or the stand click ended inside the area:
                // the survival poll plans again from this tile.
                tick.output.log(
                    api::hostlog::Level::Warn,
                    &format!(
                        "quester poison stop: the player stood still at {},{},{} inside the danger area; planning again",
                        tile.x, tile.z, tile.level
                    ),
                );
                self.dirty = true;
                return;
            }
        };
        self.park_for_survival(standing.need, Some(stopped), tick);
    }

    /// Walk back to the last safe tile of this danger area.
    fn begin_retreat(
        &mut self,
        safe: api::WorldTile,
        need: crate::survival::math::SurvivalNeed,
        tick: &mut NativeTick<'_>,
    ) {
        let step = self.running_step_arc();
        self.poison_stop.begin_episode(step);
        self.cancel_prayer_clear_for_survival(tick);
        self.cancel_work_for_survival(tick, true);
        self.poison_stop.start_retreat(safe, need);
        tick.output.log(
            api::hostlog::Level::Warn,
            &format!(
                "quester poison stop: poisoned at low HP with no food and no antipoison; walking out of the danger area to {},{},{}",
                safe.x, safe.z, safe.level
            ),
        );
        self.dirty = true;
        self.send_retreat_walk(tick);
    }

    /// Send the walk out from a fresh observation: the player may already
    /// be outside, and the target must still be this area's safe tile.
    fn send_retreat_walk(&mut self, tick: &mut NativeTick<'_>) {
        use super::poison_stop::InDanger;
        let (here, here_inside, _) = self.danger_sides(tick);
        let target = self
            .valid_safe_tile(tick)
            .filter(|safe| Some(*safe) != here);
        let expect = match (here_inside, target) {
            (Some(false), _) => Some(None),
            (_, None) => Some(Some(InDanger::NoSafeTile)),
            (_, Some(_)) => None,
        };
        if let Some(expect) = expect {
            if let Some(retreat) = self.poison_stop.end_retreat() {
                let expect = expect.map(|why| {
                    if retreat.failure.is_some() {
                        InDanger::WalkOutFailed
                    } else {
                        why
                    }
                });
                self.begin_stand(retreat.need, expect, retreat.failure, tick);
            }
            return;
        }
        let Some(target) = target else {
            return;
        };
        let cross: Box<[Arc<str>]> = {
            let (stage, walk) = self.danger_cross();
            let step = walk.map_or(&[][..], |(_, cross)| cross);
            stage.iter().chain(step).cloned().collect()
        };
        let mut request = super::families::reach::walk_request(target, 0, None, tick.cx.evidence());
        request.cross = cross;
        match tick
            .actions
            .begin::<crate::native::walk::Walk>(request, &mut tick.cx)
        {
            Ok(handle) => {
                if let Some(retreat) = self.poison_stop.retreat_mut() {
                    retreat.target = target;
                    retreat.handle = Some(handle);
                    retreat.retry.action_submitted();
                }
            }
            Err(
                ActionError::Busy
                | ActionError::Held
                | ActionError::Stale
                | ActionError::Cancelled
                | ActionError::BudgetExhausted,
            ) => {}
            Err(error) => {
                if let Some(retreat) = self.poison_stop.end_retreat() {
                    self.begin_stand(
                        retreat.need,
                        Some(InDanger::WalkOutFailed),
                        Some(Arc::from(error.to_string())),
                        tick,
                    );
                }
            }
        }
    }

    /// Poll the D8 walk out with the shared bounded walk recovery
    /// (`native::WalkRetryState`): a retryable failure walks again from a
    /// fresh observation on a later tick; the last failure stays in the
    /// stop reason.
    fn poll_poison_retreat(&mut self, tick: &mut NativeTick<'_>) {
        use super::poison_stop::InDanger;
        use crate::native::WalkEnd;
        let now = tick.cx.evidence().tick;
        let result = {
            let Some(retreat) = self.poison_stop.retreat_mut() else {
                return;
            };
            match retreat.handle.as_ref() {
                None if retreat.retry.waiting_for_next_tick(now) => return,
                None => None,
                Some(handle) => match tick.actions.poll(handle, &mut tick.cx) {
                    Poll::Pending => return,
                    Poll::Ready(result) => Some(result),
                },
            }
        };
        let Some(result) = result else {
            self.send_retreat_walk(tick);
            return;
        };
        let failure = match result {
            Ok(receipt) if receipt.end == WalkEnd::Arrived => None,
            Ok(receipt) if matches!(receipt.end, WalkEnd::UserInput | WalkEnd::Cancelled) => {
                self.poison_stop.replan();
                self.dirty = true;
                return;
            }
            Err(ActionError::UserInput | ActionError::Cancelled) => {
                // The operator took the walk over: the next survival poll
                // plans again.
                self.poison_stop.replan();
                self.dirty = true;
                return;
            }
            Ok(receipt) => {
                let detail = receipt.failure_detail_or_fallback();
                if let Some(retreat) = self.poison_stop.retreat_mut() {
                    retreat.handle = None;
                    if retreat.retry.observe_failure(&receipt, now) {
                        let attempt = retreat.retry.retry_attempt_number();
                        retreat.failure = Some(Arc::clone(&detail));
                        tick.output.log(
                            api::hostlog::Level::Info,
                            &format!(
                                "quester poison stop: the walk out failed ({detail}); attempt {attempt}/{}",
                                crate::native::QUEST_WALK_MAX_ATTEMPTS
                            ),
                        );
                        return;
                    }
                }
                Some(detail)
            }
            Err(error) => Some(Arc::from(error.to_string())),
        };
        let Some(retreat) = self.poison_stop.end_retreat() else {
            return;
        };
        match failure {
            // Arrival: the stand-still judges the tile the player stands on.
            None => self.begin_stand(retreat.need, None, retreat.failure, tick),
            Some(detail) => self.begin_stand(
                retreat.need,
                Some(InDanger::WalkOutFailed),
                Some(detail),
                tick,
            ),
        }
    }

    fn warn_undeclared_hazard(&mut self, tick: &mut NativeTick<'_>) {
        if self.selected_hazard.hazard.is_some()
            || self.selected_hazard.slot.is_none()
            || self.selected_hazard.handled
        {
            return;
        }
        let Some(hit) = self.survival.unattributed_hit(&tick.cx) else {
            return;
        };
        let Some(step) = self.current_step() else {
            return;
        };
        tick.output.log(
            api::hostlog::Level::Warn,
            &format!(
                "quester undeclared damage step={} hit={hit} hp={}",
                step.id.0,
                tick.cx.condition().map_or(0, |condition| condition.hp)
            ),
        );
        self.selected_hazard.handled = true;
    }

    fn log_hazard_park_bound(&self, cause: &'static str, tick: &mut NativeTick<'_>) {
        let Some(hazard) = self.selected_hazard.hazard else {
            return;
        };
        if !matches!(
            self.survival.parked(),
            Some(crate::survival::math::SurvivalNeed::Food { .. })
        ) || !self.survival.quiet_hazard_recovery(&tick.cx)
        {
            return;
        }
        let Some(condition) = tick.cx.condition().filter(|condition| condition.hp_known) else {
            return;
        };
        let hp = i32::from(condition.hp);
        let Some(release_hp) = hazard.release_hitpoints(hp, i32::from(condition.hp_max), 0) else {
            return;
        };
        let Some(step) = self.current_step() else {
            return;
        };
        // login.rs2:38 installs health_regen at 100 ticks. stat.rs2:59-60
        // heals one point. The final tick lets the poll observe the release.
        let bound_ticks = (release_hp - hp) * 100 + 1;
        tick.output.log(
            api::hostlog::Level::Info,
            &format!(
                "quester hazard park step={} cause={cause} anchor_tick={} hp={hp} release_hp={release_hp} bound_ticks={bound_ticks}",
                step.id.0,
                tick.cx.evidence().tick
            ),
        );
    }

    fn reconcile_park_page(&mut self, tick: &mut NativeTick<'_>) {
        if self.survival.parked().is_none() || self.parked {
            return;
        }
        if let Some(condition) = tick.cx.condition().filter(|condition| condition.hp_known) {
            let hp = i32::from(condition.hp);
            if hp < self.park_bound_hp {
                self.park_bound_hp = hp;
                self.log_hazard_park_bound("hit", tick);
            }
        }
        let close = OneOpArgs::close_modal_if_open(tick.cx.snapshot());
        let page_open = close.is_some();
        if !page_open && self.park_page_seen {
            self.log_hazard_park_bound("close", tick);
        }
        if let Some(close) = close {
            self.park_page_ticks = self.park_page_ticks.saturating_add(1);
            if self.park_page_ticks > PARK_PAGE_LIMIT {
                self.parked = true;
                self.record_failure(ActionError::Blocked(Arc::from(
                    "survival park: the page did not close within 24 parked ticks",
                )));
                self.dirty = true;
            } else if self.survival_action.is_none() {
                self.begin_survival_click(close, tick);
            }
        }
        self.park_page_seen = page_open;
    }

    /// Poll the survival op. Returns true while it stays live, or when it
    /// failed and parked the runner, so the caller ends this tick. An op that
    /// settles or is not applied in this poll returns false: the survival
    /// poll after it decides this tick's next click or hold, and ordinary work
    /// takes the tick when survival wants nothing more.
    fn poll_survival_action(&mut self, tick: &mut NativeTick<'_>) -> bool {
        let Some(handle) = self.survival_action.as_ref() else {
            return false;
        };
        let trace = api::hostlog::enabled(api::hostlog::Category::ScriptTrace)
            .then(|| {
                let ((kind, deadline), snapshot) = handle
                    .inspect(OneOp::trace_state)
                    .zip(tick.frame().snapshot())?;
                Some((kind, deadline, snapshot.gens().player_info))
            })
            .flatten();
        let result = tick.actions.poll(handle, &mut tick.cx);
        if let (Some((kind, deadline, player_info)), Poll::Ready(result)) = (trace, &result) {
            api::host_log!(
                api::hostlog::Category::ScriptTrace,
                api::hostlog::Level::Debug,
                "quester survival op event=end tick={} kind={kind:?} applied={} deadline={deadline} player_info={}",
                tick.cx.evidence().tick,
                matches!(result, Ok(true)),
                player_info
            );
        }
        let applied = match result {
            Poll::Pending => {
                self.publish(tick.output);
                return true;
            }
            Poll::Ready(Ok(settled)) => settled,
            Poll::Ready(Err(
                ActionError::Busy
                | ActionError::Held
                | ActionError::Stale
                | ActionError::Cancelled
                | ActionError::BudgetExhausted,
            )) => false,
            Poll::Ready(Err(error)) => {
                self.survival.record_settled(false, &tick.cx);
                self.survival_action = None;
                self.parked = true;
                self.record_failure(error);
                self.dirty = true;
                self.publish(tick.output);
                return true;
            }
        };
        // Anchor the click's delays on the frame that showed its effect
        // (`SurvivalStep::record_settled`).
        self.survival.record_settled(applied, &tick.cx);
        self.survival_action = None;
        self.survival_deferred = true;
        self.dirty = true;
        self.publish(tick.output);
        false
    }

    fn finish_survival_transfer(&mut self, tick: &mut NativeTick<'_>) -> bool {
        if !self.survival_interrupting || self.survival_transfer_in_flight() {
            return false;
        }
        self.survival_interrupting = false;
        if self.step.is_some() {
            self.cancel_step_for_survival(tick);
        } else if self.provisioner.has_run() {
            self.cancel_provisioner_for_survival();
            self.cancel_detached_work_for_survival(tick);
        }
        self.survival_deferred = true;
        true
    }

    fn cancel_step(&mut self, tick: &mut NativeTick<'_>) {
        self.capture_prayer_cleanup();
        if let Some(mut step) = self.step.take() {
            step.cancel(tick.actions);
        }
        self.provisioner.cancel();
        self.clear_prayers = None;
        self.last_outcome = None;
        self.journal = None;
        self.journal_drain = None;
        self.custom_reader = None;
        self.custom_read_after = None;
        self.pair_admission = None;
        self.pair_begin_since = None;
        self.gang_reader.cancel();
        self.advances = false;
        self.attempts = 0;
        self.combat_interrupts = None;
        self.step_attempts = 0;
        self.attempt_step = None;
        self.relocations = 0;
        self.last_attempt_receipt = None;
        self.settling = false;
        self.settle_deadline = Duration::ZERO;
        if self.waiting.take().is_some() {
            self.dirty = true;
        }
        self.clear_last_error();
    }

    /// The guardian hold teleported the player, which clears the player's
    /// interaction and moves them off the tile the step planned from: drop the
    /// step handle and its native owners, and read the journal again. Progress
    /// and the ordered cursor stay, so selection resumes at the same step and
    /// its own `skip_if`. A step that had already finished (`settling`) keeps
    /// `settling`, `last_outcome`, `advances` and `settle_deadline`, so it goes
    /// on from its own settle predicate, not from cursor 0. Partner work
    /// pending keeps the step: the pair's protocol owns it.
    fn drop_step_for_teleport(&mut self) {
        if self.pair_work_pending() {
            api::host_log!(
                api::hostlog::Category::ScriptLifecycle,
                api::hostlog::Level::Info,
                "quester {}: the player was teleported during a guardian hold; partner work is pending, so the step stays (cursor {})",
                self.path.id.0,
                self.cursor
            );
            return;
        }
        api::host_log!(
            api::hostlog::Category::ScriptLifecycle,
            api::hostlog::Level::Info,
            "quester {}: the player was teleported during a guardian hold; dropping the in-flight step, keeping progress and cursor {} (settling: {})",
            self.path.id.0,
            self.cursor,
            self.settling
        );
        self.drop_in_flight_step();
    }

    /// Drop the step handle and everything that belongs to the position it
    /// planned from, and read progress again, so selection picks the step
    /// from what the player now has and where it now stands. Shared by the
    /// hold teleport ([`Self::drop_step_for_teleport`]) and a server
    /// relocation during a walk ([`Self::step_relocated`]).
    fn drop_in_flight_step(&mut self) {
        let settling = self.settling;
        self.pair_admission = None;
        self.pair_admission_since = None;
        // Dropping these guards revokes their native owners before the host can dispatch them.
        self.capture_prayer_cleanup();
        self.step = None;
        self.provisioner.cancel();
        self.clear_prayers = None;
        self.journal = None;
        self.journal_drain = None;
        self.needs_read = true;
        self.last_combat = None;
        self.attempts = 0;
        if !settling {
            self.last_outcome = None;
            self.advances = false;
            self.settle_deadline = Duration::ZERO;
        }
        self.unreadable_since = None;
        self.journal_attempts = 0;
        self.journal_drains = 0;
        self.journal_drain_since = None;
        self.journal_retry_pending = false;
        self.journal_quiet_since = None;
        self.selection_since = None;
        self.waiting = None;
        self.dirty = true;
    }

    /// Check a proven next hazard without selecting or beginning its step.
    /// Regular upkeep already handled current threats. A future supply need
    /// can still reach preparation; an available bite takes priority over it.
    fn upkeep_before_provision(&mut self, tick: &mut NativeTick<'_>) -> Option<ScriptFlow> {
        let pred = PredicateContext {
            cx: &tick.cx,
            pairs: tick.pairs,
            quests: &self.quests,
            progress: self
                .progress
                .as_deref()
                .map(std::slice::from_ref)
                .unwrap_or(&[]),
            required_after: tick.cx.evidence(),
            chat_since: super::families::reach::last_chat_seq(&tick.cx),
            outcome: self.last_combat.as_ref().or(self.last_outcome.as_ref()),
        };
        let SelectionDecision::Selected(selected) =
            select(&self.path, self.seq_index, self.cursor, &pred)
        else {
            return None;
        };
        let hazard = selected.step.hazard?;
        let hp_max = tick
            .cx
            .snapshot()
            .stats()?
            .value
            .iter()
            .find(|stat| stat.index == 3)?
            .base;
        let max = hazard.max_damage(hp_max, hp_max);
        if crate::combat::select::lines(Some(max), hp_max).eat >= hp_max {
            // Actual selection owns the impossible-hazard stop, not a bite.
            return None;
        }
        let before = self.survival.report();
        let want = self.survival.want(
            &tick.cx,
            crate::survival::step::Upkeep {
                eat_floor: 0,
                hazard: Some(hazard),
            },
        );
        if self.survival.report() != before {
            self.dirty = true;
        }
        if !matches!(
            want,
            crate::survival::step::SurvivalWant::Click(_)
                | crate::survival::step::SurvivalWant::Hold
        ) {
            return None;
        }
        self.apply_survival_want(want, tick);
        if self.survival_interrupting {
            // The transfer keeps its owner until the provisioner drains it.
            return None;
        }
        self.publish(tick.output);
        Some(ScriptFlow::Continue)
    }

    /// The server moved the player while this step's walk or approach was in
    /// flight ([`ActionError::Relocated`]). The step's goal belonged to the
    /// old position, so it is neither retried toward that goal nor failed as
    /// unreachable: the step handle is dropped and progress is read again, and
    /// selection starts from the top (a prelude step, such as the Monkey
    /// Madness jail escape, comes before the interrupted step; an `Ordered`
    /// sequence keeps its cursor, as a survival interruption does). Each
    /// relocation counts in one streak that only a settled main step clears,
    /// against the moved step's `max_attempts`, or
    /// [`UNBUDGETED_STEP_FAILURES`] when it declares none, so a server that
    /// keeps moving the player, also between two steps, ends the run with its
    /// reason.
    fn step_relocated(
        &mut self,
        relocation: Arc<crate::native::WalkRelocation>,
        tick: &mut NativeTick<'_>,
    ) -> ScriptFlow {
        let root_step = if self.in_prelude {
            self.path.prelude.get(self.step_index)
        } else {
            self.path
                .sequences
                .get(self.seq_index)
                .and_then(|sequence| sequence.steps.get(self.step_index))
        };
        if let Some(step) = root_step {
            let stage = self
                .stage
                .as_ref()
                .map_or("unknown", |stage| stage.0.as_ref());
            trace_root_event(
                &mut self.trace,
                tick.output,
                api::hostlog::Level::Warn,
                self.path.id.0.as_ref(),
                stage,
                step,
                format_args!("failed: relocated: {relocation}"),
            );
        }
        self.capture_prayer_cleanup();
        self.capture_failed_acquisition_child();
        self.record_failure(ActionError::Relocated(relocation));
        let count = self.count_relocation();
        let (limit, stop) = match self.current_attempt_budget() {
            Some(budget) => (budget.max_attempts, Some(budget.stop)),
            None => (u32::from(UNBUDGETED_STEP_FAILURES), None),
        };
        if count >= limit {
            self.step = None;
            self.last_outcome = None;
            self.prayer_cleanup_pending = !self.prayer_cleanup_owned.is_empty();
            self.park_at_relocation_limit(count, stop);
            self.update_wait();
            self.publish(tick.output);
            return ScriptFlow::Blocked(self.blocked_failure());
        }
        api::host_log!(
            api::hostlog::Category::ScriptLifecycle,
            api::hostlog::Level::Info,
            "quester {}: the server moved the player during a walk; relocation {count} of {limit} for this step, dropping it and selecting again from progress (cursor {})",
            self.path.id.0,
            self.cursor
        );
        self.drop_in_flight_step();
        self.prayer_cleanup_pending = !self.prayer_cleanup_owned.is_empty();
        self.on_step_boundary(tick);
        self.update_wait();
        self.publish(tick.output);
        ScriptFlow::Continue
    }

    /// Count one server relocation in the run's streak.
    fn count_relocation(&mut self) -> u32 {
        self.relocations = self.relocations.saturating_add(1);
        u32::from(self.relocations)
    }

    fn park_at_relocation_limit(&mut self, count: u32, stop: Option<Arc<str>>) {
        let Some((sequence_index, step_index, in_prelude, step_id)) =
            self.current_step().map(|step| {
                (
                    self.seq_index,
                    self.step_index,
                    self.in_prelude,
                    Arc::clone(&step.id.0),
                )
            })
        else {
            return;
        };
        let reason = self
            .last_error
            .as_deref()
            .map(Arc::<str>::from)
            .unwrap_or_else(|| Arc::from("the server moved the player"));
        self.parked_step = Some(ParkedStep {
            sequence_index,
            step_index,
            in_prelude,
            id: Arc::clone(&step_id),
        });
        self.parked = true;
        self.last_error = Some(Arc::from(match stop {
            Some(stop) => {
                format!("{stop}: step {step_id} stopped after {count} server relocations: {reason}")
            }
            None => format!("step {step_id} stopped after {count} server relocations: {reason}"),
        }));
        self.dirty = true;
    }

    /// Moves the Quester to sequence `seq_index`, or to its prelude. Every
    /// change of the active sequence or prelude goes through here, so a
    /// change starts a new NPC-pin scope before any step of the new scope can
    /// begin or read the pin. Staying in the same sequence keeps the scope:
    /// the repeated clicks of one loop keep their NPC.
    fn move_scope(&mut self, tick: &mut NativeTick<'_>, seq_index: usize, in_prelude: bool) {
        let changed = seq_index != self.seq_index || in_prelude != self.in_prelude;
        self.seq_index = seq_index;
        self.in_prelude = in_prelude;
        if changed {
            self.new_npc_scope(tick);
        }
    }

    /// Starts a new NPC-pin scope ([`super::npc_pin`]): the next generation,
    /// published to this frame, and the pin cleared. The only writer of
    /// `npc_scope`. Called at every sequence or prelude change
    /// ([`Self::move_scope`]), at a relog, and when a queued Path starts.
    fn new_npc_scope(&mut self, tick: &mut NativeTick<'_>) {
        self.npc_scope = self.npc_scope.next();
        tick.cx.quester_npc_scope = self.npc_scope;
        tick.cx.retained().quester().npc_pin.clear();
    }

    fn current_step(&self) -> Option<&CompiledStep> {
        if self.in_prelude {
            self.path.prelude.get(self.step_index)
        } else {
            self.path
                .sequences
                .get(self.seq_index)?
                .steps
                .get(self.step_index)
        }
    }

    fn scope_stage_cross(&self, tick: &mut NativeTick<'_>) {
        static EMPTY: std::sync::LazyLock<Arc<[Arc<str>]>> =
            std::sync::LazyLock::new(|| Arc::from([]));
        let cross = self
            .stage
            .as_ref()
            .and_then(|stage| sequence_for_stage(&self.path, &stage.0))
            .map_or(&*EMPTY, |index| &self.path.sequences[index].cross);
        tick.cx.stage_cross = Some(Arc::clone(cross));
        tick.cx.stage_progress = self
            .progress
            .as_ref()
            .filter(|progress| {
                !self.needs_read
                    && matches!(&progress.stage, Knowledge::Known(stage) if self.stage.as_ref() == Some(stage))
            })
            .cloned();
    }

    /// Re-targets the sequence after a settle outcome. The ordered cursor moves
    /// past a settled sequence step, holds on a failed one, and starts over
    /// when the stage now names another sequence.
    fn retarget_after_settle(&mut self, tick: &mut NativeTick<'_>, settled: bool) {
        let Some(stage) = self.stage.as_ref() else {
            return;
        };
        let sequence = sequence_for_stage(&self.path, &stage.0).unwrap_or(self.seq_index);
        if sequence != self.seq_index {
            self.cursor = 0;
        } else if settled && !self.in_prelude {
            self.cursor = self.step_index + 1;
        }
        self.move_scope(tick, sequence, self.in_prelude);
        self.step_index = 0;
    }

    fn wait_for_read(&mut self, tick: &NativeTick<'_>, reason: &'static str) -> bool {
        let since = self.unreadable_since.get_or_insert(tick.cx.active_now());
        if tick.cx.active_now().saturating_sub(*since) >= Duration::from_secs(8) {
            self.unreadable_reads += 1;
            *since = tick.cx.active_now();
            if self.unreadable_reads >= 2 {
                self.parked = true;
                self.park_reason = reason;
                self.clear_last_error();
                self.dirty = true;
            }
        }
        false
    }

    fn wait_for_journal_read(&mut self, tick: &NativeTick<'_>, reason: &'static str) -> bool {
        let waiting = self.wait_for_read(tick, reason);
        if self.parked {
            if let Some(modal) = tick.cx.snapshot().main_modal().filter(|modal| {
                modal.value.root != ROOT_289
                    && (modal.value.root != -1 || !modal.value.texts.is_empty())
            }) {
                self.set_last_error(
                    QuesterFailureKind::Other,
                    Arc::from(format!(
                        "journal blocked by modal root {}{}",
                        modal.value.root,
                        modal
                            .value
                            .texts
                            .iter()
                            .find(|text| !text.is_empty())
                            .map(|text| format!(" ({text})"))
                            .unwrap_or_default()
                    )),
                );
            } else if let Some(chat) = tick.cx.snapshot().chat_modal() {
                if chat.value.root != -1 || !chat.value.texts.is_empty() {
                    self.set_last_error(
                        QuesterFailureKind::Other,
                        Arc::from(format!(
                            "journal blocked by modal root {}{}",
                            chat.value.root,
                            chat.value
                                .texts
                                .iter()
                                .find(|text| !text.is_empty())
                                .map(|text| format!(" ({text})"))
                                .unwrap_or_default()
                        )),
                    );
                }
            }
        }
        waiting
    }

    /// `limit` is the Blocked message once the per-read cap is spent; it names
    /// the cap and the same transient cause as `reason`.
    fn retry_journal_read(
        &mut self,
        tick: &NativeTick<'_>,
        reason: &'static str,
        limit: &'static str,
    ) -> bool {
        self.journal_retry_pending = true;
        self.journal_quiet_since = None;
        if self.journal_attempts >= JOURNAL_READ_ATTEMPTS {
            self.parked = true;
            self.park_reason = "journal read retry limit reached";
            self.set_last_error(QuesterFailureKind::Other, Arc::from(limit));
            return false;
        }
        self.wait_for_read(tick, reason)
    }

    /// Journal `begin` is Busy on a chat continue page (`chat_page_open`).
    /// While a step or provisioning run is live, that page is its dialogue's
    /// and the latched-continue Busy rule holds: the owner advances it. With
    /// no live owner (a zone trigger's player chat, or the tail of a finished
    /// step's conversation) nothing else will click it, so the read drains it
    /// with the shared continuation driver, Chat continue clicks only (a menu
    /// fails strict; a Main scroll, book or modal the page opens ends the
    /// drain untouched), and retries. A read spends at most `JOURNAL_CONTINUE_DRAINS`
    /// drains within `JOURNAL_DRAIN_WINDOW`; a page that keeps reopening then
    /// parks with its root and text. `None`: not drainable, so the caller waits.
    fn drain_unowned_continue(&mut self, tick: &mut NativeTick<'_>) -> Option<bool> {
        if self.step.is_some() || self.provisioner.run_live() {
            return None;
        }
        let main_closed = tick
            .cx
            .snapshot()
            .main_modal()
            .is_some_and(|modal| modal.value.root == -1 && modal.value.texts.is_empty());
        let continue_open = tick
            .cx
            .snapshot()
            .chat_modal()
            .is_some_and(|chat| chat.value.continue_component_id >= 0);
        if !main_closed || !continue_open {
            return None;
        }
        if self.journal_drains >= JOURNAL_CONTINUE_DRAINS {
            self.park_on_reopening_continue(
                tick,
                format_args!("the chat continue reopened after {JOURNAL_CONTINUE_DRAINS} drains"),
            );
            return Some(false);
        }
        let args = DialogueArgs {
            target: DialogueTarget::Continuation,
            options: DialogueOptions::chat_continue_only(),
        };
        match tick.actions.begin::<Dialogue>(args, &mut tick.cx) {
            Ok(handle) => {
                let page = chat_page_label(tick);
                self.trace.record(
                    tick.output,
                    api::hostlog::Level::Info,
                    format_args!(
                        "quester {}: journal read drains an unowned chat continue ({page})",
                        self.path.id.0
                    ),
                );
                self.journal_drain = Some(Box::new(handle));
                self.journal_drains += 1;
                self.journal_drain_since.get_or_insert(tick.cx.active_now());
                self.journal_quiet_since = None;
                self.dirty = true;
                // Never a completed read: the read retries once the page is gone.
                self.poll_journal_drain(tick);
                Some(false)
            }
            Err(ActionError::Busy | ActionError::Held | ActionError::BudgetExhausted) => None,
            Err(error) => {
                self.record_failure(error);
                self.parked = true;
                Some(false)
            }
        }
    }

    /// Polls the continue drain. `true` while it runs or after it parked the
    /// read; `false` once it is gone, so the read retries on this tick.
    fn poll_journal_drain(&mut self, tick: &mut NativeTick<'_>) -> bool {
        let Some(handle) = self.journal_drain.as_deref() else {
            return false;
        };
        if self
            .journal_drain_since
            .is_some_and(|since| tick.cx.active_now().saturating_sub(since) >= JOURNAL_DRAIN_WINDOW)
        {
            // Dropping the handle revokes the driver before it clicks again.
            self.journal_drain = None;
            self.park_on_reopening_continue(
                tick,
                format_args!(
                    "the chat continue kept reopening for {} s",
                    JOURNAL_DRAIN_WINDOW.as_secs()
                ),
            );
            return true;
        }
        let result = match tick.actions.poll(handle, &mut tick.cx) {
            Poll::Pending => return true,
            Poll::Ready(result) => result,
        };
        self.journal_drain = None;
        self.dirty = true;
        match result {
            // A failed or interrupted drain spent its budget; the retried
            // read drains again or parks on the cap.
            Ok(_)
            | Err(
                ActionError::Busy
                | ActionError::Held
                | ActionError::BudgetExhausted
                | ActionError::Stale
                | ActionError::Cancelled
                | ActionError::CombatInterrupted,
            ) => false,
            Err(error) => {
                self.parked = true;
                self.park_reason = "journal blocked by an unowned chat page";
                let page = chat_page_label(tick);
                self.set_last_error(
                    QuesterFailureKind::Other,
                    Arc::from(format!(
                        "journal blocked by {page}: {}",
                        trace_error_reason(&error)
                    )),
                );
                true
            }
        }
    }

    fn park_on_reopening_continue(&mut self, tick: &NativeTick<'_>, cause: fmt::Arguments<'_>) {
        self.parked = true;
        self.park_reason = "journal blocked by a reopening chat continue";
        let page = chat_page_label(tick);
        self.set_last_error(
            QuesterFailureKind::Other,
            Arc::from(format!("journal blocked by {page}: {cause}")),
        );
    }

    fn read_stage(&mut self, tick: &mut NativeTick<'_>, retarget: bool) -> bool {
        if self.path.progress_reader.is_some() {
            return self.read_custom_stage(tick, retarget);
        }
        if self.journal.is_some()
            && tick.cx.revision() == api::selected::ClientRevision::R377
            && self.selected.revision() == 377
            && quest_colour(&self.path, &self.quests, tick.cx.snapshot())
                == Some(QuestListStatus::Complete)
        {
            // Queued 377 completion can overtake a stage-journal click.
            // Drop revokes that obsolete read and its quiet lease without
            // closing the scroll; the normal colour resolver owns completion.
            self.journal = None;
        }
        if self.poll_journal_drain(tick) {
            return false;
        }
        let progress = if let Some(handle) = self.journal.as_ref() {
            match tick.actions.poll(handle, &mut tick.cx) {
                Poll::Pending => return false,
                Poll::Ready(Err(error)) => {
                    self.journal = None;
                    match error {
                        ActionError::Busy | ActionError::Held | ActionError::BudgetExhausted => {
                            return self.retry_journal_read(
                                tick,
                                "journal remained busy during read",
                                JOURNAL_RETRY_LIMIT_BUSY,
                            );
                        }
                        ActionError::Failed(reason)
                            if reason.as_ref() == "journal ownership lost before close"
                                || reason.as_ref() == "journal ownership lost while closing" =>
                        {
                            return self.retry_journal_read(
                                tick,
                                "journal ownership repeatedly lost",
                                JOURNAL_RETRY_LIMIT_OWNERSHIP_LOST,
                            );
                        }
                        ActionError::Failed(reason)
                            if reason.as_ref() == "journal modal timeout" =>
                        {
                            return self.retry_journal_read(
                                tick,
                                "journal modal repeatedly timed out",
                                JOURNAL_RETRY_LIMIT_MODAL_TIMEOUT,
                            );
                        }
                        error => {
                            self.record_failure(error);
                            self.parked = true;
                        }
                    }
                    return false;
                }
                Poll::Ready(Ok(read)) => {
                    self.journal = None;
                    if super::pair::PairQuest::from_path(self.path.id.0.as_ref())
                        == Some(super::pair::PairQuest::Arrav)
                    {
                        if let Some(port) = tick.pairs {
                            if let Err(error) = port.observe_gang(&read) {
                                self.record_failure(error.action());
                                self.parked = true;
                                return false;
                            }
                        }
                    }
                    let mut progress = resolve_journal(&self.path, &read, self.progress.as_deref());
                    super::progress::record_stage_bound(&self.path, &self.quests, &mut progress);
                    self.journal_text = Some(Arc::from(
                        read.lines
                            .iter()
                            .map(AsRef::as_ref)
                            .collect::<Vec<&str>>()
                            .join("\n"),
                    ));
                    self.last_read = Some(Arc::new(read));
                    progress
                }
            }
        } else {
            let Some(colour) = quest_colour(&self.path, &self.quests, tick.cx.snapshot()) else {
                return self.wait_for_read(tick, "quest colour unavailable or unknown stage");
            };
            if colour == QuestListStatus::Unknown {
                return self.wait_for_read(tick, "quest colour unavailable or unknown stage");
            }
            if colour == QuestListStatus::InProgress && !self.path.progress.rules.is_empty() {
                // Only roots declared by this compiled Path may be closed before its journal read.
                let modal_close = &self.path.modal_close;
                if tick.cx.snapshot().main_modal().is_some_and(|modal| {
                    let foreign = modal.value.root != ROOT_289
                        && (modal.value.root != -1 || !modal.value.texts.is_empty());
                    foreign && !modal_close.allows(modal.value.root)
                }) {
                    return self
                        .wait_for_journal_read(tick, "journal blocked by an occupied modal");
                }
                if self.journal_retry_pending {
                    let closed = tick.cx.snapshot().main_modal().is_some_and(|modal| {
                        modal.value.root == -1 && modal.value.texts.is_empty()
                    }) && tick.cx.snapshot().chat_modal().is_some_and(|modal| {
                        modal.value.root == -1 && modal.value.texts.is_empty()
                    });
                    if !closed {
                        self.journal_quiet_since = None;
                        if let Some(read) = self.drain_unowned_continue(tick) {
                            return read;
                        }
                        return self
                            .wait_for_journal_read(tick, "journal retry quiet period unavailable");
                    }
                    let current_tick = tick.cx.evidence().tick;
                    // The +1 encoding reserves zero for "not started"; 32-bit
                    // game ticks cover about 81 years at the engine's tick rate,
                    // and a saturated stamp only shortens that quiet wait.
                    let since = self.journal_quiet_since.get_or_insert_with(|| {
                        let stamp =
                            u32::try_from(current_tick.saturating_add(1)).unwrap_or(u32::MAX);
                        NonZeroU32::new(stamp).unwrap_or(NonZeroU32::MIN)
                    });
                    if current_tick.saturating_sub(u64::from(since.get().saturating_sub(1)))
                        < JOURNAL_RETRY_QUIET_TICKS
                    {
                        return self
                            .wait_for_journal_read(tick, "journal retry quiet period unavailable");
                    }
                }
                let args = JournalRequest {
                    quest: self.path.id.clone(),
                    facts: Arc::clone(&self.quests),
                    modal_close: self.path.modal_close.clone(),
                };
                match tick.actions.begin::<JournalMachine>(args, &mut tick.cx) {
                    Ok(handle) => {
                        self.journal = Some(handle);
                        self.journal_attempts += 1;
                        self.journal_retry_pending = false;
                        self.journal_quiet_since = None;
                        self.journal_opened = true;
                        self.dirty = true;
                        // The quest-row click goes out on the begin tick
                        // (TICK-FIX #6, E-Q5); the reentry polls the handle.
                        if tick.cx.may_continue_this_tick() {
                            return self.read_stage(tick, retarget);
                        }
                    }
                    Err(ActionError::Busy | ActionError::Held | ActionError::BudgetExhausted) => {
                        if let Some(read) = self.drain_unowned_continue(tick) {
                            return read;
                        }
                        return self
                            .wait_for_journal_read(tick, "journal blocked by an occupied modal");
                    }
                    Err(error) => {
                        self.record_failure(error);
                        self.parked = true;
                    }
                }
                return false;
            }
            resolve_colour(&self.path, colour, tick.cx.evidence())
        };
        self.adopt_progress(tick, Arc::new(progress), retarget)
    }

    fn adopt_progress(
        &mut self,
        tick: &mut NativeTick<'_>,
        progress: Arc<QuestProgress>,
        retarget: bool,
    ) -> bool {
        let stage = match &progress.stage {
            Knowledge::Known(stage) => Some(stage.clone()),
            Knowledge::Unknown(_) | Knowledge::Partial { .. } => None,
        };
        self.journal_attempts = 0;
        self.journal_drains = 0;
        self.journal_drain_since = None;
        self.journal_retry_pending = false;
        self.journal_quiet_since = None;
        let mut resume_interrupted = false;
        if self.progress.is_none() {
            // Progress is dropped on every restart (Start, Resume, session
            // change, run key change, death), never by a random event, so the
            // first adoption after a drop replays an ordered sequence from its first step.
            // The reset precedes storing the read: an Unknown or Partial first
            // read must not spend it, or the Known read that follows would
            // resume at the stale cursor.
            //
            // A survival interruption also drops progress, but it is not a
            // restart: the step it cancelled resumes, so the cursor stays at
            // that step (a stage change below still ends the resume).
            resume_interrupted = std::mem::take(&mut self.survival_resume);
            if !resume_interrupted {
                self.cursor = 0;
            }
        }
        self.progress = Some(progress);
        self.dirty = true;
        let sequence = stage
            .as_ref()
            .and_then(|stage| sequence_for_stage(&self.path, &stage.0));
        let Some((stage, sequence)) = stage.zip(sequence) else {
            self.stage = None;
            if self.last_read.is_some() {
                self.parked = true;
                self.park_reason = "no journal rule matched or stage has no sequence";
                self.clear_last_error();
                return false;
            }
            return self.wait_for_read(tick, "quest colour unavailable or unknown stage");
        };
        self.unreadable_since = None;
        self.unreadable_reads = 0;
        self.selection_since = None;
        if self.stage.as_ref() != Some(&stage) {
            // A survival interruption resumes the step only while the stage
            // is the one it interrupted; a changed stage selects from
            // progress, as a restart does.
            if resume_interrupted {
                self.cursor = 0;
            }
            let previous = self
                .stage
                .as_ref()
                .map_or("unknown", |previous| previous.0.as_ref());
            // Each stage keeps its own trace budget, sized from its compiled
            // steps and the recipe steps its acquire steps run, so a long
            // quest logs every later step line too.
            self.trace
                .begin_stage(tick.output, self.path.sequences[sequence].trace_units);
            self.trace.record(
                tick.output,
                api::hostlog::Level::Info,
                format_args!("quester {}: stage {previous} → {}", self.path.id.0, stage.0),
            );
            self.stage = Some(stage);
            self.empty_reads = 0;
        }
        if retarget {
            // A same-stage re-read keeps the cursor; another sequence starts
            // at its top.
            if self.seq_index != sequence {
                self.cursor = 0;
            }
            self.move_scope(tick, sequence, false);
            self.step_index = 0;
        } else {
            // Journal latency does not spend the family's post-read settle
            // window; its stage predicate only sees the newly acquired proof.
            self.settle_deadline = tick.cx.active_now()
                + self
                    .current_step()
                    .map(|step| step.plan.settle_timeout())
                    .unwrap_or_default();
        }
        self.needs_read = false;
        self.read_requested = false;
        true
    }

    fn valid_progress(
        &self,
        tick: &NativeTick<'_>,
        progress: &QuestProgress,
        after: api::quest_progress::EvidenceStamp,
    ) -> bool {
        progress.quest == self.path.id
            && progress.binding == self.path.progress.binding
            && progress.role == self.path.role
            && progress.evidence.meets(after)
            && progress.evidence != after
            && tick.cx.evidence().meets(progress.evidence)
            && match &progress.stage {
                Knowledge::Known(stage) => {
                    self.path.progress.stage_keys.contains(stage)
                        && (progress.complete != Truth::True
                            || stage == &self.path.progress.colour_complete)
                }
                Knowledge::Unknown(_) | Knowledge::Partial { .. } => {
                    progress.complete != Truth::True
                }
            }
            && progress.flags.iter().all(|flag| {
                self.path
                    .progress
                    .flags
                    .iter()
                    .any(|rule| rule.flag == flag.flag)
            })
    }

    fn read_custom_stage(&mut self, tick: &mut NativeTick<'_>, retarget: bool) -> bool {
        if self.custom_reader.is_none() {
            let result = {
                let after = tick.cx.evidence();
                let mut cx = StepContext {
                    tick,
                    quests: &self.quests,
                    progress: self.progress_slice(),
                    required_after: after,
                    banks: &self.banks,
                    choices: &self.choices,
                };
                self.path
                    .progress_reader
                    .as_ref()
                    .expect("custom stage dispatch requires a progress reader")
                    .plan
                    .begin(&mut cx)
            };
            match result {
                Ok(reader) => {
                    self.custom_reader = Some(reader);
                    self.custom_read_after = Some(tick.cx.evidence());
                }
                Err(ActionError::Busy | ActionError::Held | ActionError::BudgetExhausted) => {
                    return false
                }
                Err(error) => {
                    self.record_failure(error);
                    self.parked = true;
                    return false;
                }
            }
        }
        let mut reader = self
            .custom_reader
            .take()
            .expect("custom reader begins before polling");
        let result = {
            let after = self
                .custom_read_after
                .expect("custom reader has a captured evidence watermark");
            let mut cx = StepContext {
                tick,
                quests: &self.quests,
                progress: self.progress_slice(),
                required_after: after,
                banks: &self.banks,
                choices: &self.choices,
            };
            reader.poll(&mut cx)
        };
        match result {
            Poll::Pending => {
                self.custom_reader = Some(reader);
                false
            }
            Poll::Ready(Err(error)) => {
                self.record_failure(error);
                self.parked = true;
                false
            }
            Poll::Ready(Ok(outcome)) => {
                let after = self
                    .custom_read_after
                    .take()
                    .expect("completed custom reader has a captured evidence watermark");
                let Some(progress) = outcome.progress else {
                    self.record_failure(ActionError::Blocked(Arc::from(
                        "progress reader returned no owned progress",
                    )));
                    self.parked = true;
                    return false;
                };
                if outcome.evidence != progress.evidence
                    || !self.valid_progress(tick, &progress, after)
                {
                    self.record_failure(ActionError::Stale);
                    self.parked = true;
                    return false;
                }
                self.adopt_progress(tick, progress, retarget)
            }
        }
    }

    fn pair_step_active(&self) -> bool {
        self.step.is_some()
            && self
                .current_step()
                .is_some_and(|step| step.kind.as_ref() == "partner")
    }

    fn pair_work_pending(&self) -> bool {
        self.pair_admission_since.is_some()
            || self.pair_admission.is_some()
            || self.pair_begin_since.is_some()
            || self.pair_step_active()
    }

    fn wait_for_pair_admission(&mut self, now: Duration) -> bool {
        let _ = self.pair_admission_since.get_or_insert(now);
        self.waiting = Some(("Partner admission", Arc::clone(&self.path.id.0)));
        self.dirty = true;
        false
    }

    fn fail_pair_admission(&mut self, error: ActionError) -> bool {
        self.pair_admission = None;
        self.pair_admission_since = None;
        self.waiting = None;
        self.record_failure(error);
        self.parked = true;
        false
    }

    fn admit_pair(&mut self, tick: &mut NativeTick<'_>) -> bool {
        if self.path.partner.is_none() {
            return true;
        }
        if self.pair_admitted {
            self.pair_admission_since = None;
            return true;
        }

        let now = tick.cx.active_now();
        if self
            .pair_admission_since
            .is_some_and(|since| now.saturating_sub(since) >= PAIR_ADMISSION_TIMEOUT)
        {
            return self.fail_pair_admission(ActionError::Blocked(Arc::from(
                "partner admission timed out; Stop and Start both accounts",
            )));
        }

        let result = tick
            .pairs
            .ok_or_else(|| {
                ActionError::Unavailable(Arc::from(
                    "partner capability is not installed in this Play",
                ))
            })
            .and_then(|port| {
                port.settings(tick.cx.run())
                    .map_err(super::pair::PairError::action)
            });
        match result {
            Ok(_) => {}
            Err(ActionError::Busy | ActionError::Held | ActionError::BudgetExhausted) => {
                return self.wait_for_pair_admission(now);
            }
            Err(error) => return self.fail_pair_admission(error),
        }

        if tick
            .pairs
            .is_some_and(|port| port.gang(tick.cx.run()).is_err())
        {
            match self.gang_reader.poll(tick, &self.quests) {
                Poll::Pending => return false,
                Poll::Ready(Ok(_)) => {}
                Poll::Ready(Err(error)) => return self.fail_pair_admission(error),
            }
        }
        if self.pair_admission.is_none() {
            let _ = self.pair_admission_since.get_or_insert(now);
            let result = super::families::partner::admission(&self.path).and_then(|plan| {
                let after = tick.cx.evidence();
                let mut cx = StepContext {
                    tick,
                    quests: &self.quests,
                    progress: self.progress_slice(),
                    required_after: after,
                    banks: &self.banks,
                    choices: &self.choices,
                };
                plan.begin(&mut cx)
            });
            match result {
                Ok(run) => self.pair_admission = Some(run),
                Err(ActionError::Busy | ActionError::Held | ActionError::BudgetExhausted) => {
                    return self.wait_for_pair_admission(now);
                }
                Err(error) => return self.fail_pair_admission(error),
            }
        }

        let mut run = self
            .pair_admission
            .take()
            .expect("pair admission begins before polling");
        let result = {
            let after = tick.cx.evidence();
            let mut cx = StepContext {
                tick,
                quests: &self.quests,
                progress: self.progress_slice(),
                required_after: after,
                banks: &self.banks,
                choices: &self.choices,
            };
            run.poll(&mut cx)
        };
        match result {
            Poll::Pending => {
                self.pair_admission = Some(run);
                self.wait_for_pair_admission(now)
            }
            Poll::Ready(Ok(_)) => {
                self.pair_admitted = true;
                self.pair_admission_since = None;
                self.waiting = None;
                self.dirty = true;
                true
            }
            Poll::Ready(Err(error)) => self.fail_pair_admission(error),
        }
    }

    fn current_attempt_budget(&self) -> Option<StepAttemptBudget> {
        let budget = self.current_step()?.attempt_budget.as_ref()?;
        Some(StepAttemptBudget {
            max_attempts: budget.max_attempts,
            stop: Arc::clone(&budget.stop),
        })
    }

    fn reset_attempt_scope_if_needed(&mut self, step: &FactKey) {
        if self.attempt_step.as_ref() != Some(step) {
            self.attempt_step = Some(step.clone());
            self.step_attempts = 0;
            self.last_attempt_receipt = None;
        }
    }

    fn record_budgeted_attempt(&mut self, budget: &StepAttemptBudget, include_outcome: bool) {
        self.step_attempts = self.step_attempts.saturating_add(1);
        let inner = if include_outcome {
            self.last_outcome
                .as_mut()
                .and_then(|outcome| outcome.receipt.take())
        } else {
            None
        };
        let receipt: Arc<dyn super::compile::FamilyReceipt> = Arc::new(StepAttemptReceipt::new(
            inner,
            self.step_attempts,
            Arc::clone(&budget.stop),
        ));
        if include_outcome {
            if let Some(outcome) = self.last_outcome.as_mut() {
                outcome.receipt = Some(Arc::clone(&receipt));
            }
        }
        self.last_attempt_receipt = Some(receipt);
    }

    fn park_at_attempt_budget(&mut self, budget: &StepAttemptBudget) {
        if self.step_attempts < budget.max_attempts {
            return;
        }
        let Some((sequence_index, step_index, in_prelude, step_id)) =
            self.current_step().map(|step| {
                (
                    self.seq_index,
                    self.step_index,
                    self.in_prelude,
                    Arc::clone(&step.id.0),
                )
            })
        else {
            return;
        };
        let reason = self
            .last_error
            .as_deref()
            .map(Arc::<str>::from)
            .unwrap_or_else(|| Arc::from("step failed"));
        self.parked_step = Some(ParkedStep {
            sequence_index,
            step_index,
            in_prelude,
            id: Arc::clone(&step_id),
        });
        self.parked = true;
        self.last_error = Some(Arc::from(format!(
            "{}: step {} stopped after {} attempts: {}",
            budget.stop, step_id, self.step_attempts, reason
        )));
        self.dirty = true;
    }

    fn park_at_run_retry_limit(&mut self) {
        let Some((sequence_index, step_index, in_prelude, step_id)) =
            self.current_step().map(|step| {
                (
                    self.seq_index,
                    self.step_index,
                    self.in_prelude,
                    Arc::clone(&step.id.0),
                )
            })
        else {
            return;
        };
        let reason = self
            .last_error
            .as_deref()
            .map(Arc::<str>::from)
            .unwrap_or_else(|| Arc::from("step failed"));
        self.parked_step = Some(ParkedStep {
            sequence_index,
            step_index,
            in_prelude,
            id: step_id,
        });
        self.parked = true;
        self.last_error = Some(Arc::from(format!(
            "run retry limit reached after {} consecutive failures: {}",
            self.fail_streak, reason
        )));
        self.dirty = true;
    }

    fn record_step_begin_failure(&mut self, error: ActionError) {
        if matches!(&error, ActionError::UserInput) {
            self.record_failure(error);
            self.parked = true;
            return;
        }
        self.attempts = self.attempts.saturating_add(1);
        self.record_failure(error);
        if let Some(budget) = self.current_attempt_budget() {
            self.fail_streak = self.fail_streak.saturating_add(1);
            self.record_budgeted_attempt(&budget, false);
            self.park_at_attempt_budget(&budget);
            if !self.parked && u32::from(self.fail_streak) >= super::path::MAX_STEP_ATTEMPTS {
                self.park_at_run_retry_limit();
            }
        } else if self.attempts >= UNBUDGETED_STEP_FAILURES {
            self.parked = true;
        }
    }

    /// A settle timeout that closes a completed attempt: the step ran to its
    /// end, the step queued at least one game event during this attempt
    /// (`attempt_sent`), and the step's declared `failure_signal` holds on the
    /// chat since the step began. A step that sent nothing (a `wait`), one
    /// without the signal, and one that never ran stay ordinary unchanged
    /// observations: an outcome alone does not show that anything happened.
    fn completed_attempt_observed(&self, tick: &NativeTick<'_>) -> bool {
        if self.last_outcome.is_none() || !self.attempt_sent {
            return false;
        }
        let Some(signal) = self
            .current_step()
            .and_then(|step| step.failure_signal.as_ref())
        else {
            return false;
        };
        let pred = PredicateContext {
            cx: &tick.cx,
            pairs: tick.pairs,
            quests: &self.quests,
            progress: self.progress_slice(),
            required_after: tick.cx.evidence(),
            chat_since: self.chat_since,
            outcome: self.last_outcome.as_ref(),
        };
        signal.evaluate(&pred) == Truth::True
    }
    fn current_slot(&self) -> Option<StepSlot> {
        self.current_step().map(|_| StepSlot {
            in_prelude: self.in_prelude,
            seq_index: self.seq_index,
            step_index: self.step_index,
        })
    }

    /// Counts a real attack that interrupted the current step's conversation
    /// and tells whether the step may run again. The step's own `max_attempts`
    /// bounds the count; a step without one uses `DIALOGUE_COMBAT_ATTEMPTS`.
    /// The Nth interruption is the last: the step then fails with the detail.
    /// The count survives the fight steps between two tries and ends when this
    /// step settles.
    fn absorb_combat_interrupt(&mut self) -> bool {
        let Some(slot) = self.current_slot() else {
            return false;
        };
        let bound = self
            .current_step()
            .and_then(|step| step.attempt_budget.as_ref())
            .map_or(DIALOGUE_COMBAT_ATTEMPTS, |budget| {
                u8::try_from(budget.max_attempts).unwrap_or(u8::MAX)
            });
        let count = match self.combat_interrupts {
            Some(held) if held.is(slot) => held.count.saturating_add(1),
            _ => 1,
        };
        self.combat_interrupts = Some(InterruptedStep::new(slot, count));
        let message = format!("dialogue interrupted by combat (attempt {count} of {bound})");
        self.set_last_error(QuesterFailureKind::Other, Arc::from(message));
        count < bound
    }

    fn record_step_success(&mut self) {
        if self
            .combat_interrupts
            .is_some_and(|held| self.current_slot().is_some_and(|slot| held.is(slot)))
        {
            self.combat_interrupts = None;
        }
        if let Some(budget) = self.current_attempt_budget() {
            self.record_budgeted_attempt(&budget, true);
        }
        self.attempt_step = None;
        self.step_attempts = 0;
        // A settled prelude step (the jail escape) is no progress against the
        // relocation streak; a settled main step is.
        if !self.in_prelude {
            self.relocations = 0;
        }
    }

    fn record_step_failure(&mut self, error: ActionError, tick: &NativeTick<'_>) {
        self.record_step_failure_with_outcome(error, tick, false);
    }

    fn record_step_failure_with_outcome(
        &mut self,
        error: ActionError,
        tick: &NativeTick<'_>,
        include_outcome: bool,
    ) {
        let user_input = matches!(&error, ActionError::UserInput);
        if !user_input {
            self.fail_streak = self.fail_streak.saturating_add(1);
        }
        // `include_outcome` is the settle timeout of a step that ran to its end.
        if include_outcome && !user_input && self.completed_attempt_observed(tick) {
            self.watchdog.attempt_completed();
        }
        self.record_failure(error);
        let budget = self.current_attempt_budget();
        if !user_input {
            if let Some(budget) = &budget {
                self.record_budgeted_attempt(budget, include_outcome);
                self.park_at_attempt_budget(budget);
                if !self.parked && u32::from(self.fail_streak) >= super::path::MAX_STEP_ATTEMPTS {
                    self.park_at_run_retry_limit();
                }
            } else if self.fail_streak >= UNBUDGETED_STEP_FAILURES {
                self.parked = true;
            }
        }
        self.on_step_boundary_with_watchdog(tick, true);
    }

    fn on_step_boundary(&mut self, tick: &NativeTick<'_>) {
        self.on_step_boundary_with_watchdog(tick, true);
    }

    fn on_step_boundary_with_watchdog(&mut self, tick: &NativeTick<'_>, observe_watchdog: bool) {
        let mut inv = [(0, 0); 28];
        let mut inv_len = 0usize;
        if let Some(rows) = tick.cx.snapshot().inventory() {
            for item in rows.value.iter().take(28) {
                inv[inv_len] = (item.def.id, item.count);
                inv_len += 1;
            }
        }
        let mut worn = [0; 14];
        let mut worn_len = 0usize;
        if let Some(rows) = tick.cx.snapshot().equipment() {
            for item in rows.value.iter().take(14) {
                worn[worn_len] = item.def.id;
                worn_len += 1;
            }
        }
        let tile = tick.cx.snapshot().here().map(|obs| obs.value);
        if tile.is_some() {
            self.anchor = tile;
        }
        let xp = tick
            .cx
            .snapshot()
            .stats()
            .map(|stats| stats.value.iter().map(|s| s.xp).sum())
            .unwrap_or(0);
        if observe_watchdog
            && matches!(
                self.watchdog.observe(
                    self.stage.as_ref(),
                    tile,
                    &inv[..inv_len],
                    &worn[..worn_len],
                    xp,
                ),
                WatchdogAction::Park
            )
        {
            self.parked = true;
            self.dirty = true;
        }
    }

    /// An explicit read request, or a quest-list colour that contradicts the
    /// held stage, rereads progress before the next selection.
    fn request_contradicted_read(&mut self, tick: &NativeTick<'_>) {
        let contradicted =
            quest_colour(&self.path, &self.quests, tick.cx.snapshot()).is_some_and(|colour| {
                match colour {
                    QuestListStatus::Complete => {
                        self.stage.as_ref() != Some(&self.path.colour_complete)
                    }
                    QuestListStatus::NotStarted => {
                        self.stage.as_ref() != Some(&self.path.colour_not_started)
                    }
                    QuestListStatus::InProgress => self.stage.as_ref().is_some_and(|stage| {
                        stage == &self.path.colour_not_started
                            || stage == &self.path.colour_complete
                    }),
                    QuestListStatus::Unknown => false,
                }
            });
        if self.read_requested || contradicted {
            self.needs_read = true;
            self.dirty = true;
        }
    }

    /// The tick body after the prologue (run change, eligibility, death,
    /// prayer cleanup, park). A step that completes re-enters this body once
    /// on the same tick ([`SAME_TICK_PASSES`]) while the tick's interaction
    /// event is unspent, so its settle, the progress read an advancing step
    /// owes, the next selection, its begin and its first poll all use the
    /// snapshot that proved the completion (TICK-FIX #4/#5/#6).
    fn advance(
        &mut self,
        tick: &mut NativeTick<'_>,
        pass: u8,
    ) -> Result<ScriptFlow, ScriptFailure> {
        self.scope_stage_cross(tick);
        if self.step.is_none() && !self.settling && !self.needs_read {
            self.request_contradicted_read(tick);
        }
        if !self.advance_progress_read(tick) {
            self.publish(tick.output);
            return Ok(ScriptFlow::Continue);
        }
        self.scope_stage_cross(tick);
        if self.current_sequence_empty_terminal() {
            return Ok(self.finish_quest(tick));
        }
        if !self.admit_pair(tick) {
            self.publish(tick.output);
            return Ok(ScriptFlow::Continue);
        }
        if self.settling {
            match self.advance_settling(tick) {
                SettleAdvance::SelectNow => {
                    if self.current_sequence_empty_terminal() {
                        return Ok(self.finish_quest(tick));
                    }
                }
                SettleAdvance::RereadNow => {
                    if pass < SAME_TICK_PASSES && !self.survival_deferred {
                        return self.advance(tick, pass + 1);
                    }
                    self.publish(tick.output);
                    return Ok(ScriptFlow::Continue);
                }
                SettleAdvance::Continue => {
                    self.publish(tick.output);
                    return Ok(ScriptFlow::Continue);
                }
            }
        }
        if self.step.is_none() {
            if let Some(flow) = self.select_and_begin_step(tick)? {
                return Ok(flow);
            }
        }
        if !self.ensure_step_provisioned(tick) {
            self.publish(tick.output);
            return Ok(ScriptFlow::Continue);
        }
        let poll = self.poll_active_step(tick);
        match poll {
            Poll::Pending => {
                if !self.needs_read
                    && self
                        .step
                        .as_ref()
                        .is_some_and(|step| step.needs_progress_read())
                {
                    self.needs_read = true;
                    self.dirty = true;
                    // An advancing acquire child reads on its completion
                    // tick, like an advancing root step (TICK-FIX #6).
                    if pass < SAME_TICK_PASSES
                        && tick.cx.may_continue_this_tick()
                        && !self.survival_deferred
                    {
                        return self.advance(tick, pass + 1);
                    }
                }
            }
            Poll::Ready(Ok(outcome)) => match self.handle_step_poll_ok(tick, outcome, pass) {
                PollOkOutcome::ContinueNoUpdate => return Ok(ScriptFlow::Continue),
                PollOkOutcome::Reenter => return self.advance(tick, pass + 1),
                PollOkOutcome::Done => {}
            },
            Poll::Ready(Err(error)) => {
                if let Some(flow) = self.handle_step_poll_err(tick, error) {
                    return Ok(flow);
                }
            }
        }
        self.update_wait();
        self.publish(tick.output);
        Ok(ScriptFlow::Continue)
    }

    fn current_sequence_empty_terminal(&self) -> bool {
        self.path
            .sequences
            .get(self.seq_index)
            .is_some_and(|seq| seq.terminal && seq.steps.is_empty())
    }

    fn trace_current_root_event(
        &mut self,
        output: &mut dyn NativeOutput,
        level: api::hostlog::Level,
        event: fmt::Arguments<'_>,
    ) {
        let step = if self.in_prelude {
            self.path.prelude.get(self.step_index)
        } else {
            self.path
                .sequences
                .get(self.seq_index)
                .and_then(|sequence| sequence.steps.get(self.step_index))
        };
        if let Some(step) = step {
            let stage = self
                .stage
                .as_ref()
                .map_or("unknown", |stage| stage.0.as_ref());
            trace_root_event(
                &mut self.trace,
                output,
                level,
                self.path.id.0.as_ref(),
                stage,
                step,
                event,
            );
        }
    }

    fn advance_progress_read(&mut self, tick: &mut NativeTick<'_>) -> bool {
        if !self.needs_read {
            return true;
        }
        if let Some((index, until)) = self.read_after_kill {
            // The quest progress lands with the killed NPC's removal.
            if tick.cx.evidence().tick < until && npc_in_scene(tick, index) {
                return false;
            }
            self.read_after_kill = None;
        }
        let retarget =
            !self.settling && self.step.is_none() && !self.provisioner.needs_progress_read();
        if !self.read_stage(tick, retarget) {
            return false;
        }
        if let Some(step) = self.step.as_mut() {
            step.progress_read_completed(tick.cx.active_now());
        }
        self.provisioner
            .progress_read_completed(tick.cx.active_now());
        true
    }

    fn advance_settling(&mut self, tick: &mut NativeTick<'_>) -> SettleAdvance {
        let truth = {
            let pred = PredicateContext {
                cx: &tick.cx,
                pairs: tick.pairs,
                quests: &self.quests,
                progress: self.progress_slice(),
                required_after: tick.cx.evidence(),
                chat_since: self.chat_since,
                outcome: self.last_outcome.as_ref(),
            };
            self.current_step()
                .map(|step| step.settle.evaluate(&pred))
                .unwrap_or(Truth::False)
        };
        if truth == Truth::True {
            self.trace_current_root_event(
                tick.output,
                api::hostlog::Level::Info,
                format_args!("settled"),
            );
            self.settling = false;
            self.settle_deadline = Duration::ZERO;
            self.fail_streak = 0;
            self.record_step_success();
            self.retarget_after_settle(tick, true);
            self.on_step_boundary(tick);
            // Select on the snapshot that proved the settle instead of a
            // tick later. Anything the next tick's prologue would do first
            // (park, prayer cleanup, a reread) keeps the old order, and a
            // tick whose single interaction event is spent, or that first
            // shows a new scene, waits.
            if !self.parked && !self.prayer_cleanup_pending {
                self.request_contradicted_read(tick);
            }
            let may_continue =
                !self.parked && !self.prayer_cleanup_pending && tick.cx.may_continue_this_tick();
            if may_continue && !self.needs_read {
                return SettleAdvance::SelectNow;
            }
            // A boundary that owes a progress read (an advancing step, a
            // contradicted colour) reads now and selects on its result
            // (TICK-FIX #6, E-Q3): a colour read is immediate, a journal
            // read sends its click this tick.
            if may_continue && self.needs_read {
                return SettleAdvance::RereadNow;
            }
            return SettleAdvance::Continue;
        }
        if tick.cx.active_now() >= self.settle_deadline {
            self.settling = false;
            let error = ActionError::Failed(Arc::from("step settle timeout"));
            let step = if self.in_prelude {
                self.path.prelude.get(self.step_index)
            } else {
                self.path
                    .sequences
                    .get(self.seq_index)
                    .and_then(|sequence| sequence.steps.get(self.step_index))
            };
            let failed_step = step.map(|step| ParkedStep {
                sequence_index: self.seq_index,
                step_index: self.step_index,
                in_prelude: self.in_prelude,
                id: Arc::clone(&step.id.0),
            });
            self.trace_current_root_event(
                tick.output,
                api::hostlog::Level::Warn,
                format_args!("failed: step settle timeout"),
            );
            self.record_step_failure_with_outcome(error, tick, true);
            // Progress may land after the earlier read while an advancing step settles.
            self.needs_read = !self.parked && (self.needs_read || self.advances);
            self.dirty = true;
            if self.parked {
                self.parked_step = failed_step;
            }
            self.retarget_after_settle(tick, false);
        }
        SettleAdvance::Continue
    }

    fn select_and_begin_step(
        &mut self,
        tick: &mut NativeTick<'_>,
    ) -> Result<Option<ScriptFlow>, ScriptFailure> {
        if let Some(flow) = self.upkeep_before_provision(tick) {
            return Ok(Some(flow));
        }
        if !self.poll_provision(tick) {
            self.publish(tick.output);
            return Ok(Some(ScriptFlow::Continue));
        }
        // A receipt may settle on a wake after this tick's event or on
        // scene entry. Fresh selection waits until both fences are clear.
        if !tick.cx.may_continue_this_tick() {
            self.publish(tick.output);
            return Ok(Some(ScriptFlow::Continue));
        }
        let (index, advances, prelude) = match self.select_next_step(tick) {
            StepSelectOutcome::Selected {
                index,
                advances,
                prelude,
            } => (index, advances, prelude),
            StepSelectOutcome::FinishQuest => return Ok(Some(self.finish_quest(tick))),
            StepSelectOutcome::Continue => {
                self.publish(tick.output);
                return Ok(Some(ScriptFlow::Continue));
            }
        };
        self.step_index = index;
        self.advances = advances;
        self.empty_reads = 0;
        self.move_scope(tick, self.seq_index, prelude);
        self.failed_acquisition_child = None;
        self.parked_step = None;
        if self.pair_begin_since.is_some_and(|since| {
            tick.cx.active_now().saturating_sub(since) >= PAIR_ADMISSION_TIMEOUT
        }) {
            if let Some(port) = tick.pairs {
                port.invalidate(tick.cx.run());
            }
            self.pair_begin_since = None;
            self.waiting = None;
            self.record_failure(ActionError::Blocked(Arc::from(
                "partner phase begin timed out after 10 minutes of active time; Stop and Start both accounts",
            )));
            self.parked = true;
            self.publish(tick.output);
            return Ok(Some(ScriptFlow::Continue));
        }
        let step_id = if prelude {
            self.path.prelude[index].id.clone()
        } else {
            self.path.sequences[self.seq_index].steps[index].id.clone()
        };
        self.reset_attempt_scope_if_needed(&step_id);
        if let Some(flow) = self.check_selected_hazard(tick, prelude, index) {
            self.publish(tick.output);
            return Ok(Some(flow));
        }
        self.begin_selected_step(tick, prelude, index);
        // A begun step is polled on its begin tick unless the begin
        // already spent the tick's event (TICK-FIX #4, C-BEGIN-NO-POLL).
        if self.step.is_none() || !tick.cx.may_continue_this_tick() {
            self.publish(tick.output);
            return Ok(Some(ScriptFlow::Continue));
        }
        Ok(None)
    }

    fn select_next_step(&mut self, tick: &mut NativeTick<'_>) -> StepSelectOutcome {
        let (selected, skipped_to) = {
            let path = &self.path;
            let seq_index = self.seq_index;
            let cursor = self.cursor;
            let quests = &self.quests;
            let progress = self
                .progress
                .as_deref()
                .map(std::slice::from_ref)
                .unwrap_or(&[]);
            let outcome = self.last_combat.as_ref().or(self.last_outcome.as_ref());
            let stage = self
                .stage
                .as_ref()
                .map_or("unknown", |stage| stage.0.as_ref());
            let trace = &mut self.trace;
            let output = &mut *tick.output;
            let pred = PredicateContext {
                cx: &tick.cx,
                pairs: tick.pairs,
                quests,
                progress,
                required_after: tick.cx.evidence(),
                chat_since: super::families::reach::last_chat_seq(&tick.cx),
                outcome,
            };
            match select_with_skips(path, seq_index, cursor, &pred, |step| {
                trace.record(
                    output,
                    api::hostlog::Level::Info,
                    format_args!(
                        "quester {}: stage {stage} step {} skipped: {} evaluated true",
                        path.id.0, step.id.0, step.skip_if_summary
                    ),
                );
            }) {
                SelectionDecision::Selected(sel) => (
                    Ok(Some((sel.index, sel.step.advances, sel.prelude))),
                    (!sel.prelude).then_some(sel.index),
                ),
                SelectionDecision::Exhausted => (
                    Ok(None),
                    path.sequences.get(seq_index).map(|seq| seq.steps.len()),
                ),
                SelectionDecision::Unknown(sel) => (
                    Err((
                        sel.index,
                        sel.prelude,
                        Arc::clone(&sel.step.id.0),
                        Arc::clone(&sel.step.skip_if_summary),
                        sel.step.skip_if.requires_bank(),
                    )),
                    (!sel.prelude).then_some(sel.index),
                ),
            }
        };
        // Every sequence step the selector passed over had a proven-true
        // skip_if, so those skips commit to the ordered cursor whether the
        // selection then started a step, blocked on Unknown evidence, or
        // ran out of steps: a skipped prefix never re-runs without a
        // reset. Prelude skips never move it.
        if let Some(cursor) = skipped_to {
            self.cursor = cursor;
        }
        let selected = match selected {
            Ok(selected) => selected,
            Err((index, prelude, id, predicate, requires_bank)) => {
                let stage = self
                    .stage
                    .as_ref()
                    .map_or("unknown", |stage| stage.0.as_ref());
                self.trace.record(
                    tick.output,
                    api::hostlog::Level::Info,
                    format_args!(
                        "quester {}: stage {stage} step {id} skip predicate waiting: {predicate}",
                        self.path.id.0
                    ),
                );
                if requires_bank && !bank_known(tick) {
                    self.start_predicate_bank_scan(tick);
                    self.selection_since = None;
                    // The scan trip starts on this tick (TICK-FIX #4).
                    if tick.cx.may_continue_this_tick() {
                        self.poll_provision(tick);
                    }
                    return StepSelectOutcome::Continue;
                }
                let since = self.selection_since.get_or_insert(tick.cx.active_now());
                if tick.cx.active_now().saturating_sub(*since) >= Duration::from_secs(16) {
                    self.parked = true;
                    self.park_reason = "skip predicate evidence unavailable";
                    self.clear_last_error();
                    self.parked_step = Some(ParkedStep {
                        sequence_index: self.seq_index,
                        step_index: index,
                        in_prelude: prelude,
                        id,
                    });
                    self.dirty = true;
                }
                return StepSelectOutcome::Continue;
            }
        };
        self.selection_since = None;
        let Some((index, advances, prelude)) = selected else {
            self.selected_hazard.clear();
            if self
                .path
                .sequences
                .get(self.seq_index)
                .is_some_and(|seq| seq.terminal)
            {
                return StepSelectOutcome::FinishQuest;
            }
            self.last_outcome = None;
            if self
                .path
                .sequences
                .get(self.seq_index)
                .is_some_and(|seq| seq.order == super::path::SequenceOrder::Ordered)
            {
                let stage = self
                    .stage
                    .as_ref()
                    .map_or("unknown", |stage| stage.0.as_ref());
                self.trace.record(
                    tick.output,
                    api::hostlog::Level::Info,
                    format_args!(
                        "quester {}: stage {stage} ordered sequence has no step left at cursor {}; rereading progress",
                        self.path.id.0, self.cursor
                    ),
                );
            }
            self.empty_reads += 1;
            if self.empty_reads >= 2 {
                self.move_scope(tick, self.seq_index, false);
                self.step_index = self
                    .path
                    .sequences
                    .get(self.seq_index)
                    .map_or(0, |sequence| sequence.steps.len());
                self.parked_step = None;
                self.parked = true;
                self.park_reason = "no step for stage";
                self.clear_last_error();
                self.dirty = true;
            }
            self.needs_read = true;
            return StepSelectOutcome::Continue;
        };
        StepSelectOutcome::Selected {
            index,
            advances,
            prelude,
        }
    }

    fn check_selected_hazard(
        &mut self,
        tick: &mut NativeTick<'_>,
        prelude: bool,
        index: usize,
    ) -> Option<ScriptFlow> {
        let step = if prelude {
            &self.path.prelude[index]
        } else {
            &self.path.sequences[self.seq_index].steps[index]
        };
        self.selected_hazard.select(
            StepSlot {
                in_prelude: prelude,
                seq_index: self.seq_index,
                step_index: index,
            },
            step.hazard,
        );
        let hazard = step.hazard.filter(|_| !self.selected_hazard.handled)?;
        let Some(hp_max) = tick
            .cx
            .snapshot()
            .stats()
            .and_then(|stats| stats.value.iter().find(|stat| stat.index == 3))
            .map(|stat| stat.base)
        else {
            return Some(ScriptFlow::Continue);
        };
        let max = hazard.max_damage(hp_max, hp_max);
        let line = crate::combat::select::lines(Some(max), hp_max).eat;
        tick.output.log(
            api::hostlog::Level::Info,
            &format!(
                "quester hazard step={} max={max} source={} line={line}",
                step.id.0,
                step.hazard_source.as_deref().unwrap_or("")
            ),
        );
        self.selected_hazard.handled = true;
        if line >= hp_max {
            let id = Arc::clone(&step.id.0);
            self.parked_step = Some(ParkedStep {
                sequence_index: self.seq_index,
                step_index: index,
                in_prelude: prelude,
                id: Arc::clone(&id),
            });
            self.set_last_error(
                QuesterFailureKind::HazardUnsurvivable,
                Arc::from(format!(
                    "step {id}: its damage {max} needs more than {hp_max} Hitpoints to clear the eat line {line}"
                )),
            );
            self.parked = true;
            self.dirty = true;
            self.trace_parked(tick.output);
            return Some(ScriptFlow::Blocked(self.blocked_failure()));
        }
        self.survival_deferred = true;
        self.dirty = true;
        Some(ScriptFlow::Continue)
    }

    fn begin_selected_step(&mut self, tick: &mut NativeTick<'_>, prelude: bool, index: usize) {
        let step = if prelude {
            &self.path.prelude[index]
        } else {
            &self.path.sequences[self.seq_index].steps[index]
        };
        let pair_step = step.kind.as_ref() == "partner";
        let lent_bank = step.kind.as_ref() == "bank" && self.provisioner.bank_lent();
        self.chat_since = super::families::reach::last_chat_seq(&tick.cx);
        let required_after = tick.cx.evidence();
        if step.kind.as_ref() == "combat" {
            self.last_combat = None;
        }
        let stage = self
            .stage
            .as_ref()
            .map_or("unknown", |stage| stage.0.as_ref());
        let trace_snapshot = api::hostlog::enabled(api::hostlog::Category::ScriptTrace)
            .then(|| tick.frame().snapshot())
            .flatten();
        trace_root_event(
            &mut self.trace,
            tick.output,
            api::hostlog::Level::Info,
            self.path.id.0.as_ref(),
            stage,
            step,
            format_args!("begin"),
        );
        if let Some(snapshot) = trace_snapshot {
            api::host_log!(
                api::hostlog::Category::ScriptTrace,
                api::hostlog::Level::Info,
                "quester {}: stage {stage} step {} ({}) player_info={}",
                self.path.id.0,
                step.id.0,
                step.kind,
                snapshot.gens().player_info
            );
        }
        let resume_page = self.open_page_retry.take() == Some((prelude, self.seq_index, index));
        let spent_before_begin = tick.cx.interaction_event_spent();
        let result = {
            let mut step_cx = StepContext {
                tick,
                quests: &self.quests,
                progress: self.progress_slice(),
                required_after,
                banks: &self.banks,
                choices: &self.choices,
            };
            if resume_page {
                step.plan.begin_open_page(&mut step_cx)
            } else {
                step.plan.begin(&mut step_cx)
            }
        };
        let begin_sent = !spent_before_begin && tick.cx.interaction_event_spent();
        self.bank_lent_to_step = lent_bank && result.is_ok();
        match result {
            Ok(run) => {
                self.pair_begin_since = None;
                self.waiting = None;
                self.step = Some(run);
                self.step_after = required_after;
                self.last_outcome = None;
                self.attempt_sent = begin_sent;
                self.dirty = true;
                self.clear_last_error();
            }
            Err(ActionError::Busy | ActionError::Held | ActionError::BudgetExhausted)
                if pair_step =>
            {
                self.pair_begin_since.get_or_insert(tick.cx.active_now());
                self.waiting = Some(("Partner phase begin", Arc::clone(&self.path.id.0)));
                self.clear_last_error();
                self.dirty = true;
            }
            Err(ActionError::BudgetExhausted) => {
                // A composed begin can exhaust the transition allowance
                // too. Retry without counting a failed step attempt.
                self.pair_begin_since = None;
                self.waiting = None;
                self.clear_last_error();
                self.dirty = true;
            }
            Err(error) => {
                let reason = trace_error_reason(&error);
                self.trace.record(
                    tick.output,
                    api::hostlog::Level::Warn,
                    format_args!(
                        "quester {}: stage {stage} step {} ({}) begin failed: {reason}",
                        self.path.id.0, step.id.0, step.kind
                    ),
                );
                self.pair_begin_since = None;
                self.waiting = None;
                self.record_step_begin_failure(error);
            }
        }
    }

    fn ensure_step_provisioned(&mut self, tick: &mut NativeTick<'_>) -> bool {
        let needs_bank_scan = self
            .step
            .as_ref()
            .is_some_and(|step| step.needs_bank_scan());
        let capacity_pending = self
            .step
            .as_ref()
            .is_some_and(|step| step.incoming_capacity().is_some());
        let bank_scan_active = self.provisioner.bank_phase().is_some();
        let bank_scan_status =
            self.step.is_some() && self.provisioner.status().phase == ProvisionPhase::Scanning;
        let bank_known = bank_known(tick);
        if capacity_pending
            || (needs_bank_scan && !bank_known)
            || bank_scan_active
            || bank_scan_status
        {
            if needs_bank_scan && !bank_known && !bank_scan_active {
                self.start_predicate_bank_scan(tick);
            }
            return self.poll_provision(tick);
        }
        true
    }

    fn poll_active_step(
        &mut self,
        tick: &mut NativeTick<'_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        let required_after = tick.cx.evidence();
        let spent_before_poll = tick.cx.interaction_event_spent();
        let poll = {
            let mut step_cx = StepContext {
                tick,
                quests: &self.quests,
                progress: self
                    .progress
                    .as_deref()
                    .map(std::slice::from_ref)
                    .unwrap_or(&[]),
                required_after,
                banks: &self.banks,
                choices: &self.choices,
            };
            self.step
                .as_mut()
                .map(|step| step.poll(&mut step_cx))
                .unwrap_or(Poll::Pending)
        };
        if !spent_before_poll && tick.cx.interaction_event_spent() {
            self.attempt_sent = true;
        }
        loop {
            let event = self.step.as_mut().and_then(|step| step.take_trace_event());
            let Some(event) = event else {
                break;
            };
            self.trace_step_event(tick.output, event);
        }
        poll
    }

    fn handle_step_poll_ok(
        &mut self,
        tick: &mut NativeTick<'_>,
        outcome: StepOutcome,
        pass: u8,
    ) -> PollOkOutcome {
        if let Some(progress) = &outcome.progress {
            if outcome.evidence != progress.evidence
                || !self.valid_progress(tick, progress, self.step_after)
            {
                self.record_step_failure(ActionError::Stale, tick);
                self.step = None;
                return PollOkOutcome::ContinueNoUpdate;
            }
            self.adopt_progress(tick, Arc::clone(progress), false);
        }
        if let Some(loadout) = self.current_step().and_then(|step| step.loadout.clone()) {
            self.active_loadout = Some(loadout);
        }
        // The bank's rows are the host's to observe (design-bank-snapshot
        // §1.3); a bank receipt carries nothing the memory lacks.
        if outcome
            .receipt
            .as_ref()
            .is_some_and(|receipt| receipt.as_any().downcast_ref::<CombatReceipt>().is_some())
        {
            self.last_combat = Some(StepOutcome {
                progress: outcome.progress.clone(),
                evidence: outcome.evidence,
                receipt: outcome.receipt.clone(),
            });
        }
        self.last_outcome = Some(outcome);
        self.capture_prayer_cleanup();
        self.dirty = true;
        if self.advances {
            self.needs_read = true;
            self.read_after_kill = killed_npc_in_scene(tick, self.last_outcome.as_ref())
                .map(|index| (index, tick.cx.evidence().tick + KILL_READ_BOUND_TICKS));
        }
        self.step = None;
        self.settling = true;
        self.settle_deadline = tick.cx.active_now()
            + self
                .current_step()
                .map(|step| step.plan.settle_timeout())
                .unwrap_or_default();
        // Settle, reread and select on the snapshot that proved the
        // completion instead of a tick later (TICK-FIX #5/#6, E-Q1/E-Q3).
        if pass < SAME_TICK_PASSES && tick.cx.may_continue_this_tick() && !self.survival_deferred {
            return PollOkOutcome::Reenter;
        }
        PollOkOutcome::Done
    }

    fn handle_step_poll_err(
        &mut self,
        tick: &mut NativeTick<'_>,
        error: ActionError,
    ) -> Option<ScriptFlow> {
        match error {
            ActionError::CombatInterrupted if self.absorb_combat_interrupt() => {
                // A real attack ended the conversation. The step is not
                // terminal: drop it and select again. The fight is the Path's
                // own combat step (`in_combat` selects it), as after an
                // `expect_combat` handoff; the step is still unsettled, so
                // selection begins it again and its approach walks back.
                let root_step = if self.in_prelude {
                    self.path.prelude.get(self.step_index)
                } else {
                    self.path
                        .sequences
                        .get(self.seq_index)
                        .and_then(|sequence| sequence.steps.get(self.step_index))
                };
                if let Some(step) = root_step {
                    let stage = self
                        .stage
                        .as_ref()
                        .map_or("unknown", |stage| stage.0.as_ref());
                    trace_root_event(
                        &mut self.trace,
                        tick.output,
                        api::hostlog::Level::Warn,
                        self.path.id.0.as_ref(),
                        stage,
                        step,
                        format_args!(
                            "interrupted, retrying: {}",
                            self.last_error.as_deref().unwrap_or("")
                        ),
                    );
                    api::host_log!(
                        api::hostlog::Category::ScriptTrace,
                        api::hostlog::Level::Info,
                        "quester {}: stage {stage} step {} ({}) interrupted by combat; selecting again: {}",
                        self.path.id.0,
                        step.id.0,
                        step.kind,
                        self.last_error.as_deref().unwrap_or("")
                    );
                }
                self.capture_prayer_cleanup();
                self.step = None;
                self.last_outcome = None;
                self.prayer_cleanup_pending = !self.prayer_cleanup_owned.is_empty();
                self.on_step_boundary(tick);
                None
            }
            error @ (ActionError::Blocked(_)
            | ActionError::CombatInterrupted
            | ActionError::NeedsEvidence(_)
            | ActionError::UserInput) => {
                if let Some(outcome) = self
                    .step
                    .as_ref()
                    .and_then(|step| step.in_flight_outcome())
                    .filter(|outcome| {
                        outcome.receipt.as_ref().is_some_and(|receipt| {
                            receipt.as_any().downcast_ref::<CombatReceipt>().is_some()
                        })
                    })
                {
                    self.last_combat = Some(StepOutcome {
                        progress: outcome.progress.clone(),
                        evidence: outcome.evidence,
                        receipt: outcome.receipt.clone(),
                    });
                }
                let reason = trace_error_reason(&error);
                self.trace_current_root_event(
                    tick.output,
                    api::hostlog::Level::Warn,
                    format_args!("failed: {reason}"),
                );
                self.capture_prayer_cleanup();
                self.capture_failed_acquisition_child();
                let budget = self.current_attempt_budget();
                if let Some(budget) = &budget {
                    if !matches!(&error, ActionError::UserInput) {
                        self.record_budgeted_attempt(budget, false);
                    }
                }
                // The interrupted conversation's last detail already names the
                // attempt count (`absorb_combat_interrupt`).
                if !matches!(error, ActionError::CombatInterrupted) {
                    self.record_failure(error);
                }
                self.step = None;
                self.last_outcome = None;
                self.prayer_cleanup_pending = !self.prayer_cleanup_owned.is_empty();
                self.parked = true;
                if let Some(budget) = &budget {
                    self.park_at_attempt_budget(budget);
                }
                self.update_wait();
                self.publish(tick.output);
                Some(ScriptFlow::Blocked(self.blocked_failure()))
            }
            ActionError::Relocated(relocation) if !self.pair_step_active() => {
                Some(self.step_relocated(relocation, tick))
            }
            error => {
                let reason = trace_error_reason(&error);
                self.trace_current_root_event(
                    tick.output,
                    api::hostlog::Level::Warn,
                    format_args!("failed: {reason}"),
                );
                self.capture_prayer_cleanup();
                self.capture_failed_acquisition_child();
                self.step = None;
                self.last_outcome = None;
                // A page that is still open belongs to this step: its retry
                // continues the page where the content left the player.
                self.open_page_retry = page_open(&tick.cx).then_some((
                    self.in_prelude,
                    self.seq_index,
                    self.step_index,
                ));
                self.record_step_failure(error, tick);
                None
            }
        }
    }
}

impl Script for Quester {
    fn pair_binding(&self) -> Option<super::pair::PairBinding<'_>> {
        let declaration = self.path.partner.as_ref()?;
        Some(super::pair::PairBinding {
            path: &self.path.id,
            protocol: &declaration.protocol,
            digest: &self.path.digest,
            role: self.path.role.as_ref()?,
        })
    }
    fn protected_items(&self) -> Option<Arc<[crate::combat::FoodReserve]>> {
        self.path
            .provisioning
            .food_reserves
            .as_ref()
            .map(Arc::clone)
    }
    fn tick(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        tick.cx.walk_prereq = self.path.prereq;
        tick.cx.protected_items = self
            .path
            .provisioning
            .food_reserves
            .as_ref()
            .map(Arc::clone);
        // The frame carries this Quester's NPC-pin scope, so the chooser
        // admits only a pin set in it. Scope changes inside the tick publish
        // the new scope themselves (`new_npc_scope`).
        tick.cx.quester_npc_scope = self.npc_scope;
        if tick.cx.run() != self.run {
            api::host_log!(
                api::hostlog::Category::ScriptLifecycle,
                api::hostlog::Level::Info,
                "quester {}: run key changed from {:?} to {:?}; dropping the step and progress",
                self.path.id.0,
                self.run,
                tick.cx.run()
            );
            self.run = tick.cx.run();
            // A new run starts a fresh trace: print the ending run's pending
            // repeat counts first, then give the current stage its own budget.
            // `stage` does not change here, so the stage hook will not run
            // again for it and this is the only place the new run is sized.
            self.trace.flush_repeats(tick.output);
            let units = self.stage_units();
            self.trace = RunTrace::default();
            self.trace.begin_stage(tick.output, units);
            self.watchdog = Watchdog::default();
            self.cancel_step(tick);
            self.survival = crate::survival::SurvivalStep::default();
            self.survival_action = None;
            self.poison_stop = super::poison_stop::PoisonStop::default();
            self.survival_deferred = false;
            self.survival_interrupting = false;
            self.selected_hazard.clear();
            self.park_page_ticks = 0;
            self.park_page_seen = false;
            self.pair_admission = None;
            self.pair_admission_since = None;
            self.waiting = None;
            self.pair_admitted = false;
            self.last_combat = None;
            self.read_after_kill = None;
            self.needs_read = true;
            self.progress = None;
            self.survival_resume = false;
            // The pin belongs to one login session.
            self.new_npc_scope(tick);
        }
        // The pin follows its NPC, and is cleared when the NPC is gone or no
        // longer the same instance.
        let npcs = tick.cx.snapshot().npcs().map(|npcs| npcs.value);
        tick.cx
            .retained()
            .quester()
            .npc_pin
            .follow(self.npc_scope, npcs);
        self.trace_start(tick.output);
        if !tick.cx.eligible {
            self.watchdog = Watchdog::default();
            self.publish(tick.output);
            return Ok(ScriptFlow::Continue);
        }
        if self.prayer_cleanup_pending && self.step.is_some() {
            self.cancel_step(tick);
            self.dirty = true;
        }
        if tick.cx.take_hold_teleport() {
            self.drop_step_for_teleport();
        }
        if self.anchor.is_none() {
            self.anchor = tick.cx.snapshot().here().map(|here| here.value);
        }
        let died = self.death.observe(tick.cx.snapshot());
        {
            let retained = tick.cx.retained().quester();
            retained.anchor = self.anchor;
            retained.death_seq = self.death.watermark();
        }
        if died {
            api::host_log!(
                api::hostlog::Category::ScriptLifecycle,
                api::hostlog::Level::Info,
                "quester {}: the player died; dropping the step and progress (deaths so far {})",
                self.path.id.0,
                self.prior_deaths.saturating_add(self.deaths)
            );
            let exceeded = death_cap_exceeded(
                self.prior_deaths.saturating_add(self.deaths),
                self.max_deaths,
            );
            self.watchdog = Watchdog::default();
            self.cancel_step(tick);
            self.survival = crate::survival::SurvivalStep::default();
            self.survival_action = None;
            self.poison_stop = super::poison_stop::PoisonStop::default();
            self.survival_deferred = false;
            self.survival_interrupting = false;
            self.selected_hazard.clear();
            self.park_page_ticks = 0;
            self.park_page_seen = false;
            self.prayer_cleanup_owned = RaisedPrayers::empty();
            self.prayer_cleanup_pending = false;
            self.last_combat = None;
            self.deaths = self.deaths.saturating_add(1);
            tick.cx.retained().quester().deaths = self.prior_deaths.saturating_add(self.deaths);
            self.provisioner.reset(tick.actions);
            self.active_loadout = None;
            self.needs_read = true;
            self.progress = None;
            self.survival_resume = false;
            self.dirty = true;
            if exceeded {
                self.parked = true;
                self.set_last_error(
                    QuesterFailureKind::MaxDeaths,
                    Arc::from("maximum deaths exceeded; Stop/Start required"),
                );
                self.trace_parked(tick.output);
                self.emit_status(tick.output, NativePhase::Blocked);
                return Ok(ScriptFlow::Blocked(self.blocked_failure()));
            }
        }
        if !self.parked
            && crate::native::death::hitpoints_zero(
                tick.cx.snapshot().stats().map(|stats| stats.value),
            )
        {
            // Damage precedes the content's death message. Do not poll a live
            // dialogue/step into a combat failure while that message is owed.
            self.watchdog = Watchdog::default();
            self.publish(tick.output);
            return Ok(ScriptFlow::Continue);
        }
        // Poll the survival op first: when it settles (a page closed, a drink
        // applied or one the engine dropped after its lock), the survival poll
        // below takes this tick's interaction event for the next click instead
        // of losing a tick (design A6.5 drink bound: tick 0 close, tick 1 drink).
        let survival_op_live = self.poll_survival_action(tick);
        if !self.parked {
            // D8: the walk out and the stand-still run before the survival
            // poll, so that poll can end them when the need is gone.
            self.poll_poison_retreat(tick);
            self.poll_poison_stand(tick);
            self.poll_survival(tick);
            self.reconcile_park_page(tick);
            if self.poison_stop.busy() {
                self.publish(tick.output);
                return Ok(ScriptFlow::Continue);
            }
        }
        if self.parked && self.survival.parked().is_some() {
            self.publish(tick.output);
            return Ok(ScriptFlow::Blocked(self.blocked_failure()));
        }
        if survival_op_live || self.survival_action.is_some() {
            self.publish(tick.output);
            return Ok(ScriptFlow::Continue);
        }
        if self.prayer_cleanup_pending
            && self.step.is_some()
            && !self.survival_deferred
            && !self.survival_interrupting
        {
            self.cancel_step(tick);
            self.dirty = true;
        }
        if let Some(result) = self
            .clear_prayers
            .as_ref()
            .map(|handle| tick.actions.poll(handle, &mut tick.cx))
        {
            match result {
                Poll::Pending if !self.survival_interrupting => {
                    self.publish(tick.output);
                    return Ok(ScriptFlow::Continue);
                }
                Poll::Pending => {}
                Poll::Ready(Ok(report)) => {
                    self.clear_prayers = None;
                    if report.timed_out != 0 {
                        self.prayer_cleanup_pending = !self.prayer_cleanup_owned.is_empty();
                        self.parked = true;
                        self.record_failure(ActionError::Blocked(Arc::from(
                            "prayer cleanup timed out",
                        )));
                        self.publish(tick.output);
                        return Ok(ScriptFlow::Blocked(self.blocked_failure()));
                    }
                    self.prayer_cleanup_owned = RaisedPrayers::empty();
                    self.prayer_cleanup_pending = false;
                }
                Poll::Ready(Err(
                    ActionError::Busy
                    | ActionError::Held
                    | ActionError::Stale
                    | ActionError::Cancelled
                    | ActionError::BudgetExhausted,
                )) => {
                    self.clear_prayers = None;
                    self.prayer_cleanup_pending = !self.prayer_cleanup_owned.is_empty();
                    self.publish(tick.output);
                    return Ok(ScriptFlow::Continue);
                }
                Poll::Ready(Err(error)) => {
                    self.clear_prayers = None;
                    self.parked = true;
                    self.record_failure(error);
                    self.publish(tick.output);
                    return Ok(ScriptFlow::Blocked(self.blocked_failure()));
                }
            }
        }
        if self.prayer_cleanup_pending
            && self.step.is_none()
            && !self.settling
            && self.survival.parked().is_none()
            && !self.survival_deferred
            && !self.survival_interrupting
        {
            match begin_clear_owned_prayers(&self.selected, self.prayer_cleanup_owned, tick) {
                Hygiene::Clean => {
                    self.prayer_cleanup_owned = RaisedPrayers::empty();
                    self.prayer_cleanup_pending = false;
                }
                Hygiene::Started(handle) => {
                    self.clear_prayers = Some(handle);
                    self.publish(tick.output);
                    return Ok(ScriptFlow::Continue);
                }
                Hygiene::Deferred => {
                    self.publish(tick.output);
                    return Ok(ScriptFlow::Continue);
                }
                Hygiene::Failed(error) => {
                    self.parked = true;
                    self.record_failure(error);
                    self.publish(tick.output);
                    return Ok(ScriptFlow::Blocked(self.blocked_failure()));
                }
            }
        }
        if self.parked {
            self.publish(tick.output);
            return Ok(ScriptFlow::Blocked(self.blocked_failure()));
        }
        if self.survival.parked().is_some() {
            self.publish(tick.output);
            return Ok(ScriptFlow::Continue);
        }
        if self.survival_deferred
            && self.step.is_none()
            && !self.provisioner.has_run()
            && !self.survival_interrupting
        {
            self.publish(tick.output);
            return Ok(ScriptFlow::Continue);
        }
        let guarded_survival_step = self.survival_deferred && self.guarded_survival_step();
        let previous_cross = tick.cx.stage_cross.take();
        let previous_progress = tick.cx.stage_progress.take();
        let flow = self.advance(tick, 0);
        tick.cx.stage_cross = previous_cross;
        tick.cx.stage_progress = previous_progress;
        let flow = flow?;
        let transfer_boundary = self.finish_survival_transfer(tick);
        let guarded_step_finished = guarded_survival_step && self.step.is_none();
        if transfer_boundary || guarded_step_finished {
            self.survival_deferred = false;
            self.poll_survival(tick);
            if self.poll_survival_action(tick) {
                return Ok(ScriptFlow::Continue);
            }
            if self.survival.parked().is_some() || self.survival_deferred {
                self.publish(tick.output);
                return Ok(ScriptFlow::Continue);
            }
        }
        Ok(flow)
    }

    fn interrupt(&mut self, event: Interrupt) {
        self.custom_reader = None;
        self.custom_read_after = None;
        let cancel_pair_work = matches!(event, Interrupt::Pause | Interrupt::SessionEnded);
        let pair_work_pending = self.pair_work_pending();
        if !matches!(event, Interrupt::Hold(_)) {
            self.pair_admission = None;
            self.pair_admission_since = None;
            self.pair_begin_since = None;
        }
        if cancel_pair_work {
            self.pair_admitted = false;
            if self.pair_step_active() {
                self.step = None;
            }
            if pair_work_pending {
                self.waiting = None;
            }
        }
        let preserve_survival_park =
            matches!(event, Interrupt::Resume) && self.survival.parked().is_some();
        self.gang_reader.cancel();
        self.watchdog = Watchdog::default();
        self.dirty = true;
        match event {
            Interrupt::Resume | Interrupt::SessionReady => {
                api::host_log!(
                    api::hostlog::Category::ScriptLifecycle,
                    api::hostlog::Level::Info,
                    "quester {}: {event:?} interrupt; dropping the step and progress so the operator's takeover or the new session re-reads from the top",
                    self.path.id.0
                );
                if !preserve_survival_park {
                    self.survival = crate::survival::SurvivalStep::default();
                    self.poison_stop.clear();
                }
                self.poison_stop.cancel_pending();
                self.survival_action = None;
                self.survival_deferred = false;
                self.survival_interrupting = false;
                self.capture_prayer_cleanup();
                self.needs_read = true;
                self.step = None;
                self.provisioner.cancel();
                self.prayer_cleanup_pending = !self.prayer_cleanup_owned.is_empty();
                self.last_outcome = None;
                self.last_combat = None;
                self.settling = false;
                self.journal = None;
                self.journal_drain = None;
                self.progress = None;
                self.survival_resume = false;
                self.unreadable_since = None;
                self.journal_attempts = 0;
                self.journal_drains = 0;
                self.journal_drain_since = None;
                self.journal_retry_pending = false;
                self.journal_quiet_since = None;
                self.selection_since = None;
                self.dirty = true;
                self.waiting = None;
            }
            Interrupt::SessionEnded => {
                api::host_log!(
                    api::hostlog::Category::ScriptLifecycle,
                    api::hostlog::Level::Info,
                    "quester {}: session ended; dropping the step and progress",
                    self.path.id.0
                );
                self.survival = crate::survival::SurvivalStep::default();
                self.survival_action = None;
                self.poison_stop.clear();
                self.survival_deferred = false;
                self.survival_interrupting = false;
                self.selected_hazard.clear();
                self.park_page_ticks = 0;
                self.park_page_seen = false;
                self.capture_prayer_cleanup();
                self.step = None;
                self.provisioner.cancel();
                self.prayer_cleanup_pending = !self.prayer_cleanup_owned.is_empty();
                self.last_outcome = None;
                self.last_combat = None;
                self.journal = None;
                self.journal_drain = None;
                self.progress = None;
                self.survival_resume = false;
                self.settling = false;
                self.needs_read = true;
                self.journal_attempts = 0;
                self.journal_drains = 0;
                self.journal_drain_since = None;
                self.journal_retry_pending = false;
                self.journal_quiet_since = None;
                self.waiting = None;
            }
            Interrupt::Pause | Interrupt::Hold(_) => {}
        }
    }
    /// A random event keeps the quest's own progress and its in-flight step.
    /// The engine spawns the event NPC beside the player on a login timer
    /// (`login.rs2:40` sets `general_macro_events` to 500 ticks;
    /// `macro_events.rs2:2-12` spawns it), so every bot meets one about 500
    /// ticks after login, in the middle of whatever step it runs. Dropping the
    /// step and progress there made the next journal read restart the step
    /// from cursor 0 with no failure (QUESTER-READ-KEEPS-STEP). The guardian
    /// holds the script while it answers the event
    /// (`RandomStatus::hold`, only with `settings.random_events` on), and the
    /// step's own checks decide what a held tick did, as they already do for
    /// partner work.
    ///
    /// Nothing here depends on the event's name. Two things follow the hold,
    /// both by observation:
    /// - A step whose action was interrupted (the guardian sent its own
    ///   interaction, or the host dropped its queued request during the hold)
    ///   re-issues that request once, after one observed tick and only if its
    ///   goal is not already met ([`crate::native::NativeMachine::after_hold`]).
    /// - If the player was teleported while the hold lasted
    ///   ([`api::query::is_teleport`]), the step handle is dropped
    ///   ([`Self::drop_step_for_teleport`]); progress and the ordered cursor
    ///   stay.
    ///
    /// With `settings.random_events` off the guardian neither holds nor acts
    /// (`guardian.rs`: `hold` and `ours` need the setting), so the event is not
    /// answered and the guardian does not interrupt the step. The Quester
    /// keeps the step, progress and cursor exactly as with the setting on and
    /// no teleport; it does not classify a teleport that no hold surrounds,
    /// and the step's own checks judge whatever the ignored event does to the
    /// player (an attack, a content teleport, a trapped square).
    fn on_random(&mut self, event: &DetectedRandom) -> RandomClaim {
        self.watchdog = Watchdog::default();
        self.custom_reader = None;
        self.custom_read_after = None;
        self.gang_reader.cancel();
        api::host_log!(
            api::hostlog::Category::ScriptLifecycle,
            api::hostlog::Level::Info,
            "quester {}: random event {:?} {:?} keeps the step, progress and cursor {} (step in flight: {}, partner work pending: {})",
            self.path.id.0,
            event.kind,
            event.name,
            self.cursor,
            self.step.is_some(),
            self.pair_work_pending()
        );
        self.dirty = true;
        RandomClaim::Host
    }

    fn on_stop(&mut self, _reason: StopReason) {
        self.custom_reader = None;
        self.custom_read_after = None;
        self.pair_admission = None;
        self.pair_admission_since = None;
        self.pair_begin_since = None;
        self.pair_admitted = false;
        self.gang_reader.cancel();
        self.step = None;
        self.provisioner.cancel();
        self.journal = None;
        self.journal_drain = None;
        self.settling = false;
        self.dirty = true;
        self.waiting = None;
        self.clear_prayers = None;
        self.prayer_cleanup_pending = false;
        self.last_outcome = None;
        self.last_combat = None;
        self.survival_action = None;
        self.poison_stop.clear();
        self.survival_deferred = false;
        self.survival_interrupting = false;
    }
    fn on_stop_with_output(&mut self, reason: StopReason, output: &mut dyn NativeOutput) {
        self.trace.flush_repeats(output);
        self.trace.terminal(
            output,
            api::hostlog::Level::Info,
            format_args!("quester {}: stop {reason:?}", self.path.id.0),
        );
        self.on_stop(reason);
    }

    fn recovery_anchor(&self) -> Option<api::WorldTile> {
        self.anchor
    }

    fn waits_for_evidence(&self) -> bool {
        self.survival.parked().is_some()
            && !self.parked
            && self.survival_action.is_none()
            && self.step.is_none()
            && !self.provisioner.has_run()
            && self.clear_prayers.is_none()
            && self.journal.is_none()
            && self.journal_drain.is_none()
            && self.custom_reader.is_none()
            && self.pair_admission.is_none()
            && !self.survival_interrupting
    }

    fn read_journal(&mut self) -> Result<(), ScriptFailure> {
        self.read_requested = true;
        self.dirty = true;
        Ok(())
    }
    fn prayer_cleanup(&self) -> RaisedPrayers {
        let mut owned = self.prayer_cleanup_owned;
        if let Some(step) = self.step.as_ref() {
            owned.merge(step.prayer_cleanup());
        }
        owned
    }
}

/// Queue ownership stays outside the active executor: folder snapshots share
/// validated bytes, and only the active compiled Path is retained per run.
pub struct QueuedQuester {
    run: RunKey,
    selected: Arc<SelectedGameData>,
    quests: Arc<QuestCatalog>,
    banks: Arc<api::named_banks::NamedBankFacts>,
    choices: super::choices::QuestChoices,
    queue: super::queue::Queue,
    active: Option<Box<Quester>>,
    active_index: Option<usize>,
    preparing: Option<PreparedTask<Result<Arc<CompiledPath>, Arc<str>>>>,
    gang_reader: super::gang::GangRead,
    pair_selection: Option<(usize, super::pair::Gang)>,
    completed: u16,
    deaths: u16,
    max_deaths: u8,
    anchor: Option<api::WorldTile>,
    fields: Arc<[StatusField]>,
    gate_fields: Arc<[StatusField]>,
    quest_status_since: Option<Duration>,
    /// An open bank that this run's provisioning left, owed a close before
    /// anything else acts. Ended sessions hand their lease here.
    owed_bank: Option<BankLease>,
    owed_closer: BankCloser,
    dirty: bool,
}

impl QueuedQuester {
    pub fn new(
        run: RunKey,
        selected: Arc<SelectedGameData>,
        quests: Arc<QuestCatalog>,
        banks: Arc<api::named_banks::NamedBankFacts>,
        queue: super::queue::Queue,
    ) -> Self {
        Self::new_with_max_deaths(run, selected, quests, banks, queue, default_max_deaths())
    }

    pub(super) fn new_with_max_deaths(
        run: RunKey,
        selected: Arc<SelectedGameData>,
        quests: Arc<QuestCatalog>,
        banks: Arc<api::named_banks::NamedBankFacts>,
        queue: super::queue::Queue,
        max_deaths: u8,
    ) -> Self {
        let mut this = Self {
            run,
            selected,
            quests,
            banks,
            choices: super::choices::QuestChoices::default(),
            queue,
            active: None,
            active_index: None,
            preparing: None,
            gang_reader: super::gang::GangRead::default(),
            pair_selection: None,
            completed: 0,
            deaths: 0,
            max_deaths,
            anchor: None,
            fields: Arc::from([]),
            gate_fields: Arc::from([]),
            quest_status_since: None,
            owed_bank: None,
            owed_closer: BankCloser::default(),
            dirty: true,
        };
        this.refresh_fields();
        this
    }
    /// Apply account input before activation. Cached Paths remain shared.
    pub fn set_choices(&mut self, choices: super::choices::QuestChoices) {
        self.choices = choices;
        if let Some(active) = &mut self.active {
            active.choices = choices;
        }
    }

    pub(super) fn restore(&mut self, retained: &super::QuesterRetained) {
        self.anchor = retained.anchor;
        self.deaths = retained.deaths;
        self.completed = retained.completed;
        self.owed_bank = retained.bank_lease;
        self.refresh_fields();
    }

    fn sync_retained(&self, tick: &mut NativeTick<'_>) {
        let retained = tick.cx.retained().quester();
        retained.anchor = self.anchor;
        retained.deaths = self.deaths;
        retained.completed = self.completed;
    }

    /// Takes the lease of an ended provisioning session from the active
    /// Quester. It then owes the close. Called after anything that can end a
    /// session without a close: an error, a cancel, a resume, a random event.
    /// Never called on Stop: a Stop sends no close.
    fn reclaim_bank(&mut self) {
        if let Some(lease) = self
            .active
            .as_mut()
            .and_then(|active| active.take_unowned_bank_lease())
        {
            self.owed_bank = Some(lease);
        }
    }

    /// Closes the bank provisioning left open, through the bank kernel's
    /// close. `true` while the close runs. This runs after the held-tick check
    /// and before any journal read, Path compile or step, so a resumed or
    /// restarted run does not read under the bank. It sends nothing at zero
    /// hitpoints, and nothing unless this frame still shows the leased bank
    /// open. A close the kernel gives up on is logged and dropped, which
    /// bounds it.
    fn settle_owed_bank(&mut self, tick: &mut NativeTick<'_>) -> bool {
        self.reclaim_bank();
        if self.owed_bank.is_none() && !self.owed_closer.active() {
            return false;
        }
        if crate::native::death::hitpoints_zero(tick.cx.snapshot().stats().map(|stats| stats.value))
        {
            return false;
        }
        match self.owed_closer.drive(tick, &mut self.owed_bank) {
            Closed::Done => false,
            Closed::Pending => true,
            Closed::Failed(error) => {
                tick.output.log(
                    api::hostlog::Level::Warn,
                    &format!("quester queue: the open bank was not closed: {error}"),
                );
                false
            }
        }
    }

    /// Keeps the lease in the slot's retained cell, so an automatic restart
    /// can close the bank. Operator Stop discards that cell.
    fn sync_bank_lease(&self, tick: &mut NativeTick<'_>) {
        tick.cx.retained().quester().bank_lease = self
            .owed_bank
            .or_else(|| self.active.as_ref().and_then(|active| active.bank_lease()));
    }

    fn refresh_fields(&mut self) {
        let mut fields = vec![
            StatusField {
                key: "queue",
                label: "Queue",
                value: StatusValue::Text(self.queue.status_text().into()),
            },
            StatusField {
                key: "completed",
                label: "Completed this session",
                value: StatusValue::Integer(i64::from(self.completed)),
            },
            StatusField {
                key: "session_deaths",
                label: "Session deaths",
                value: StatusValue::Integer(i64::from(self.deaths)),
            },
        ];
        if let Some(report) = self.queue.path_report() {
            fields.push(StatusField {
                key: "path_validation",
                label: "Path validation",
                value: StatusValue::Text(Arc::clone(report)),
            });
            if let Some(index) = self.active_index {
                static SOURCES: std::sync::LazyLock<[Arc<str>; 3]> =
                    std::sync::LazyLock::new(|| {
                        [
                            Arc::from(PathSource::Bundled.label()),
                            Arc::from(PathSource::Folder.label()),
                            Arc::from(PathSource::Draft.label()),
                        ]
                    });
                let source = self.queue.path_source(index);
                fields.push(StatusField {
                    key: "path_source",
                    label: "Path source",
                    value: StatusValue::Text(Arc::clone(&SOURCES[source as usize])),
                });
            }
        }
        if self.active.is_some()
            && self
                .active_index
                .is_some_and(|index| self.queue.path_is_draft(index))
        {
            static DRAFT_STATUS: std::sync::LazyLock<Arc<str>> =
                std::sync::LazyLock::new(|| Arc::from("Untested draft Path"));
            fields.push(StatusField {
                key: "draft_status",
                label: "Path status",
                value: StatusValue::Text(Arc::clone(&DRAFT_STATUS)),
            });
        }

        if let Some(reason) = self
            .active_index
            .and_then(|index| self.queue.reason(index))
            .or_else(|| {
                self.queue
                    .rows()
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| row.picked && !row.skipped)
                    .find_map(|(index, _)| self.queue.reason(index))
            })
        {
            fields.push(StatusField {
                key: "block_reason",
                label: "Queue block reason",
                value: StatusValue::Text(Arc::from(reason)),
            });
        }
        if self.active.is_none() {
            fields.extend_from_slice(&self.gate_fields);
        }
        self.fields = fields.into();
        if let Some(active) = self.active.as_mut() {
            active.queue_fields = Arc::clone(&self.fields);
            active.dirty = true;
        }
        self.dirty = true;
    }

    fn publish(&mut self, output: &mut dyn NativeOutput, phase: NativePhase) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        let mut fields = self.fields.to_vec();
        fields.push(StatusField {
            key: "deaths",
            label: "Deaths",
            value: StatusValue::Integer(i64::from(self.deaths)),
        });
        let failure = (phase == NativePhase::Blocked).then(|| self.blocked());
        if let Some(failure) = &failure {
            if !fields.iter().any(|field| field.key == "block_reason") {
                fields.push(StatusField {
                    key: "block_reason",
                    label: "Queue block reason",
                    value: StatusValue::Text(Arc::clone(&failure.message)),
                });
            }
            // The active executor is gone by now. The row keeps where it
            // stopped, so a Blocked status names the quest, stage and step
            // instead of only the queue reason.
            if let Some(parked) = self
                .blocked_row()
                .and_then(|index| self.queue.parked(index))
            {
                static UNKNOWN_STAGE: std::sync::LazyLock<Arc<str>> =
                    std::sync::LazyLock::new(|| Arc::from("unknown"));
                static BLOCKED_ACTION: std::sync::LazyLock<Arc<str>> =
                    std::sync::LazyLock::new(|| Arc::from("blocked"));
                fields.extend([
                    StatusField {
                        key: "stage",
                        label: "Stage",
                        value: StatusValue::Text(match &parked.stage {
                            Some(stage) => Arc::clone(stage),
                            None => Arc::clone(&UNKNOWN_STAGE),
                        }),
                    },
                    StatusField {
                        key: "quest_id",
                        label: "Quest ID",
                        value: StatusValue::Text(Arc::clone(&parked.quest)),
                    },
                    StatusField {
                        key: "step_id",
                        label: "Step",
                        value: StatusValue::Text(Arc::clone(&parked.step)),
                    },
                    StatusField {
                        key: "last_failure",
                        label: "Last failure",
                        value: StatusValue::Text(Arc::clone(&parked.failure)),
                    },
                    StatusField {
                        key: "action_state",
                        label: "Action",
                        value: StatusValue::Text(Arc::clone(&BLOCKED_ACTION)),
                    },
                ]);
            }
        }
        if phase == NativePhase::Waiting {
            fields.push(StatusField {
                key: "waiting_for",
                label: "Waiting for",
                value: StatusValue::Text(Arc::from(if self.quest_status_since.is_some() {
                    "quest list from login; no gameplay until observed"
                } else {
                    "host safety hold to clear"
                })),
            });
        }
        output.status(ScriptStatus {
            run: self.run,
            card: CompiledId("Quester"),
            phase,
            active_settings: 1,
            pending_settings: None,
            fields: fields.into(),
            survival: self
                .active
                .as_ref()
                .map_or_else(crate::survival::SurvivalReport::default, |active| {
                    active.survival_report()
                }),
            failure,
        });
    }

    /// The row `blocked()` reports: the first picked, unskipped row with a
    /// reason. The Blocked status reads its parked detail, so the published
    /// fields and the failure message describe the same row.
    fn blocked_row(&self) -> Option<usize> {
        self.queue
            .rows()
            .iter()
            .enumerate()
            .filter(|(_, row)| row.picked && !row.skipped)
            .find(|(index, _)| self.queue.reason(*index).is_some())
            .map(|(index, _)| index)
    }

    fn blocked(&self) -> ScriptFailure {
        if self.quest_status_since.is_some() {
            return ScriptFailure {
                code: Arc::from("quest-status-unobserved"),
                message: Arc::from(
                    "quest list was not observed within 30 seconds: log out and log in normally outside the tutorial (finish it if needed), then start the Quester again",
                ),
            };
        }
        if !self
            .queue
            .rows()
            .iter()
            .any(|row| row.picked && !row.skipped)
        {
            return ScriptFailure {
                code: Arc::from("empty-queue"),
                message: Arc::from(
                    "no quests selected: review Quests and Skip in Script prefs; empty Quests selects all released quests, then start the Quester again",
                ),
            };
        }
        let reported = self.blocked_row();
        let reason = reported
            .and_then(|index| self.queue.reason(index))
            .unwrap_or("no eligible selected quest");
        let status = reported
            .and_then(|index| self.queue.status(index))
            .unwrap_or(QueueStatus::Blocked);
        // A requirement block can be changed in Script prefs; a parked run
        // (a refused walk, a failed action) can't, so don't send the user there.
        let recovery = if status == QueueStatus::Blocked {
            "review Quests/Skip and requirements in Script prefs, resolve the condition, then start the Quester again"
        } else {
            "resolve the condition, then start the Quester again"
        };
        ScriptFailure {
            code: Arc::from("queue-blocked"),
            message: format!("{reason}; {recovery}").into(),
        }
    }

    fn activate(&mut self, tick: &mut NativeTick<'_>, path: Arc<CompiledPath>) {
        let index = self.active_index.expect("preparing queue row");
        let result = super::eligibility::evaluate(&path, &tick.cx.snapshot(), &self.quests);
        self.gate_fields = skill_status_fields(&result.skill_gates);
        match result.state {
            super::eligibility::Eligibility::Done => self.queue.mark_done(index),
            super::eligibility::Eligibility::Blocked(reasons) => {
                self.queue.mark_blocked(
                    index,
                    reasons
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join("; ")
                        .into(),
                );
            }
            super::eligibility::Eligibility::Ready => {
                self.queue.mark_running(index);
                let mut active = Quester::new(
                    self.run,
                    path,
                    Arc::clone(&self.selected),
                    Arc::clone(&self.quests),
                    Arc::clone(&self.banks),
                );
                tick.output.log(
                    api::hostlog::Level::Info,
                    &format!(
                        "Quester Start: Path {} source={} digest={} step_comment={:?}",
                        active.path.id.0,
                        self.queue.path_source(index).label(),
                        super::registry::digest_text(&active.path.digest),
                        active
                            .current_step()
                            .and_then(|step| step.comment.as_deref())
                            .unwrap_or(""),
                    ),
                );
                active.choices = self.choices;
                active.prior_deaths = self.deaths;
                active.max_deaths = self.max_deaths;
                active.anchor = self.anchor;
                active.death = DeathLatch::from_watermark(tick.cx.retained().quester().death_seq);
                // A new Path is a new NPC-pin scope: the previous Path's pin
                // stays in the slot's retained cell until this clears it.
                active.new_npc_scope(tick);
                active.required_vs_live = skill_status_fields(&result.skill_gates);
                active.tested_stats_warning = match active.path.tested_stats.as_deref() {
                    None => Arc::from("No qualified stats recorded"),
                    Some(tested) => {
                        let stats = tick.cx.snapshot().stats();
                        tested
                            .iter()
                            .filter_map(|minimum| {
                                let live = stats.as_ref().and_then(|stats| {
                                    stats.value.iter().find(|stat| {
                                        stat.used && stat.index == i32::from(minimum.skill)
                                    })
                                });
                                match live {
                                    Some(stat) if stat.base >= i32::from(minimum.level) => None,
                                    Some(stat) => Some(format!(
                                        "{}: live {} below tested {}",
                                        stat.name, stat.base, minimum.level
                                    )),
                                    None => Some(format!(
                                        "skill {}: live unobserved, tested {}",
                                        minimum.skill, minimum.level
                                    )),
                                }
                            })
                            .collect::<Vec<_>>()
                            .join("; ")
                            .into()
                    }
                };
                self.active = Some(Box::new(active));
            }
        }
        self.refresh_fields();
    }
    fn prepare_pair_role(
        &mut self,
        index: usize,
        tick: &mut NativeTick<'_>,
    ) -> Poll<Result<super::pair::Gang, ActionError>> {
        if let Some((selected, gang)) = self.pair_selection {
            if selected == index {
                return Poll::Ready(Ok(gang));
            }
        }
        match self.gang_reader.poll(tick, &self.quests) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok(observed)) => {
                let gang = match observed {
                    Knowledge::Known(Some(gang)) => {
                        if self.queue.gang.is_some_and(|declared| declared != gang) {
                            return Poll::Ready(Err(super::pair::PairError::WrongGang.action()));
                        }
                        gang
                    }
                    Knowledge::Known(None) => {
                        let Some(gang) = self.queue.gang else {
                            return Poll::Ready(Err(ActionError::Blocked(Arc::from(
                                "choose an irreversible gang explicitly for this unjoined account",
                            ))));
                        };
                        gang
                    }
                    _ => return Poll::Ready(Err(super::pair::PairError::UnknownGang.action())),
                };
                self.pair_selection = Some((index, gang));
                Poll::Ready(Ok(gang))
            }
        }
    }
}

impl Script for QueuedQuester {
    fn pair_settings(&self) -> Option<super::pair::PairSettings> {
        Some(super::pair::PairSettings {
            partner: self.queue.partner_account.clone(),
            gang: self.queue.gang,
        })
    }
    fn pair_binding(&self) -> Option<super::pair::PairBinding<'_>> {
        self.active
            .as_ref()
            .and_then(|active| active.pair_binding())
    }
    fn tick(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        if self.run != tick.cx.run() {
            self.run = tick.cx.run();
            self.gang_reader.cancel();
            self.pair_selection = None;
            self.queue.refresh_blocked();
            self.quest_status_since = None;
            self.refresh_fields();
        }
        if !tick.cx.eligible {
            if let Some(active) = self.active.as_mut() {
                active.watchdog = Watchdog::default();
            }
            self.publish(tick.output, NativePhase::Waiting);
            return Ok(ScriptFlow::Continue);
        }
        // Baseline old chat once at Start, before the off-pump Path compile.
        // A recreated card instead keeps the prior watermark, including deaths
        // received while its old instance was absent.
        if tick.cx.retained().quester().death_seq.is_none() {
            let mut baseline = DeathLatch::default();
            baseline.observe(tick.cx.snapshot());
            tick.cx.retained().quester().death_seq = baseline.watermark();
        }
        let closing = self.settle_owed_bank(tick);
        self.sync_bank_lease(tick);
        if closing {
            self.publish(tick.output, NativePhase::Waiting);
            return Ok(ScriptFlow::Continue);
        }
        if let Some(active) = self.active.as_mut() {
            let flow = active.tick(tick)?;
            self.anchor = active.anchor;
            tick.cx.retained().quester().anchor = self.anchor;
            self.reclaim_bank();
            self.sync_bank_lease(tick);
            match &flow {
                ScriptFlow::Continue => return Ok(ScriptFlow::Continue),
                ScriptFlow::Blocked(failure)
                    if matches!(failure.code.as_ref(), "manual-movement" | "max-deaths") =>
                {
                    return Ok(flow);
                }
                ScriptFlow::Complete | ScriptFlow::Blocked(_) => {
                    let active = self.active.take().expect("active quest");
                    let index = self.active_index.expect("active queue row");
                    self.deaths = self.deaths.saturating_add(active.deaths);
                    match flow {
                        ScriptFlow::Complete => {
                            self.queue.mark_done(index);
                            self.completed = self.completed.saturating_add(1);
                            self.anchor = None;
                            self.queue.refresh_blocked();
                        }
                        ScriptFlow::Blocked(failure) => {
                            // The executor is dropped here; keep where it
                            // stopped so the queue-level Blocked status still
                            // names the stage and step that parked it.
                            self.queue.mark_parked(
                                index,
                                super::queue::ParkedRun {
                                    quest: Arc::clone(&active.path.id.0),
                                    stage: active.stage.as_ref().map(|stage| Arc::clone(&stage.0)),
                                    step: active
                                        .parked_step
                                        .as_ref()
                                        .map(|parked| Arc::clone(&parked.id))
                                        .or_else(|| {
                                            active.current_step().map(|step| Arc::clone(&step.id.0))
                                        })
                                        .unwrap_or_else(|| {
                                            static EMPTY_STEP: std::sync::LazyLock<Arc<str>> =
                                                std::sync::LazyLock::new(|| Arc::from(""));
                                            Arc::clone(&EMPTY_STEP)
                                        }),
                                    failure: Arc::clone(&failure.message),
                                },
                            );
                        }
                        ScriptFlow::Continue => unreachable!(),
                    }
                    self.refresh_fields();
                    self.sync_retained(tick);
                }
            }
        }
        if !self
            .queue
            .rows()
            .iter()
            .any(|row| row.picked && !row.skipped)
        {
            self.publish(tick.output, NativePhase::Blocked);
            return Ok(ScriptFlow::Blocked(self.blocked()));
        }
        // Login publishes the quest-list family separately from the scene.
        // Unknown evidence is not an ineligible quest: retain admission until
        // it arrives, without compiling paths or emitting gameplay effects.
        if self.queue.next_candidate().is_some() && tick.cx.snapshot().quest_statuses().is_none() {
            let now = tick.cx.active_now();
            if self.quest_status_since.is_none() {
                self.quest_status_since = Some(now);
                self.dirty = true;
            }
            let since = self.quest_status_since.expect("quest observation wait");
            if now.saturating_sub(since) >= QUEUE_QUEST_STATUS_WAIT {
                self.dirty = true;
                self.publish(tick.output, NativePhase::Blocked);
                return Ok(ScriptFlow::Blocked(self.blocked()));
            }
            self.publish(tick.output, NativePhase::Waiting);
            return Ok(ScriptFlow::Continue);
        }
        if self.quest_status_since.take().is_some() {
            self.refresh_fields();
        }
        if self
            .preparing
            .as_ref()
            .is_some_and(|worker| worker.is_finished())
        {
            let result = self.preparing.take().expect("finished preparation").join();
            match result {
                Ok(Ok(path)) => self.activate(tick, path),
                failure => {
                    let reason = match failure {
                        Ok(Err(reason)) => reason,
                        Err(error) => Arc::from(format!("Path compiler worker: {error}")),
                        Ok(Ok(_)) => unreachable!(),
                    };
                    self.queue
                        .mark_blocked(self.active_index.expect("preparing row"), reason);
                    self.refresh_fields();
                }
            }
            self.publish(tick.output, NativePhase::Working);
            return Ok(ScriptFlow::Continue);
        }
        if self.preparing.is_some() {
            self.publish(tick.output, NativePhase::Preparing);
            return Ok(ScriptFlow::Continue);
        }
        if let Some(index) = self.queue.next_candidate() {
            let paired = super::pair::PairQuest::from_path(
                self.queue.id(index).expect("selected queue row"),
            )
            .is_some();
            let gang = if paired {
                match self.prepare_pair_role(index, tick) {
                    Poll::Pending => {
                        self.publish(tick.output, NativePhase::Waiting);
                        return Ok(ScriptFlow::Continue);
                    }
                    Poll::Ready(Ok(gang)) => Some(gang),
                    Poll::Ready(Err(error)) => {
                        self.queue.mark_blocked(
                            index,
                            Arc::from(format!("partner admission: {error:?}")),
                        );
                        self.refresh_fields();
                        return Ok(ScriptFlow::Continue);
                    }
                }
            } else {
                None
            };
            let id: Arc<str> = Arc::from(self.queue.id(index).expect("selected queue row"));
            // The operator's rows are leased here, on the slot thread, from
            // the bound state capability; the compile runs off the pump
            // with that immutable snapshot. A cold domain waits a tick; a
            // refused loadouts file does not repair itself on a tick, so the
            // Path is blocked with the reason instead.
            let operator = match tick.operator_loadouts() {
                Ok(operator) => operator,
                Err(code @ api::local_state::ErrorCode::NotReady { .. }) => {
                    tick.output.log(
                        api::hostlog::Level::Info,
                        &format!("quester queue: Path {id} waits for operator loadouts: {code}"),
                    );
                    self.publish(tick.output, NativePhase::Waiting);
                    return Ok(ScriptFlow::Continue);
                }
                Err(code) => {
                    self.queue
                        .mark_blocked(index, Arc::from(format!("operator loadouts: {code}")));
                    self.refresh_fields();
                    return Ok(ScriptFlow::Continue);
                }
            };
            let bytes = self.queue.path_bytes(index);
            let selected = Arc::clone(&self.selected);
            let quests = Arc::clone(&self.quests);
            let nav = tick.frame().compiled().nav.cloned();
            self.active_index = Some(index);
            let input = PreparationInput::new(
                self.run.run,
                bytes.as_ref().map_or(0, |source| source.as_ref().len()),
                2 * 1024 * 1024,
                2 * 1024 * 1024,
            );
            let slot = SlotKey::from_incarnation(self.run.slot);
            let worker = match (input, slot) {
                (Ok(input), Some(slot)) => preparation::submit(
                    PreparationKind::Profile,
                    Scope::Slot(slot),
                    input.with_quester_progress_compile(),
                    move |cap| {
                        let bytes = bytes
                            .ok_or_else(|| Arc::<str>::from(format!("Path {id} is unavailable")))?;
                        let compiled = super::compile::compile_path_for_gang(
                            bytes.as_ref(),
                            &selected,
                            &quests,
                            cap,
                            gang,
                            &operator,
                            nav.as_ref()
                                .and_then(nav_planner::contract::NavLease::zones),
                        );
                        compiled.map_err(|error| {
                            let detail =
                                error.detail.as_deref().unwrap_or("Path compilation failed");
                            Arc::from(match &error.step {
                                Some(step) => format!("{} [{}]: {detail}", error.code, step.0),
                                None => format!("{}: {detail}", error.code),
                            })
                        })
                    },
                ),
                (Err(error), _) => Err(error.into()),
                (_, None) => {
                    self.queue
                        .mark_blocked(index, "Path preparation: slot not bound".into());
                    self.refresh_fields();
                    self.dirty = true;
                    self.publish(tick.output, NativePhase::Preparing);
                    return Ok(ScriptFlow::Continue);
                }
            };
            match worker {
                Ok(worker) => {
                    tick.output.log(
                        api::hostlog::Level::Info,
                        &format!(
                            "quester queue: preparing next Path {}",
                            self.queue.id(index).expect("selected queue row")
                        ),
                    );
                    self.preparing = Some(worker);
                }
                Err(preparation::PreparationError::Refused(api::work::SubmissionRefusal::Full)) => {
                    // No Path failed. The bounded queue retains this candidate
                    // and the next game tick retries admission without blocking.
                    self.active_index = None;
                }
                Err(error) => {
                    self.queue
                        .mark_blocked(index, Arc::from(format!("Path preparation: {error}")));
                    self.refresh_fields();
                }
            }
            self.dirty = true;
            self.publish(tick.output, NativePhase::Preparing);
            return Ok(ScriptFlow::Continue);
        }
        self.dirty = true;
        if self.queue.all_done() {
            self.publish(tick.output, NativePhase::Complete);
            // Completion ends the allowance just like Stop. A later operator
            // Start can reuse the slot, but must not inherit this finished run.
            *tick.cx.retained().quester() = super::QuesterRetained::default();
            Ok(ScriptFlow::Complete)
        } else {
            self.publish(tick.output, NativePhase::Blocked);
            Ok(ScriptFlow::Blocked(self.blocked()))
        }
    }

    fn interrupt(&mut self, event: Interrupt) {
        self.gang_reader.cancel();
        self.pair_selection = None;
        if !matches!(event, Interrupt::Hold(_)) {
            self.owed_closer.cancel();
        }
        if let Some(active) = self.active.as_mut() {
            active.interrupt(event);
        }
        self.reclaim_bank();
    }

    fn on_stop(&mut self, reason: StopReason) {
        self.gang_reader.cancel();
        self.pair_selection = None;
        if let Some(preparing) = &mut self.preparing {
            preparing.cancel(Cancellation::Operator);
        }
        if let Some(active) = self.active.as_mut() {
            active.on_stop(reason);
        }
    }
    fn on_stop_with_output(&mut self, reason: StopReason, output: &mut dyn NativeOutput) {
        if let Some(active) = self.active.as_mut() {
            active.on_stop_with_output(reason, output);
        }
    }

    fn on_random(&mut self, event: &DetectedRandom) -> RandomClaim {
        self.gang_reader.cancel();
        self.pair_selection = None;
        let claim = self
            .active
            .as_mut()
            .map_or(RandomClaim::Host, |active| active.on_random(event));
        self.reclaim_bank();
        claim
    }

    fn recovery_anchor(&self) -> Option<api::WorldTile> {
        self.active
            .as_ref()
            .and_then(|active| active.recovery_anchor())
            .or(self.anchor)
    }
    fn waits_for_evidence(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| active.waits_for_evidence())
    }
    fn prayer_cleanup(&self) -> RaisedPrayers {
        self.active
            .as_ref()
            .map_or_else(RaisedPrayers::empty, |active| active.prayer_cleanup())
    }

    fn read_journal(&mut self) -> Result<(), ScriptFailure> {
        if let Some(active) = self.active.as_mut() {
            active.read_journal()
        } else {
            Err(ScriptFailure {
                code: Arc::from("no-active-quest"),
                message: Arc::from("No active quest to read"),
            })
        }
    }
}
