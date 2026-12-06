//! The progress tick: admit a waiting preparation, join a finished job, then
//! settle the reading phase. Each phase guards on the seat state, so the three
//! run in sequence and the later phases no-op once an earlier one has moved on.

use super::start::refuse_progress_page;
use super::submission::{lease_operator_loadouts, submit_progress, ProgressSubmission};
use super::*;

impl SlotScript {
    pub(in crate::slot) fn tick_api_progress(
        &mut self,
        seat: &mut ApiSeat,
        ctx: &mut ScriptCtx<'_>,
    ) {
        self.admit_progress_seat(seat, ctx);
        self.join_progress_job(seat);
        self.tick_progress_reading(seat, ctx);
    }

    /// Re-submit a preparation that waited for a free worker. A fresh job moves
    /// the seat to `Preparing`; a still-full worker keeps waiting; any other
    /// refusal publishes the reason and idles the seat.
    fn admit_progress_seat(&mut self, seat: &mut ApiSeat, ctx: &mut ScriptCtx<'_>) {
        let ProgressSeat::AwaitingAdmission {
            token,
            run,
            selected,
            bytes,
            requested_name,
            input,
        } = &seat.progress
        else {
            return;
        };
        let Some(slot) = SlotKey::from_incarnation(run.slot) else {
            refuse_progress_page(seat, *token, "unavailable:slot worker is not bound");
            seat.progress = ProgressSeat::Idle;
            return;
        };
        let operator = if bytes.is_some() {
            match lease_operator_loadouts(self.local_state.as_deref()) {
                Ok(operator) => Some(operator),
                Err(code) => {
                    refuse_progress_page(seat, *token, format!("unavailable:{code}"));
                    seat.progress = ProgressSeat::Idle;
                    return;
                }
            }
        } else {
            None
        };
        match submit_progress(ProgressSubmission {
            slot,
            input: *input,
            selected: Arc::clone(selected),
            bytes: *bytes,
            requested_name: requested_name.clone(),
            operator,
            nav: ctx.compiled.nav.cloned(),
        }) {
            Ok(job) => {
                seat.progress = ProgressSeat::Preparing {
                    token: *token,
                    run: *run,
                    job,
                };
            }
            Err(preparation::PreparationError::Refused(api::work::SubmissionRefusal::Full)) => {}
            Err(error) => {
                refuse_progress_page(seat, *token, format!("unavailable:{error}"));
                seat.progress = ProgressSeat::Idle;
            }
        }
    }

    /// Join a preparation job that has finished: a prepared progress moves the
    /// seat to `Reading`, a failure publishes the reason.
    fn join_progress_job(&mut self, seat: &mut ApiSeat) {
        if !matches!(&seat.progress, ProgressSeat::Preparing { job, .. } if job.is_finished()) {
            return;
        }
        let ProgressSeat::Preparing {
            token,
            mut run,
            job,
        } = std::mem::take(&mut seat.progress)
        else {
            unreachable!()
        };
        match job
            .join()
            .unwrap_or_else(|error| Err(format!("unavailable:{error}").into()))
        {
            Ok(prepared) => {
                run.session = self.api_session_epoch();
                seat.progress = ProgressSeat::Reading {
                    token,
                    run,
                    prepared,
                    since: None,
                    journal: None,
                    discarded: false,
                };
            }
            Err(reason) => seat.progress_page = Some(ProgressPage::Refused { token, reason }),
        }
    }
}
