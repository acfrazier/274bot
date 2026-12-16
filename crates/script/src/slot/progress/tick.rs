//! The progress tick: admit a waiting preparation, join a finished job, then settle reading.

use super::start::refuse_progress_page;
use super::submission::{submit_progress, ProgressSubmission};
use super::*;

impl SlotScript {
    pub(in crate::slot) fn tick_api_progress(
        &mut self,
        seat: &mut ApiSeat,
        ctx: &mut ScriptCtx<'_>,
    ) {
        self.admit_progress_seat(seat);
        self.join_progress_job(seat);
        self.tick_progress_reading(seat, ctx);
    }

    fn admit_progress_seat(&mut self, seat: &mut ApiSeat) {
        let ProgressSeat::AwaitingAdmission {
            token,
            run,
            selected,
            doc,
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
        match submit_progress(ProgressSubmission {
            slot,
            input: *input,
            selected: Arc::clone(selected),
            doc: doc.clone(),
            requested_name: requested_name.clone(),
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
