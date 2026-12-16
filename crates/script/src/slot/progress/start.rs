//! The start path: gate a progress request against the seat's live state,
//! resolve the bundled v2 `QuestDoc`, and submit the bounded preparation job.

use super::submission::{submit_progress, ProgressSubmission};
use super::*;

pub(super) fn refuse_progress_page(seat: &mut ApiSeat, token: u64, reason: impl Into<Arc<str>>) {
    seat.progress_page = Some(ProgressPage::Refused {
        token,
        reason: reason.into(),
    });
}

fn progress_busy_refusal(seat: &mut ApiSeat, token: u64) -> bool {
    if seat.gather.token().is_some()
        || seat.combat.token().is_some()
        || seat.cast_npc.token().is_some()
    {
        refuse_progress_page(seat, token, "busy");
        return true;
    }
    if let ProgressSeat::Reading {
        journal: Some(_),
        discarded,
        ..
    } = &mut seat.progress
    {
        *discarded = true;
        refuse_progress_page(seat, token, "busy");
        return true;
    }
    if seat.retiring.len() + seat.progress_retiring.len() >= 4 {
        refuse_progress_page(seat, token, "busy");
        return true;
    }
    false
}

struct ProgressStartRequest {
    slot: SlotKey,
    input: PreparationInput,
    selected: Arc<api::game_data::SelectedGameData>,
    doc: Option<Arc<QuestDoc>>,
    requested_name: Option<Arc<str>>,
    generation: u64,
}

struct ProgressGathered {
    selected: Arc<api::game_data::SelectedGameData>,
    generation: u64,
    doc: Option<Arc<QuestDoc>>,
    requested_name: Option<Arc<str>>,
}

struct ProgressPrep<'a> {
    token: u64,
    quest: &'a str,
    journal_only: bool,
    game_data: Option<Arc<api::game_data::SelectedGameData>>,
    control_generation: u64,
    runtime_generation: u64,
}

fn prepare_progress_request(
    seat: &mut ApiSeat,
    prep: ProgressPrep<'_>,
) -> Option<ProgressGathered> {
    let Some(selected) = prep.game_data else {
        refuse_progress_page(
            seat,
            prep.token,
            "unavailable:selected game data unavailable",
        );
        return None;
    };
    let Some(generation) = prep
        .control_generation
        .max(prep.runtime_generation)
        .checked_add(1)
    else {
        refuse_progress_page(seat, prep.token, "unavailable:run generation exhausted");
        return None;
    };
    let doc = if prep.journal_only {
        None
    } else {
        let Some(doc) = crate::quester_v2::registry::bundled_quest(prep.quest) else {
            refuse_progress_page(seat, prep.token, "unknown-path");
            return None;
        };
        Some(doc)
    };
    Some(ProgressGathered {
        selected,
        generation,
        doc,
        requested_name: prep.journal_only.then(|| Arc::<str>::from(prep.quest)),
    })
}

fn finalize_progress_request(
    seat: &mut ApiSeat,
    token: u64,
    gathered: ProgressGathered,
    incarnation: u64,
) -> Option<ProgressStartRequest> {
    let ProgressGathered {
        selected,
        generation,
        doc,
        requested_name,
    } = gathered;
    let input = match PreparationInput::new(generation, 0, 2 * 1024 * 1024, 2 * 1024 * 1024) {
        Ok(input) => input,
        Err(error) => {
            refuse_progress_page(seat, token, format!("unavailable:{error}"));
            return None;
        }
    };
    let Some(slot) = SlotKey::from_incarnation(incarnation) else {
        refuse_progress_page(seat, token, "unavailable:slot worker is not bound");
        return None;
    };
    Some(ProgressStartRequest {
        slot,
        input,
        selected,
        doc,
        requested_name,
        generation,
    })
}

fn dispatch_progress_job(
    seat: &mut ApiSeat,
    token: u64,
    control_generation: &mut u64,
    run: RunKey,
    request: ProgressStartRequest,
) {
    let ProgressStartRequest {
        slot,
        input,
        selected,
        doc,
        requested_name,
        generation,
    } = request;
    let job = submit_progress(ProgressSubmission {
        slot,
        input,
        selected: Arc::clone(&selected),
        doc: doc.clone(),
        requested_name: requested_name.clone(),
    });
    match job {
        Ok(job) => {
            *control_generation = generation;
            seat.progress = ProgressSeat::Preparing { token, run, job };
            seat.progress_page = Some(ProgressPage::Reading { token });
        }
        Err(preparation::PreparationError::Refused(api::work::SubmissionRefusal::Full)) => {
            *control_generation = generation;
            seat.progress = ProgressSeat::AwaitingAdmission {
                token,
                run,
                selected,
                doc,
                requested_name,
                input,
            };
            seat.progress_page = Some(ProgressPage::Reading { token });
        }
        Err(error) => {
            refuse_progress_page(seat, token, format!("unavailable:{error}"));
        }
    }
}

impl SlotScript {
    pub(in crate::slot) fn start_api_progress(
        &mut self,
        token: u64,
        quest: &str,
        journal_only: bool,
        _nav: Option<nav_planner::contract::NavLease>,
    ) {
        if !self.surface_active() {
            return;
        }
        let seat = self.api.get_or_insert_with(|| Box::new(ApiSeat::default()));
        seat.reap();
        if seat.progress.token() == Some(token)
            || seat
                .progress_page
                .as_ref()
                .is_some_and(|page| page.token() == token)
        {
            return;
        }
        if progress_busy_refusal(seat, token) {
            return;
        }
        seat.progress.reset(&mut seat.progress_retiring);
        let game_data = self
            .surface_start
            .as_ref()
            .and_then(|identity| identity.game_data.clone());
        let Some(gathered) = prepare_progress_request(
            seat,
            ProgressPrep {
                token,
                quest,
                journal_only,
                game_data,
                control_generation: self.control_generation,
                runtime_generation: self.runtime_generation,
            },
        ) else {
            return;
        };
        let generation = gathered.generation;
        let Some(request) = finalize_progress_request(seat, token, gathered, self.incarnation)
        else {
            return;
        };
        let run = RunKey {
            slot: self.incarnation,
            run: generation,
            session: self
                .seat
                .as_ref()
                .map_or(self.work_epoch, |seat| seat.run().session),
        };
        dispatch_progress_job(seat, token, &mut self.control_generation, run, request);
    }
}
