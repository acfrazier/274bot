//! Quester v2 runner: upfront 1-scan preflight, transmitted & non-transmitted
//! rev-289 stage tracking (with 1-time journal resume), per-account UI
//! publishing, and Neural PvE combat delegation.

use super::card::{PreparedV2, CARD};
use super::exec::{should_skip, start_step, walk_near, StepExec, StepPoll};
use super::schema::{QuestDoc, QuestStep};
use super::ui_state::{publish_ui_state, QuesterUiSnapshot};
use crate::acquire::dag::SnapshotQuests;
use crate::native::walk::Walk;
use crate::native::{
    ActionError, ActionHandle, NativePhase, NativeTick, Script, ScriptFailure, ScriptFlow,
    ScriptStatus, StatusField, StatusValue, StopReason, WalkBit, WalkOptions,
};
use crate::native_bank::{nearest_eligible_bank, BankAction, BankMachine, BankRequest};
use crate::prep::preflight::{self, PreflightVerdict, PreflightWorld};
use crate::quest_journal::{JournalMachine, JournalRequest};
use api::game_data::{SelectedGameData, Transmission};
use api::named_banks::{NamedBank, NamedBankFacts};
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

enum BankScan {
    Walk {
        bank: NamedBank,
        walk: ActionHandle<Walk>,
    },
    Open(ActionHandle<BankMachine>),
}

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
    last_stage: Option<i32>,
    step_index: usize,
    active_step: Option<StepExec>,
    shortages: Vec<String>,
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
            last_stage: None,
            step_index: 0,
            active_step: None,
            shortages: Vec::new(),
        }
    }

    fn current_doc(&self) -> Option<&Arc<QuestDoc>> {
        self.queue.get(self.quest_index)
    }

    fn read_progress(&self, doc: &QuestDoc, snapshot: &SnapshotView<'_>) -> ProgressRead {
        let Some(row) = find_quest_row(&self.selected, doc) else {
            return ProgressRead::Waiting;
        };
        if let Some(read) = read_list_status(row, snapshot) {
            return read;
        }
        let Some(rows) = snapshot.varps() else {
            return ProgressRead::Waiting;
        };
        match rows.value.iter().find(|v| v.index == row.varp_id) {
            Some(v) if doc.is_complete_varp(v.value) => ProgressRead::Complete,
            Some(v) => ProgressRead::Transmitted(v.value),
            None => ProgressRead::Waiting,
        }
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
        let world = PreflightWorld {
            data: &self.selected,
            recipes: None,
            gather: None,
            stats: snapshot.stats().map_or(&[][..], |r| r.value),
            quests: Some(&quests),
            quest_points: None,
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
        let Some(scan) = self.bank_scan.take() else {
            return Ok(false);
        };
        if tick.cx.snapshot().bank_memory().is_some_and(|b| b.known()) {
            return Ok(false);
        }
        match scan {
            BankScan::Walk { bank, walk } => self.poll_bank_walk(bank, walk, tick),
            BankScan::Open(open) => match tick.actions.poll(&open, &mut tick.cx) {
                Poll::Pending => {
                    self.bank_scan = Some(BankScan::Open(open));
                    self.publish_ui("Scanning bank for preflight...", UI_RUNNING);
                    Ok(true)
                }
                Poll::Ready(Ok(_)) => Ok(false),
                Poll::Ready(Err(err)) => Err(action_to_failure(err)),
            },
        }
    }

    fn poll_bank_walk(
        &mut self,
        bank: NamedBank,
        walk: ActionHandle<Walk>,
        tick: &mut NativeTick<'_>,
    ) -> Result<bool, ScriptFailure> {
        match tick.actions.poll(&walk, &mut tick.cx) {
            Poll::Pending => {
                self.bank_scan = Some(BankScan::Walk { bank, walk });
                self.publish_ui("Walking to bank for 1-time preflight scan...", UI_RUNNING);
                Ok(true)
            }
            Poll::Ready(Ok(_)) => {
                let req = BankRequest {
                    bank: Some(bank),
                    action: BankAction::Scan,
                    partial_ok: false,
                    access: None,
                };
                let open = tick
                    .actions
                    .begin::<BankMachine>(req, &mut tick.cx)
                    .map_err(action_to_failure)?;
                self.bank_scan = Some(BankScan::Open(open));
                self.publish_ui("Opening bank for 1-time preflight scan...", UI_RUNNING);
                Ok(true)
            }
            Poll::Ready(Err(err)) => Err(action_to_failure(err)),
        }
    }

    fn start_bank_scan(&mut self, tick: &mut NativeTick<'_>) -> Result<(), ScriptFailure> {
        let here = tick.cx.snapshot().here().map(|h| h.value);
        let Some(bank) = self.pick_scan_bank(here) else {
            return Err(ScriptFailure {
                code: "no-bank".into(),
                message: "No bank available to scan for preflight".into(),
            });
        };
        let req = walk_near(bank.tile, 3, self.walk_opts, tick.cx.evidence());
        let walk = tick
            .actions
            .begin::<Walk>(req, &mut tick.cx)
            .map_err(action_to_failure)?;
        self.bank_scan = Some(BankScan::Walk { bank, walk });
        self.publish_ui("Walking to bank for 1-time preflight scan...", UI_RUNNING);
        Ok(())
    }

    fn pick_scan_bank(&self, here: Option<api::WorldTile>) -> Option<NamedBank> {
        if let Some(tile) = here {
            if let Some(bank) = nearest_eligible_bank(&self.banks, tile, |b| b.routable) {
                return Some(bank);
            }
        }
        self.banks.banks().first().copied()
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
        self.last_stage = None;
        self.step_index = 0;
        self.active_step = None;
        self.publish_ui(&format!("Completed {display}"), UI_RUNNING);
    }

    fn sync_account(&mut self, tick: &NativeTick<'_>) {
        if self.account.is_empty() {
            if let Some(name) = tick
                .cx
                .snapshot()
                .local_player()
                .and_then(|lp| lp.value.player.actor.name.as_deref())
                .filter(|n| !n.is_empty())
            {
                self.account = name.to_owned();
            }
        }
    }

    fn resolve_step<'a>(
        &mut self,
        doc: &'a QuestDoc,
        varp_value: Option<i32>,
        snapshot: &SnapshotView<'_>,
    ) -> Result<Option<&'a QuestStep>, ScriptFailure> {
        if let Some(stage) = varp_value {
            if self.last_stage != Some(stage) {
                self.last_stage = Some(stage);
                self.step_index = 0;
                self.active_step = None;
                self.seq_index = doc
                    .sequences
                    .iter()
                    .position(|s| s.matches_stage(stage))
                    .ok_or_else(|| missing_stage_error(&doc.display, stage))?;
            }
        }
        let Some(seq) = doc.sequences.get(self.seq_index) else {
            return Ok(None);
        };
        self.last_stage = Some(varp_value.unwrap_or(seq.stage));
        while let Some(step) = seq.steps.get(self.step_index) {
            let can_skip = self.active_step.is_none()
                && step
                    .skip_if()
                    .is_some_and(|s| should_skip(s, snapshot, &self.selected, varp_value));
            if can_skip {
                self.step_index += 1;
                continue;
            }
            return Ok(Some(step));
        }
        self.advance_after_sequence(doc, varp_value.is_none());
        Ok(None)
    }

    fn advance_after_sequence(&mut self, doc: &QuestDoc, local_mode: bool) {
        self.step_index = 0;
        self.active_step = None;
        if local_mode && self.seq_index + 1 < doc.sequences.len() {
            self.seq_index += 1;
        }
    }

    fn drive_step(
        &mut self,
        step: &QuestStep,
        tick: &mut NativeTick<'_>,
    ) -> Result<ScriptFlow, ScriptFailure> {
        if self.active_step.is_none() {
            let exec = start_step(step, tick, &self.selected, &self.banks, self.walk_opts)
                .map_err(action_to_failure)?;
            self.active_step = Some(exec);
        }
        let summary = step.summary();
        let poll = self
            .active_step
            .as_mut()
            .expect("active_step initialized")
            .poll(tick, &self.selected, &self.banks, self.walk_opts)
            .map_err(action_to_failure)?;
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
            if let Some(flow) = self.run_preflight(&doc, tick)? {
                return Ok(flow);
            }
        }
        let Some(varp_value) = self.prepare_progress(&doc, tick)? else {
            return Ok(ScriptFlow::Continue);
        };
        let snapshot = tick.cx.snapshot();
        match self.resolve_step(&doc, varp_value, &snapshot) {
            Err(failure) => Ok(ScriptFlow::Blocked(failure)),
            Ok(None) => Ok(ScriptFlow::Continue),
            Ok(Some(step)) => self.drive_step(step, tick),
        }
    }

    fn on_stop(&mut self, _reason: StopReason) {
        self.publish_ui("Stopped", UI_STOPPED);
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
    if row.transmission != Transmission::NotTransmitted {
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
                self.journal_synced = true;
                self.seq_index = 0;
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

fn missing_stage_error(display: &str, stage: i32) -> ScriptFailure {
    ScriptFailure {
        code: "missing-stage".into(),
        message: Arc::from(format!("{display}: no sequence for stage {stage}")),
    }
}

fn action_to_failure(err: ActionError) -> ScriptFailure {
    ScriptFailure {
        code: "step-blocked".into(),
        message: Arc::from(err.to_string()),
    }
}
