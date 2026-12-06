//! Bank session boundaries, bank preferences and the scoped bank tick of a slot.

use super::*;
use crate::bank::request::BankSeatArgs;
use crate::bank::seat_transfer::TransferAnswer;
use crate::native::seat::SeatResult;
use crate::native::snapshot_source::BankSelectionInput;
use crate::native::{ActionError, NativeActions};
use crate::native_bank::SelectedBank;
use api::named_banks::{BankPreferences, NamedBankFacts};
use api::selected::{ClientRevision, RunKey};
use serde_json::{json, Value};
use std::sync::Mutex;
use std::task::Poll;

/// The per-frame inputs every bank row of a tick polls with.
struct BankTickFrame {
    revision: ClientRevision,
    run: RunKey,
    facts: Arc<NamedBankFacts>,
    preferences: BankPreferences,
    casket: Option<i32>,
    retained: Arc<Mutex<RetainedMemory>>,
}

/// Records whether a bank row holds the slot's native action.
fn track_action_owner(action_owner: &mut Option<RequestId>, id: RequestId, holds_action: bool) {
    if holds_action {
        *action_owner = Some(id);
    } else if *action_owner == Some(id) {
        *action_owner = None;
    }
}

fn result_recorded(results: &[SeatResult], id: RequestId) -> bool {
    results.iter().any(|result| result.id == id)
}

impl SlotScript {
    pub(in crate::slot) fn bank_session_boundary(&mut self, reconnect: bool) {
        if let Some(bank) = &mut self.bank {
            if reconnect {
                bank.note = None;
                bank.action_owner = None;
                bank.selection.invalidate();
                for row in &mut bank.rows {
                    let kind = match &self.seat {
                        Some(seat) => seat
                            .live()
                            .iter()
                            .find(|entry| entry.id == row.id)
                            .map(|entry| entry.kind),
                        None => None,
                    };
                    let Some(kind) = kind.filter(|kind| {
                        kind.policy().reconnect() == api::script_contract::ReconnectPolicy::Resume
                    }) else {
                        continue;
                    };
                    let job = std::mem::replace(&mut row.job, Job::Finished);
                    row.job = job.held_across_kept_reconnect(kind);
                }
            } else {
                bank.clear_work();
            }
        }
    }

    pub(in crate::slot) fn bank_runtime_boundary(&mut self) {
        if let Some(bank) = &mut self.bank {
            bank.clear_work();
        }
    }

    pub fn bank_selection_input(&self) -> BankSelectionInput {
        self.bank
            .as_ref()
            .map_or_else(BankSelectionInput::default, |bank| {
                bank.selection.for_runtime(self.runtime_generation)
            })
    }

    /// The account's current bank eligibility, shared by bank selection and trips.
    pub fn bank_preferences(&self) -> BankPreferences {
        self.bank_preferences
    }

    /// Publish settings only when an observed account condition changes.
    pub fn refresh_bank_preferences(
        &mut self,
        snapshot: Option<&api::snapshot::GameSnapshot>,
        allow_wilderness: bool,
    ) {
        self.update_bank_preferences(BankPreferences::for_account(snapshot, allow_wilderness));
    }

    pub(in crate::slot) fn update_bank_preferences(&mut self, preferences: BankPreferences) {
        if self.bank_preferences == preferences {
            return;
        }
        self.bank_preferences = preferences;
        if let (Some(surface), Some(start)) = (&self.surface, &self.surface_start) {
            if start.card.kind() == SurfaceKind::Js {
                surface.post_settings_bag(&bank_run_settings(
                    start.settings_bag.as_deref(),
                    preferences,
                ));
            }
        }
    }

    pub(in crate::slot) fn start_bank(&mut self, id: RequestId, request: BankSeatArgs) {
        let started = self.bank.get_or_insert_with(Default::default).start(
            id,
            request,
            self.runtime_generation,
        );
        if let Err(error) = started {
            self.pending_logs
                .push(format!("bank seat start refused: {error:?}"));
            if let Some(seat) = &mut self.seat {
                if let Err(error) = seat.complete(id, true) {
                    self.pending_logs
                        .push(format!("bank seat refusal terminal failed: {error:?}"));
                }
            }
        }
    }

    pub(in crate::slot) fn stop_cancelled_bank_work(&mut self) {
        let (Some(bank), Some(seat)) = (self.bank.as_mut(), self.seat.as_ref()) else {
            return;
        };
        bank.rows.retain(|row| {
            let live = seat.lookup(row.id) == api::script_contract::AuthorityStatus::Live;
            if !live && bank.action_owner == Some(row.id) {
                bank.action_owner = None;
            }
            live
        });
        let results = seat.results();
        bank.values.retain(|(id, _)| result_recorded(results, *id));
    }

    pub(in crate::slot) fn tick_bank_scoped(&mut self, ctx: &mut ScriptCtx<'_>, scope: BankPoll) {
        self.stop_cancelled_bank_work();
        let Some(mut bank) = self.bank.take() else {
            return;
        };
        if bank.rows.is_empty() || !self.dispatch_open() || ctx.compiled.hold {
            self.bank = Some(bank);
            return;
        }
        let identity = self
            .surface_start
            .as_ref()
            .expect("bank start belongs to Load");
        let revision = identity
            .game_data
            .as_ref()
            .and_then(|data| super::compiled::selected_revision(data).ok());
        match revision {
            Some(revision) => {
                let frame = self.bank_tick_frame(revision);
                self.poll_bank_rows(ctx, scope, &mut bank, &frame);
            }
            None => self.fail_unrevisioned_bank_rows(&mut bank),
        }
        self.bank = Some(bank);
    }

    /// The per-frame inputs every bank row polls with.
    fn bank_tick_frame(&mut self, revision: ClientRevision) -> BankTickFrame {
        let identity = self
            .surface_start
            .as_ref()
            .expect("bank start belongs to Load");
        let facts = Arc::clone(&identity.named_banks);
        let preferences = self.bank_preferences();
        let casket = api::content::random_event_casket_id(identity.game_data.as_deref());
        let retained = Arc::clone(
            self.retained
                .get_or_insert_with(|| Arc::new(Mutex::new(RetainedMemory::default()))),
        );
        let run = self.seat.as_ref().expect("admitted bank seat").run();
        BankTickFrame {
            revision,
            run,
            facts,
            preferences,
            casket,
            retained,
        }
    }

    /// Without selected game data every bank row ends unavailable.
    fn fail_unrevisioned_bank_rows(&mut self, bank: &mut BankSeat) {
        let mut rows = std::mem::take(&mut bank.rows);
        for row in rows.drain(..) {
            self.finish_bank(
                row.id,
                Err(ActionError::Unavailable(Arc::from(
                    "selected game data unavailable",
                ))),
                None,
                bank,
            );
        }
        bank.rows = rows;
    }

    fn poll_bank_rows(
        &mut self,
        ctx: &mut ScriptCtx<'_>,
        scope: BankPoll,
        bank: &mut BankSeat,
        frame: &BankTickFrame,
    ) {
        let mut index = 0;
        while index < bank.rows.len() {
            if !self.tick_bank_row(ctx, scope, bank, index, frame) {
                index += 1;
            }
        }
    }

    /// Ticks the row at `index`; true when the row left the bank.
    fn tick_bank_row(
        &mut self,
        ctx: &mut ScriptCtx<'_>,
        scope: BankPoll,
        bank: &mut BankSeat,
        index: usize,
        frame: &BankTickFrame,
    ) -> bool {
        let id = bank.rows[index].id;
        let seat = self.seat.as_mut().expect("admitted bank seat");
        let answer = seat.take_answer(id);
        if scope == BankPoll::Answered && answer.is_none() {
            // A seat answer wake polls only the consumer of the answer.
            return false;
        }
        if let Some(answer) = answer {
            let value = crate::channel::decode(&answer.answer);
            let row = &mut bank.rows[index];
            let mut hooks = row.hooks.lock().unwrap_or_else(|error| error.into_inner());
            hooks.pending = None;
            hooks.answer = Some(match value {
                Ok(value) => TransferAnswer::Value(value),
                Err(_) => TransferAnswer::Failed,
            });
            row.prompt_posted = false;
        }
        let result = self.poll_bank_row(ctx, bank, index, frame);
        let holds_action = matches!(
            bank.rows[index].job,
            Job::Opening { .. }
                | Job::PrereqOpening(_)
                | Job::Transfer(_)
                | Job::ReturnWalk { .. }
                | Job::Sort(_)
        );
        track_action_owner(&mut bank.action_owner, id, holds_action);
        if let Poll::Ready(result) = result {
            self.finish_polled_bank_row(ctx, bank, index, result);
            return true;
        }
        if self.prompt_bank_row(&mut bank.rows[index]) {
            bank.rows.remove(index);
            if bank.action_owner == Some(id) {
                bank.action_owner = None;
            }
            self.finish_bank(
                id,
                Err(ActionError::Failed(Arc::from(
                    "bank callback prompt could not be encoded",
                ))),
                None,
                bank,
            );
            return true;
        }
        false
    }

    fn poll_bank_row(
        &mut self,
        ctx: &ScriptCtx<'_>,
        bank: &mut BankSeat,
        index: usize,
        frame: &BankTickFrame,
    ) -> Poll<Result<Value, ActionError>> {
        let mut actions = NativeActions { _private: () };
        let row = &mut bank.rows[index];
        let mut memory = frame
            .retained
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut cx = compiled::frame_context(
            ctx,
            frame.run,
            frame.revision,
            &mut memory,
            &mut self.native_runtime,
        );
        let mut env = BankPollEnv {
            slot_state: self.local_state.as_deref(),
            facts: &frame.facts,
            preferences: frame.preferences,
            note: &mut bank.note,
            common_casket_id: frame.casket,
        };
        row.poll(&mut actions, &mut cx, &mut env)
    }

    /// Removes a row that settled and publishes its terminal result.
    fn finish_polled_bank_row(
        &mut self,
        ctx: &ScriptCtx<'_>,
        bank: &mut BankSeat,
        index: usize,
        result: Result<Value, ActionError>,
    ) {
        let row = &mut bank.rows[index];
        let selection = row
            .selected_bank
            .take()
            .zip(row.selection_generation)
            .map(|(selected, generation)| (selected, generation, row.runtime_generation));
        let id = row.id;
        let family = row.family;
        bank.rows.remove(index);
        if bank.action_owner == Some(id) {
            bank.action_owner = None;
        }
        // The typed result the seat publishes for this request: the
        // live cell's record of what a close or a deposit answered.
        api::host_log!(
            api::hostlog::Category::Echo,
            api::hostlog::Level::Debug,
            "bank-terminal request={} family={family} tick={} result={result:?}",
            id.get(),
            ctx.tick,
        );
        self.finish_bank(id, result, selection, bank);
    }

    /// Posts the row's pending hook prompt; true when it could not be posted.
    fn prompt_bank_row(&mut self, row: &mut BankRow) -> bool {
        if row.prompt_posted {
            return false;
        }
        let hooks = row.hooks.lock().unwrap_or_else(|error| error.into_inner());
        let Some(call) = &hooks.pending else {
            return false;
        };
        let point = crate::native::abi::HOOK_CHARACTERIZATIONS
            .iter()
            .find(|point| point.families().contains(&row.family) && point.member() == call.hook)
            .and_then(crate::native::PromptPoint::from_contract_row);
        match (point, crate::channel::encode_arguments(&call.args)) {
            (Some(point), Ok(args)) => {
                let posted = self
                    .seat
                    .as_mut()
                    .expect("admitted bank seat")
                    .prompt_with_details(row.id, point, &args)
                    .is_ok();
                row.prompt_posted = posted;
                !posted
            }
            _ => true,
        }
    }

    pub(super) fn finish_bank(
        &mut self,
        id: RequestId,
        result: Result<Value, ActionError>,
        selection: Option<(SelectedBank, u64, u64)>,
        bank: &mut BankSeat,
    ) {
        let (failed, value) = match result {
            Ok(value) => (false, value),
            // Existing bank pending guards and lost sessions answer false.
            Err(
                ActionError::Busy
                | ActionError::Stale
                | ActionError::Cancelled
                | ActionError::UserInput,
            ) => (false, json!(false)),
            Err(ActionError::Failed(reason) | ActionError::Unavailable(reason)) => {
                (true, json!(reason.as_ref()))
            }
            Err(error) => (true, json!(format!("{error:?}"))),
        };
        let current_runtime_generation = self.runtime_generation;
        match crate::channel::encode(&value) {
            Ok(value) => {
                match self
                    .seat
                    .as_mut()
                    .expect("admitted bank seat")
                    .complete(id, failed)
                {
                    Ok(()) => {
                        bank.values.push((id, value));
                        if let Some((selected, generation, runtime_generation)) = selection {
                            bank.selection.publish(
                                id,
                                generation,
                                runtime_generation,
                                current_runtime_generation,
                                selected,
                            );
                        }
                    }
                    Err(error) => self
                        .pending_logs
                        .push(format!("bank terminal refused: {error:?}")),
                }
            }
            Err(error) => {
                self.pending_logs
                    .push(format!("bank terminal encoding failed: {error}"));
                let _ = self
                    .seat
                    .as_mut()
                    .expect("admitted bank seat")
                    .complete(id, true);
            }
        }
    }
}
