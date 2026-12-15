//! Quester v2 runner: upfront 1-scan preflight, stage/step execution,
//! per-account UI publishing, and Neural PvE combat delegation.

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
use api::game_data::SelectedGameData;
use api::named_banks::{NamedBank, NamedBankFacts};
use api::selected::RunKey;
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

pub struct QuesterV2 {
    run: RunKey,
    settings_revision: u64,
    queue: Vec<Arc<QuestDoc>>,
    walk_opts: WalkOptions,
    selected: Arc<SelectedGameData>,
    banks: Arc<NamedBankFacts>,
    account: String,
    quest_index: usize,
    preflight_ok: bool,
    bank_scan: Option<BankScan>,
    last_stage: Option<i32>,
    step_index: usize,
    active_step: Option<StepExec>,
    shortages: Vec<String>,
}

impl QuesterV2 {
    pub(super) fn from_prepared(run: RunKey, prepared: &PreparedV2) -> Self {
        Self {
            run,
            settings_revision: prepared.settings_revision,
            queue: prepared.docs.clone(),
            walk_opts: prepared.walk_opts,
            selected: Arc::clone(&prepared.selected),
            banks: Arc::clone(&prepared.banks),
            account: String::new(),
            quest_index: 0,
            preflight_ok: false,
            bank_scan: None,
            last_stage: None,
            step_index: 0,
            active_step: None,
            shortages: Vec::new(),
        }
    }

    fn current_doc(&self) -> Option<&Arc<QuestDoc>> {
        self.queue.get(self.quest_index)
    }

    fn quest_stage(&self, doc: &QuestDoc, snapshot: &SnapshotView<'_>) -> Option<i32> {
        let row = self.selected.quest_identity()?.rows.iter().find(|r| {
            r.id.eq_ignore_ascii_case(&doc.id) || r.varp.eq_ignore_ascii_case(&doc.varp)
        })?;
        if let Some(rows) = snapshot.varps() {
            if let Some(v) = rows.value.iter().find(|v| v.index == row.varp_id) {
                return Some(v.value);
            }
        }
        let st = snapshot
            .quest_statuses()?
            .value
            .iter()
            .find(|s| s.name.trim().eq_ignore_ascii_case(row.display.trim()))?;
        match st.status() {
            QuestListStatus::NotStarted => Some(0),
            QuestListStatus::Complete => Some(doc.complete),
            QuestListStatus::InProgress => Some(1),
            QuestListStatus::Unknown => None,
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
        let (Some(d), Some(stage)) = (doc, self.last_stage) else {
            return (0, String::new(), Vec::new());
        };
        let Some(seq) = d.sequences.iter().find(|s| s.matches_stage(stage)) else {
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
        let bank = self.pick_scan_bank(here);
        let Some(bank) = bank else {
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

    fn resolve_stage_step<'a>(
        &mut self,
        doc: &'a QuestDoc,
        stage: i32,
        snapshot: &SnapshotView<'_>,
    ) -> Result<Option<&'a QuestStep>, ScriptFailure> {
        if self.last_stage != Some(stage) {
            self.last_stage = Some(stage);
            self.step_index = 0;
            self.active_step = None;
        }
        let Some(seq) = doc.sequences.iter().find(|s| s.matches_stage(stage)) else {
            let msg = format!("{}: no sequence for stage {stage}", doc.display);
            self.publish_ui(&msg, UI_STOPPED);
            return Err(ScriptFailure {
                code: "missing-stage".into(),
                message: Arc::from(msg),
            });
        };
        while let Some(step) = seq.steps.get(self.step_index) {
            let can_skip = self.active_step.is_none()
                && step
                    .skip_if()
                    .is_some_and(|s| should_skip(s, snapshot, &self.selected));
            if can_skip {
                self.step_index += 1;
                continue;
            }
            return Ok(Some(step));
        }
        self.step_index = 0;
        Ok(None)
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
        let snapshot = tick.cx.snapshot();
        let Some(stage) = self.quest_stage(&doc, &snapshot) else {
            self.publish_ui("Waiting for quest state...", UI_RUNNING);
            return Ok(ScriptFlow::Continue);
        };
        if stage >= doc.complete {
            self.advance_quest_complete(&doc.display);
            return Ok(ScriptFlow::Continue);
        }
        match self.resolve_stage_step(&doc, stage, &snapshot) {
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

fn action_to_failure(err: ActionError) -> ScriptFailure {
    ScriptFailure {
        code: "step-blocked".into(),
        message: Arc::from(err.to_string()),
    }
}
