//! Quester v2 runner: upfront 1-scan preflight, transmitted & non-transmitted
//! rev-289 stage tracking (with 1-time journal resume), per-account UI
//! publishing, and Neural PvE combat delegation.

use super::bank_scan::{BankScan, ScanPoll};
use super::card::{PreparedV2, CARD};
use super::exec::{latest_chat_seq, should_skip, start_step, StepCtx, StepExec, StepPoll};
use super::passive_eat::PassiveEat;
use super::schema::{QuestDoc, QuestStep};
use super::ui_state::{clear_ui_state, publish_ui_state, QuesterUiSnapshot};
use crate::acquire::dag::SnapshotQuests;
use crate::native::{
    ActionError, ActionHandle, NativePhase, NativeTick, Script, ScriptFailure, ScriptFlow,
    ScriptStatus, StatusField, StatusValue, StopReason, WalkBit, WalkOptions,
};
use crate::prep::preflight::{self, PreflightVerdict, PreflightWorld};
use crate::quest_journal::{JournalMachine, JournalRequest};
use api::game_data::{SelectedGameData, Transmission};
use api::named_banks::NamedBankFacts;
use api::quest_facts::QuestCatalog;
use api::snapshot::{QuestListStatus, SnapshotView};
use std::sync::Arc;
use std::task::Poll;

#[derive(Clone, Copy)]
struct UiFlags {
    running: bool,
    in_combat: bool,
    neural: bool,
}

const UI_RUNNING: UiFlags = UiFlags {
    running: true,
    in_combat: false,
    neural: false,
};
const UI_STOPPED: UiFlags = UiFlags {
    running: false,
    in_combat: false,
    neural: false,
};

#[derive(PartialEq, Eq)]
enum ProgressRead {
    Waiting,
    Complete,
    Transmitted(i32),
    NotStarted,
    InProgressLocal,
}

pub struct QuesterV2 {
    run: api::selected::RunKey,
    settings_revision: u64,
    queue: Vec<Arc<QuestDoc>>,
    walk_opts: WalkOptions,
    selected: Arc<SelectedGameData>,
    banks: Arc<NamedBankFacts>,
    quest_catalog: Arc<QuestCatalog>,
    account: String,
    quest_index: usize,
    preflight_ok: bool,
    bank_scan: Option<BankScan>,
    journal_probe: Option<ActionHandle<JournalMachine>>,
    journal_synced: bool,
    seq_index: usize,
    active_seq_index: Option<usize>,
    last_stage: Option<i32>,
    step_index: usize,
    step_chat_seq: i32,
    seq_end_tick: Option<u64>,
    seq_retries: u8,
    step_rewinds: u8,
    active_step: Option<StepExec>,
    shortages: Vec<String>,
    passive_eat: PassiveEat,
}

impl QuesterV2 {
    pub(super) fn from_prepared(run: api::selected::RunKey, prepared: &PreparedV2) -> Self {
        Self {
            run,
            settings_revision: prepared.settings_revision,
            queue: prepared.docs.clone(),
            walk_opts: prepared.walk_opts,
            selected: Arc::clone(&prepared.selected),
            banks: Arc::clone(&prepared.banks),
            quest_catalog: Arc::clone(&prepared.quest_catalog),
            account: String::new(),
            quest_index: 0,
            preflight_ok: false,
            bank_scan: None,
            journal_probe: None,
            journal_synced: false,
            seq_index: 0,
            active_seq_index: None,
            last_stage: None,
            step_index: 0,
            step_chat_seq: 0,
            seq_end_tick: None,
            seq_retries: 0,
            step_rewinds: 0,
            active_step: None,
            shortages: Vec::new(),
            passive_eat: PassiveEat::new(),
        }
    }

    fn current_doc(&self) -> Option<&Arc<QuestDoc>> {
        self.queue.get(self.quest_index)
    }

    fn read_progress(&self, doc: &QuestDoc, snapshot: &SnapshotView<'_>) -> ProgressRead {
        let Some(row) = find_quest_row(&self.selected, doc) else {
            return ProgressRead::Waiting;
        };
        let local_fallback = self.journal_synced && self.seq_index > 0;
        if let Some(read) = read_list_status(row, snapshot) {
            return if read == ProgressRead::Waiting && local_fallback {
                ProgressRead::InProgressLocal
            } else {
                read
            };
        }
        if row.transmission != Transmission::PostedByContent {
            if local_fallback {
                return ProgressRead::InProgressLocal;
            }
            if snapshot.quest_statuses().is_some() {
                return ProgressRead::NotStarted;
            }
            return ProgressRead::Waiting;
        }
        read_varp_progress(doc, row.varp_id, snapshot)
    }

    fn publish_ui(&self, task: &str, flags: UiFlags) {
        if self.account.is_empty() {
            return;
        }
        let doc = self.current_doc();
        let (step_total, comment, remaining) = self.stage_ui_fields(doc);
        let queue = self
            .queue
            .iter()
            .skip(self.quest_index)
            .map(|d| d.display.clone())
            .collect();
        publish_ui_state(
            &self.account,
            QuesterUiSnapshot {
                active_quest_id: doc.map(|d| d.id.clone()),
                active_quest_display: doc.map(|d| d.display.clone()),
                stage: self.last_stage,
                step_index: self.step_index,
                step_total,
                current_task: task.to_owned(),
                comment,
                running: flags.running,
                in_combat: flags.in_combat,
                neural_combat: flags.neural,
                preflight_shortages: self.shortages.clone(),
                remaining_tasks: remaining,
                queue,
            },
        );
    }

    fn stage_ui_fields(&self, doc: Option<&Arc<QuestDoc>>) -> (usize, String, Vec<String>) {
        let Some(d) = doc else {
            return (0, String::new(), Vec::new());
        };
        let Some(seq) = d.sequences.get(self.seq_index) else {
            return (0, String::new(), Vec::new());
        };
        let rem = seq
            .steps
            .iter()
            .skip(self.step_index)
            .map(|s| s.summary())
            .collect();
        let comment = seq
            .steps
            .get(self.step_index)
            .and_then(|s| s.comment())
            .or(seq.comment.as_deref())
            .unwrap_or("")
            .to_owned();
        (seq.steps.len(), comment, rem)
    }

    fn evaluate_preflight(&self, doc: &QuestDoc, tick: &NativeTick<'_>) -> PreflightVerdict {
        let snapshot = tick.cx.snapshot();
        let spec = doc.to_preflight_spec(&self.selected);
        let quests = SnapshotQuests {
            data: Some(self.selected.as_ref()),
            statuses: snapshot.quest_statuses().map(|r| r.value),
        };
        let quest_points = read_quest_points(&snapshot);
        let world = PreflightWorld {
            data: &self.selected,
            recipes: None,
            gather: None,
            stats: snapshot.stats().map_or(&[][..], |r| r.value),
            quests: Some(&quests),
            quest_points,
            members: snapshot.world().is_some_and(|w| w.value.members),
            allow_wilderness: self.walk_opts.allow_wilderness == WalkBit::Allow,
            wilderness: tick.cx.wilderness(),
            walk: self.walk_opts,
            evidence: tick.cx.evidence(),
        };
        preflight::evaluate(&spec, &snapshot.stock(), world)
    }

    fn run_preflight(
        &mut self,
        doc: &QuestDoc,
        tick: &mut NativeTick<'_>,
    ) -> Result<Option<ScriptFlow>, ScriptFailure> {
        if self.poll_bank_scan(tick)? {
            return Ok(Some(ScriptFlow::Continue));
        }
        match self.evaluate_preflight(doc, tick) {
            PreflightVerdict::Ready(_) => {
                self.preflight_ok = true;
                self.shortages.clear();
                Ok(None)
            }
            PreflightVerdict::NeedsBankScan => {
                self.start_bank_scan(tick)?;
                Ok(Some(ScriptFlow::Continue))
            }
            PreflightVerdict::Blocked { shortages } => {
                self.shortages = shortages.iter().map(ToString::to_string).collect();
                let joined = self.shortages.join("; ");
                self.publish_ui(&format!("Preflight blocked: {joined}"), UI_STOPPED);
                Ok(Some(ScriptFlow::Blocked(ScriptFailure {
                    code: "preflight-shortage".into(),
                    message: Arc::from(joined),
                })))
            }
        }
    }

    fn poll_bank_scan(&mut self, tick: &mut NativeTick<'_>) -> Result<bool, ScriptFailure> {
        let Some(mut scan) = self.bank_scan.take() else {
            return Ok(false);
        };
        match scan.poll(self.walk_opts, tick) {
            Ok(ScanPoll::Working(msg)) => {
                self.bank_scan = Some(scan);
                self.publish_ui(msg, UI_RUNNING);
                Ok(true)
            }
            Ok(ScanPoll::Done) => Ok(false),
            Err(err) if is_transient_action_err(&err) => {
                self.bank_scan = Some(scan);
                Ok(true)
            }
            Err(err) => Err(action_to_failure(err)),
        }
    }

    fn start_bank_scan(&mut self, tick: &mut NativeTick<'_>) -> Result<(), ScriptFailure> {
        if tick.cx.snapshot().here().is_none() || !tick.cx.may_continue_this_tick() {
            self.publish_ui("Waiting for player position...", UI_RUNNING);
            return Ok(());
        }
        match BankScan::begin(&self.banks, self.walk_opts, tick) {
            Ok(scan) => {
                self.bank_scan = Some(scan);
                self.publish_ui("Selecting nearest reachable bank...", UI_RUNNING);
                Ok(())
            }
            Err(err) if is_transient_action_err(&err) => Ok(()),
            Err(err) => Err(action_to_failure(err)),
        }
    }

    fn poll_journal_resume(
        &mut self,
        doc: &QuestDoc,
        tick: &mut NativeTick<'_>,
    ) -> Result<bool, ScriptFailure> {
        if self.journal_synced {
            return Ok(false);
        }
        let has_markers = doc.sequences.iter().any(|s| !s.journal_markers.is_empty());
        if !has_markers {
            self.journal_synced = true;
            self.seq_index = usize::from(doc.sequences.len() > 1);
            return Ok(false);
        }
        if let Some(handle) = self.journal_probe.take() {
            return match tick.actions.poll(&handle, &mut tick.cx) {
                Poll::Pending => {
                    self.journal_probe = Some(handle);
                    self.publish_ui("Reading quest journal to resume...", UI_RUNNING);
                    Ok(true)
                }
                Poll::Ready(Ok(read)) => {
                    self.seq_index = match_journal_sequence(doc, &read.lines);
                    self.journal_synced = true;
                    Ok(false)
                }
                Poll::Ready(Err(_)) => {
                    self.seq_index = usize::from(doc.sequences.len() > 1);
                    self.journal_synced = true;
                    Ok(false)
                }
            };
        }
        let req = JournalRequest {
            quest: api::selected::FactKey::new(&doc.id),
            facts: Arc::clone(&self.quest_catalog),
            modal_close: crate::interact::ModalCloseCapability::any_open_root(),
        };
        if let Ok(handle) = tick.actions.begin::<JournalMachine>(req, &mut tick.cx) {
            self.journal_probe = Some(handle);
            self.publish_ui("Reading quest journal to resume...", UI_RUNNING);
            return Ok(true);
        }
        self.journal_synced = true;
        Ok(false)
    }

    fn emit_status(&self, tick: &mut NativeTick<'_>, summary: &str) {
        tick.output.status(ScriptStatus {
            run: self.run,
            card: CARD.id,
            phase: NativePhase::Working,
            active_settings: self.settings_revision,
            pending_settings: None,
            fields: Arc::from([StatusField {
                key: "step",
                label: "Step",
                value: StatusValue::Text(Arc::from(summary)),
            }]),
            survival: Default::default(),
            failure: None,
        });
    }

    fn advance_quest_complete(&mut self, display: &str) {
        self.quest_index += 1;
        self.preflight_ok = false;
        self.journal_probe = None;
        self.journal_synced = false;
        self.seq_index = 0;
        self.active_seq_index = None;
        self.last_stage = None;
        self.step_index = 0;
        self.step_chat_seq = 0;
        self.seq_end_tick = None;
        self.seq_retries = 0;
        self.active_step = None;
        self.publish_ui(&format!("Completed {display}"), UI_RUNNING);
    }

    fn sync_account(&mut self, tick: &NativeTick<'_>) {
        if let Some(acct) = tick.output.account().filter(|a| !a.is_empty()) {
            if self.account != acct {
                acct.clone_into(&mut self.account);
            }
            return;
        }
        if self.account.is_empty() {
            if let Some(name) = tick
                .cx
                .snapshot()
                .local_player()
                .and_then(|lp| lp.value.player.actor.name.as_deref())
                .filter(|n| !n.is_empty())
            {
                name.clone_into(&mut self.account);
            }
        }
    }

    fn resolve_step<'a>(
        &mut self,
        doc: &'a QuestDoc,
        varp_value: Option<i32>,
        snapshot: &SnapshotView<'_>,
        now_tick: u64,
    ) -> Result<Option<&'a QuestStep>, ScriptFailure> {
        if let Some(stage) = varp_value {
            self.last_stage = Some(stage);
            let idx = doc
                .sequences
                .iter()
                .position(|s| s.matches_stage(stage))
                .ok_or_else(|| missing_stage_error(&doc.display, stage))?;
            if self.active_seq_index != Some(idx) {
                self.active_seq_index = Some(idx);
                self.seq_index = idx;
                self.step_index = 0;
                self.step_chat_seq = latest_chat_seq(snapshot);
                self.seq_end_tick = None;
                self.seq_retries = 0;
                self.step_rewinds = 0;
                self.active_step = None;
            }
        }
        let Some(seq) = doc.sequences.get(self.seq_index) else {
            return Ok(None);
        };
        self.last_stage = Some(varp_value.unwrap_or(seq.stage));
        while let Some(step) = seq.steps.get(self.step_index) {
            let can_interrupt = self
                .active_step
                .as_ref()
                .is_none_or(|active| active.can_skip_now(snapshot));
            let can_skip = can_interrupt
                && step.skip_if().is_some_and(|s| {
                    should_skip(s, snapshot, &self.selected, varp_value, self.step_chat_seq)
                });
            if can_skip {
                self.active_step = None;
                self.seq_end_tick = None;
                self.step_index += 1;
                continue;
            }
            return Ok(Some(step));
        }
        self.advance_after_sequence(doc, varp_value.is_none(), now_tick, snapshot)?;
        Ok(None)
    }

    fn advance_after_sequence(
        &mut self,
        doc: &QuestDoc,
        local_mode: bool,
        now_tick: u64,
        snapshot: &SnapshotView<'_>,
    ) -> Result<(), ScriptFailure> {
        const SEQ_SETTLE_TICKS: u64 = 20;
        const MAX_SEQ_RETRIES: u8 = 3;
        self.active_step = None;
        if local_mode && self.seq_index + 1 < doc.sequences.len() {
            self.seq_index += 1;
            self.step_index = 0;
            self.step_chat_seq = latest_chat_seq(snapshot);
            self.seq_end_tick = None;
            self.seq_retries = 0;
            return Ok(());
        }
        if local_mode && self.is_non_tab_miniquest(doc, snapshot) {
            self.advance_quest_complete(&doc.display);
            return Ok(());
        }
        let ended = *self.seq_end_tick.get_or_insert(now_tick);
        if now_tick.saturating_sub(ended) < SEQ_SETTLE_TICKS {
            return Ok(());
        }
        self.seq_retries = self.seq_retries.saturating_add(1);
        if self.seq_retries > MAX_SEQ_RETRIES {
            return Err(ScriptFailure {
                code: "stage-did-not-advance".into(),
                message: Arc::from(format!(
                    "{}: sequence {} finished but quest stage did not advance",
                    doc.display, self.seq_index
                )),
            });
        }
        self.step_index = 0;
        self.step_chat_seq = latest_chat_seq(snapshot);
        self.seq_end_tick = None;
        Ok(())
    }

    fn handle_step_err(
        &mut self,
        step: &QuestStep,
        err: ActionError,
        tick: &mut NativeTick<'_>,
    ) -> Result<ScriptFlow, ScriptFailure> {
        if is_transient_action_err(&err) {
            return Ok(ScriptFlow::Continue);
        }
        if let (ActionError::Blocked(_), Some(target)) = (&err, step.rewind_to()) {
            if target < self.step_index && self.step_rewinds < 8 {
                self.step_rewinds = self.step_rewinds.saturating_add(1);
                self.active_step = None;
                self.step_index = target;
                self.seq_end_tick = None;
                tick.note_progress();
                return Ok(ScriptFlow::Continue);
            }
        }
        Err(action_to_failure(err))
    }

    fn drive_step(
        &mut self,
        doc: &QuestDoc,
        step: &QuestStep,
        tick: &mut NativeTick<'_>,
    ) -> Result<ScriptFlow, ScriptFailure> {
        let suppress_eat = matches!(step, QuestStep::Wait { no_eat: true, .. })
            || matches!(
                self.active_step.as_ref(),
                Some(StepExec::Combat(c)) if c.is_actively_fighting()
            );
        let in_dialogue = matches!(
            self.active_step.as_ref(),
            Some(StepExec::Talk(t)) if t.clicked_tick.is_some() || t.dialogue.is_some()
        );
        if self
            .passive_eat
            .poll(&self.selected, doc, suppress_eat, in_dialogue, tick)
        {
            return Ok(ScriptFlow::Continue);
        }
        let ctx = StepCtx {
            selected: &self.selected,
            banks: &self.banks,
            walk_opts: step_walk_opts(self.walk_opts, step, &doc.id),
            must_keep: &doc.must_keep,
            quest_items: &doc.items,
        };
        if self.active_step.is_none() {
            match start_step(step, tick, ctx) {
                Ok(exec) => self.active_step = Some(exec),
                Err(err) => return self.handle_step_err(step, err, tick),
            }
        }
        let summary = step.summary();
        let poll = match self
            .active_step
            .as_mut()
            .expect("active_step initialized")
            .poll(tick, ctx)
        {
            Ok(poll) => poll,
            Err(err) => return self.handle_step_err(step, err, tick),
        };
        match poll {
            StepPoll::Working { in_combat, neural } => {
                self.emit_status(tick, &summary);
                self.publish_ui(
                    &summary,
                    UiFlags {
                        running: true,
                        in_combat,
                        neural,
                    },
                );
            }
            StepPoll::Done => {
                self.active_step = None;
                self.step_index += 1;
                self.seq_end_tick = None;
                tick.note_progress();
                self.publish_ui(&summary, UI_RUNNING);
            }
        }
        Ok(ScriptFlow::Continue)
    }
}

impl Script for QuesterV2 {
    fn tick(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        self.sync_account(tick);
        let Some(doc) = self.current_doc().cloned() else {
            self.publish_ui("Queue complete", UI_STOPPED);
            return Ok(ScriptFlow::Complete);
        };
        if !self.preflight_ok {
            if !snapshot_hydrated(&tick.cx.snapshot()) {
                self.publish_ui("Waiting for login state...", UI_RUNNING);
                return Ok(ScriptFlow::Continue);
            }
            if let Some(flow) = self.run_preflight(&doc, tick)? {
                return Ok(flow);
            }
        }
        let Some(varp_value) = self.prepare_progress(&doc, tick)? else {
            return Ok(ScriptFlow::Continue);
        };
        let now_tick = tick.cx.evidence().tick;
        let snapshot = tick.cx.snapshot();
        match self.resolve_step(&doc, varp_value, &snapshot, now_tick) {
            Err(failure) => Ok(ScriptFlow::Blocked(failure)),
            Ok(None) => Ok(ScriptFlow::Continue),
            Ok(Some(step)) => self.drive_step(&doc, step, tick),
        }
    }

    fn on_stop(&mut self, reason: StopReason) {
        match reason {
            StopReason::Operator | StopReason::Replaced | StopReason::Removed => {
                clear_ui_state(&self.account);
            }
            StopReason::Completed | StopReason::Error => {
                self.publish_ui("Stopped", UI_STOPPED);
            }
        }
    }

    #[cfg(feature = "neural-combat")]
    fn neural_combat_token(&self) -> Option<u64> {
        match self.active_step.as_ref() {
            Some(StepExec::Combat(runner)) => runner.neural_token(),
            _ => None,
        }
    }

    #[cfg(feature = "neural-combat")]
    fn neural_combat_offer(&self) -> Option<crate::neural_combat::NativeCombatNeuralOffer> {
        match self.active_step.as_ref() {
            Some(StepExec::Combat(runner)) => runner.neural_offer(),
            _ => None,
        }
    }

    #[cfg(feature = "neural-combat")]
    fn begin_neural_combat(&mut self, token: u64) -> bool {
        match self.active_step.as_mut() {
            Some(StepExec::Combat(runner)) => runner.begin_neural(token),
            _ => false,
        }
    }

    #[cfg(feature = "neural-combat")]
    fn decline_neural_combat(&mut self, token: u64) {
        if let Some(StepExec::Combat(runner)) = self.active_step.as_mut() {
            runner.decline_neural(token);
        }
    }

    #[cfg(feature = "neural-combat")]
    fn finish_neural_combat(
        &mut self,
        token: u64,
        outcome: crate::neural_combat::NeuralOutcome,
        _ticks: u32,
        _error: Option<String>,
    ) -> bool {
        match self.active_step.as_mut() {
            Some(StepExec::Combat(runner)) => runner.finish_neural(token, outcome, &self.selected),
            _ => false,
        }
    }
}

fn match_journal_sequence(doc: &QuestDoc, lines: &[Arc<str>]) -> usize {
    for (idx, seq) in doc.sequences.iter().enumerate().rev() {
        for marker in &seq.journal_markers {
            if journal_contains(lines, marker) {
                return idx;
            }
        }
    }
    usize::from(doc.sequences.len() > 1)
}

fn journal_contains(lines: &[Arc<str>], marker: &str) -> bool {
    let needle = marker.to_ascii_lowercase();
    lines
        .iter()
        .any(|l| l.to_ascii_lowercase().contains(&needle))
}

fn find_quest_row<'a>(
    selected: &'a SelectedGameData,
    doc: &QuestDoc,
) -> Option<&'a api::game_data::QuestIdentityRow> {
    selected
        .quest_identity()?
        .rows
        .iter()
        .find(|r| r.id.eq_ignore_ascii_case(&doc.id) || r.varp.eq_ignore_ascii_case(&doc.varp))
}

fn read_list_status(
    row: &api::game_data::QuestIdentityRow,
    snapshot: &SnapshotView<'_>,
) -> Option<ProgressRead> {
    let statuses = snapshot.quest_statuses()?;
    let st = statuses
        .value
        .iter()
        .find(|s| s.name.trim().eq_ignore_ascii_case(row.display.trim()))?;
    if st.status() == QuestListStatus::Complete {
        return Some(ProgressRead::Complete);
    }
    if row.transmission == Transmission::PostedByContent {
        return None;
    }
    Some(match st.status() {
        QuestListStatus::NotStarted => ProgressRead::NotStarted,
        QuestListStatus::InProgress => ProgressRead::InProgressLocal,
        QuestListStatus::Complete => ProgressRead::Complete,
        QuestListStatus::Unknown => ProgressRead::Waiting,
    })
}

impl QuesterV2 {
    fn is_non_tab_miniquest(&self, doc: &QuestDoc, snapshot: &SnapshotView<'_>) -> bool {
        if snapshot.quest_statuses().is_none() {
            return false;
        }
        find_quest_row(&self.selected, doc)
            .is_some_and(|row| read_list_status(row, snapshot).is_none())
    }

    fn prepare_progress(
        &mut self,
        doc: &QuestDoc,
        tick: &mut NativeTick<'_>,
    ) -> Result<Option<Option<i32>>, ScriptFailure> {
        let snapshot = tick.cx.snapshot();
        match self.read_progress(doc, &snapshot) {
            ProgressRead::Waiting => {
                self.publish_ui("Waiting for quest state...", UI_RUNNING);
                Ok(None)
            }
            ProgressRead::Complete => {
                self.advance_quest_complete(&doc.display);
                Ok(None)
            }
            ProgressRead::Transmitted(v) => Ok(Some(Some(v))),
            ProgressRead::NotStarted => {
                if self.seq_index == 0 {
                    self.journal_synced = true;
                }
                Ok(Some(None))
            }
            ProgressRead::InProgressLocal => {
                if self.poll_journal_resume(doc, tick)? {
                    return Ok(None);
                }
                Ok(Some(None))
            }
        }
    }
}

fn snapshot_hydrated(snapshot: &SnapshotView<'_>) -> bool {
    snapshot.world().is_some()
        && snapshot.stats().is_some()
        && snapshot.inventory().is_some()
        && snapshot.quest_statuses().is_some()
        && snapshot.varps().is_some()
}

fn read_varp_progress(doc: &QuestDoc, varp_id: i32, snapshot: &SnapshotView<'_>) -> ProgressRead {
    let Some(rows) = snapshot.varps() else {
        return ProgressRead::Waiting;
    };
    match rows.value.iter().find(|v| v.index == varp_id) {
        Some(v) if doc.is_complete_varp(v.value) => ProgressRead::Complete,
        Some(v) => ProgressRead::Transmitted(v.value),
        None => ProgressRead::Waiting,
    }
}

fn read_quest_points(snapshot: &SnapshotView<'_>) -> Option<i32> {
    let rows = snapshot.varps()?;
    rows.value.iter().find(|v| v.index == 101).map(|v| v.value)
}

fn missing_stage_error(display: &str, stage: i32) -> ScriptFailure {
    ScriptFailure {
        code: "missing-stage".into(),
        message: Arc::from(format!("{display}: no sequence for stage {stage}")),
    }
}

fn step_walk_opts(mut base: WalkOptions, step: &QuestStep, quest_id: &str) -> WalkOptions {
    base.bypass_quest = super::registry::static_quest_id(quest_id);
    if let Some(allow) = step.allow_wilderness() {
        base.allow_wilderness = if allow {
            WalkBit::Allow
        } else {
            WalkBit::Forbid
        };
    }
    if let Some(allow) = step.allow_teleports() {
        base.allow_teleports = if allow {
            WalkBit::Allow
        } else {
            WalkBit::Forbid
        };
    }
    base
}

fn is_transient_action_err(err: &ActionError) -> bool {
    matches!(err, ActionError::BudgetExhausted | ActionError::Held)
        || err.to_string().contains("moved the player")
}

fn action_to_failure(err: ActionError) -> ScriptFailure {
    ScriptFailure {
        code: "step-blocked".into(),
        message: Arc::from(err.to_string()),
    }
}
