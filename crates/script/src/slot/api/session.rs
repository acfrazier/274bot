//! API session lifecycle: manual-input takeover, the read-only live probe,
//! reserved releases, terminal settlement, cancelled-work teardown and the
//! session boundary / alignment / teardown hooks.
use super::*;

impl SlotScript {
    /// Manual movement took over the slot: every live Gather or Combat
    /// session learns it, and a pending CastNpc request settles false.
    pub(in crate::slot) fn api_user_input(&mut self) {
        self.cancel_api_combat(Cancel::UserInput);
        let Some(seat) = self.api.as_mut() else {
            return;
        };
        if let Some(token) = seat.cast_npc.token() {
            seat.cast_npc.cancel(token);
            if let Ok(id) = RequestId::isolate(token) {
                complete_api_cast_npc(
                    self.seat
                        .as_deref_mut()
                        .expect("CastNpc request is admitted"),
                    seat,
                    &mut self.pending_logs,
                    id,
                    false,
                );
            }
        }
        match &mut seat.gather {
            GatherSeat::Idle => {}
            GatherSeat::AwaitingAdmission { user_input, .. }
            | GatherSeat::Preparing { user_input, .. } => *user_input = true,
            GatherSeat::Running { .. } => {
                self.signal_api_gather(|script| script.user_input());
            }
        }
    }

    /// Read-only receipt seam for the ignored public Script API live cells.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn api_live_test_probe(&mut self) -> serde_json::Value {
        let journal = self
            .api
            .as_ref()
            .and_then(|seat| seat.journal_evidence)
            .map(|(acquired, closed)| {
                serde_json::json!({
                    "acquired": evidence_stamp_json(acquired),
                    "closed": evidence_stamp_json(closed),
                })
            });
        let gather = self
            .api
            .as_ref()
            .and_then(|seat| seat.page.as_ref())
            .map(gather_page_json);
        serde_json::json!({
            "seat_present": self.api.is_some(),
            "foreground": self.api_owns_foreground(),
            "journal": journal,
            "paint_hidden": self.journal_paint_hidden(Instant::now()),
            "gather": gather,
        })
    }

    pub(in crate::slot) fn consume_api_release(&mut self, request: &crate::interact::InteractReq) {
        match request {
            crate::interact::InteractReq::GatherStop { request_id } => {
                self.stop_api_gather(*request_id)
            }
            crate::interact::InteractReq::CombatStop { request_id } => {
                self.stop_api_combat(*request_id)
            }
            _ => unreachable!("only reserved API release reaches this entry"),
        }
        self.settle_api_seat_terminals();
    }

    /// The family page keeps the full typed result; the seat publishes its
    /// bounded authority terminal. Final-tick native actions must be captured
    /// before this call, so ordinary completion cannot re-root them.
    pub(in crate::slot) fn settle_api_seat_terminals(&mut self) {
        use api::script_contract::{AbortReason, AuthorityStatus};
        let ends = self.api_seat_terminal_ends();
        let Some(seat) = self.seat.as_mut() else {
            return;
        };
        for (token, end) in ends.into_iter().flatten() {
            let Ok(id) = RequestId::isolate(token) else {
                self.pending_logs.push(format!(
                    "seat API terminal has invalid isolate request id: {token}"
                ));
                continue;
            };
            if seat.lookup(id) != AuthorityStatus::Live {
                continue;
            }
            let settled = match end {
                End::Done => seat.complete(id, false),
                End::Failed => seat.complete(id, true),
                End::Manual => seat.revoke(id, AbortReason::UserInput),
            };
            if let Err(error) = settled {
                self.pending_logs
                    .push(format!("seat API terminal refused: {error:?}"));
            }
        }
    }

    /// The bounded authority end for each family terminal page (gather,
    /// combat, progress), or `None` where that family has no terminal.
    fn api_seat_terminal_ends(&self) -> [Option<(u64, End)>; 3] {
        let Some(families) = self.api.as_ref() else {
            return [None, None, None];
        };
        let gather = families.terminal.as_ref().map(|end| {
            (
                end.token(),
                if matches!(end, GatherEnd::Stopped { .. }) {
                    End::Done
                } else {
                    End::Failed
                },
            )
        });
        let combat = families.combat_terminal.as_ref().map(|end| {
            (
                end.token(),
                match end {
                    CombatEnd::Fought { .. }
                    | CombatEnd::Stopped { .. }
                    | CombatEnd::Interrupted { .. } => {
                        if matches!(
                            end,
                            CombatEnd::Interrupted {
                                cause: crate::api_combat::InterruptCause::UserInput,
                                ..
                            }
                        ) {
                            End::Manual
                        } else {
                            End::Done
                        }
                    }
                    CombatEnd::Refused { .. } | CombatEnd::Failed { .. } => End::Failed,
                    #[cfg(feature = "neural-combat")]
                    CombatEnd::Neural { outcome, .. } => {
                        if *outcome == crate::neural_combat::NeuralOutcome::Failed {
                            End::Failed
                        } else {
                            End::Done
                        }
                    }
                },
            )
        });
        let progress = families.progress_page.as_ref().and_then(|page| match page {
            crate::api_progress::ProgressPage::Done { token, .. }
            | crate::api_progress::ProgressPage::JournalDone { token, .. } => {
                Some((*token, End::Done))
            }
            crate::api_progress::ProgressPage::Refused { token, .. } => Some((*token, End::Failed)),
            crate::api_progress::ProgressPage::Reading { .. } => None,
        });
        [gather, combat, progress]
    }

    /// A carried Cancel may revoke an admitted API Session (or its ancestor)
    /// while its family runner is still preparing or working. The seat result
    /// owns settlement; tear down the native runner before admitting another
    /// Session, without replacing that result with a family `Stopped` page.
    pub(in crate::slot) fn stop_cancelled_api_work(&mut self) {
        let Some([gather, combat, cast_npc, progress, compat_walk]) =
            self.cancelled_api_work_tokens()
        else {
            return;
        };
        if let (Some(families), Some(seat)) = (self.api.as_mut(), self.seat.as_ref()) {
            families.cast_npc.retain_results(seat.results());
        }
        if let Some(token) = gather {
            self.stop_api_gather(token);
            self.api.as_mut().expect("family seat").terminal = None;
        }
        if let Some(token) = combat {
            self.stop_api_combat(token);
            self.api.as_mut().expect("family seat").combat_terminal = None;
        }
        if let Some(token) = cast_npc {
            self.api
                .as_mut()
                .expect("family seat")
                .cast_npc
                .cancel(token);
        }
        if progress.is_some() {
            let families = self.api.as_mut().expect("family seat");
            families.progress.reset(&mut families.progress_retiring);
            families.progress_page = None;
            self.native_runtime.revoke();
        }
        if let Some(request_id) = compat_walk {
            self.abort_compat_walk(request_id);
        }
    }

    /// The cancelled (non-Live) request tokens for each API family seat, or
    /// `None` when the family or gameplay seat is absent.
    fn cancelled_api_work_tokens(&self) -> Option<[Option<u64>; 5]> {
        let (Some(families), Some(_)) = (self.api.as_ref(), self.seat.as_ref()) else {
            return None;
        };
        Some([
            families
                .gather
                .token()
                .filter(|token| self.api_work_token_cancelled(*token)),
            families
                .combat
                .token()
                .filter(|token| self.api_work_token_cancelled(*token)),
            families
                .cast_npc
                .token()
                .filter(|token| self.api_work_token_cancelled(*token)),
            families
                .progress
                .token()
                .filter(|token| self.api_work_token_cancelled(*token)),
            families
                .compat_walk
                .request_id()
                .map(|request_id| request_id.get())
                .filter(|token| self.api_work_token_cancelled(*token)),
        ])
    }

    pub(in crate::slot) fn interrupt_api(&mut self, event: Interrupt) {
        self.interrupt_api_combat(event);
        self.signal_api_gather(|script| script.interrupt(event));
    }

    pub(in crate::slot) fn api_session_boundary(&mut self, reconnect: bool) {
        self.combat_session_boundary(reconnect);
        if reconnect {
            if let Some(seat) = self.api.as_mut() {
                if let GatherSeat::Running { run, .. } = &mut seat.gather {
                    run.rekey_session(self.work_epoch);
                    if let Some(page) = seat.page.as_mut() {
                        Arc::make_mut(page).status.clone_from(&run.output.status);
                    }
                }
                seat.progress.rekey(self.work_epoch);
                seat.cast_npc.rekey(self.work_epoch);
            }
        } else if let Some(seat) = self.api.as_mut() {
            match std::mem::take(&mut seat.gather) {
                GatherSeat::AwaitingAdmission { .. } => {}
                GatherSeat::Preparing { job, .. } => seat.retiring.push(job),
                GatherSeat::Running { run, .. } => {
                    if let Some(error) = compiled::destroy_run(run, StopReason::Replaced) {
                        self.pending_logs.push(error);
                    }
                }
                GatherSeat::Idle => {}
            }
            seat.progress.reset(&mut seat.progress_retiring);
            seat.progress_page = None;
            seat.page = None;
            seat.terminal = None;
            seat.cast_npc.reset();
        }
    }

    /// A transient down observation may advance the local work epoch before
    /// F0 mints the replacement session. Align retained family run stamps
    /// without repeating their reconnect cancellation or preparation.
    pub(in crate::slot) fn align_api_session(&mut self, session: u64) {
        let Some(seat) = self.api.as_mut() else {
            return;
        };
        match &mut seat.gather {
            GatherSeat::AwaitingAdmission { run, .. } => run.session = session,
            GatherSeat::Running { run, .. } => {
                run.rekey_session(session);
                if let Some(page) = seat.page.as_mut() {
                    Arc::make_mut(page).status.clone_from(&run.output.status);
                }
            }
            GatherSeat::Idle | GatherSeat::Preparing { .. } => {}
        }
        match &mut seat.combat {
            CombatSeat::AwaitingAdmission { run, .. } => run.session = session,
            CombatSeat::Running { run, .. } => run.rekey_session(session),
            CombatSeat::Idle | CombatSeat::Preparing { .. } => {}
            #[cfg(feature = "neural-combat")]
            CombatSeat::Neural { .. } => {}
        }
        seat.progress.rekey(session);
        seat.cast_npc.rekey(session);
    }

    pub(in crate::slot) fn teardown_api(&mut self, reason: StopReason) {
        let Some(mut seat) = self.api.take() else {
            return;
        };
        self.teardown_api_combat(&mut seat, reason);
        self.native_runtime.revoke();
        if let GatherSeat::Running { run, .. } = std::mem::take(&mut seat.gather) {
            if let Some(error) = compiled::destroy_run(run, reason) {
                self.pending_logs.push(error);
            }
        }
        let _ = catch_unwind(AssertUnwindSafe(|| drop(seat)));
    }

    /// Whether one request token refers to an isolate the gameplay seat no
    /// longer reports Live: absent seat, un-isolatable token, or non-Live.
    fn api_work_token_cancelled(&self, token: u64) -> bool {
        use api::script_contract::AuthorityStatus;
        let Some(seat) = self.seat.as_ref() else {
            return false;
        };
        RequestId::isolate(token).is_ok_and(|id| seat.lookup(id) != AuthorityStatus::Live)
    }
}

/// The JSON receipt of one retained quest-progress evidence stamp.
#[cfg(feature = "test-hooks")]
fn evidence_stamp_json(value: api::quest_progress::EvidenceStamp) -> serde_json::Value {
    serde_json::json!({
        "run": value.run.run,
        "session": value.run.session,
        "tick": value.tick,
        "sequence": value.sequence,
    })
}

/// The JSON receipt of one gather page: its token, phase and status fields.
#[cfg(feature = "test-hooks")]
fn gather_page_json(page: &Arc<GatherPage>) -> serde_json::Value {
    let phase = match page.phase {
        crate::api_gather::GatherPhase::Preparing => "preparing",
        crate::api_gather::GatherPhase::Running => "running",
    };
    let status = page.status.as_ref().map(|status| status_json(status));
    serde_json::json!({
        "token": page.token,
        "phase": phase,
        "status": status,
    })
}

/// The JSON receipt of one native status page's fields.
#[cfg(feature = "test-hooks")]
fn status_json(status: &ScriptStatus) -> serde_json::Value {
    let mut out = serde_json::Map::new();
    for field in status.fields.iter() {
        let value = match &field.value {
            crate::native::StatusValue::Text(text) => serde_json::Value::String(text.to_string()),
            crate::native::StatusValue::Integer(number) => serde_json::Value::from(*number),
            crate::native::StatusValue::Tile(tile) => serde_json::json!({
                "x": tile.x,
                "z": tile.z,
                "level": tile.level,
            }),
            crate::native::StatusValue::Truth(truth) => {
                serde_json::Value::String(format!("{truth:?}"))
            }
            crate::native::StatusValue::Quest(quest) => {
                serde_json::Value::String(quest.quest.0.to_string())
            }
        };
        out.insert(field.key.to_owned(), value);
    }
    serde_json::Value::Object(out)
}

/// How one settled API family terminal ends the gameplay-seat admission.
enum End {
    Done,
    Failed,
    Manual,
}
