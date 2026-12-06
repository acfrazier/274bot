//! The start path: gate a progress request against the seat's live state,
//! gather the bounded preparation arguments, and submit the job.

use super::submission::{lease_operator_loadouts, submit_progress, ProgressSubmission};
use super::*;

/// Refuse the current progress attempt with a short reason.
pub(super) fn refuse_progress_page(seat: &mut ApiSeat, token: u64, reason: impl Into<Arc<str>>) {
    seat.progress_page = Some(ProgressPage::Refused {
        token,
        reason: reason.into(),
    });
}

/// The start-time "busy" refusals: another activity holds the seat, an owned
/// journal read is still open, or the retiring queue is full. The journal case
/// marks the read discarded so superseding it never revokes an owned close.
/// Returns `true` when the start must stop.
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
        // Superseding the waiter must not revoke an owned journal close.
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

/// The bounded arguments a progress preparation needs, gathered on the slot
/// thread before the job is submitted.
struct ProgressStartRequest {
    slot: SlotKey,
    input: PreparationInput,
    selected: Arc<api::game_data::SelectedGameData>,
    bytes: Option<&'static [u8]>,
    requested_name: Option<Arc<str>>,
    operator: Option<crate::local_state::OperatorLoadouts>,
    nav: Option<nav_planner::contract::NavLease>,
    generation: u64,
}

/// The arguments gathered before the preparation input and slot binding: the
/// selected game data, the run generation, the compiled path bytes, the leased
/// operator loadouts and the journal-only request name.
struct ProgressGathered {
    selected: Arc<api::game_data::SelectedGameData>,
    generation: u64,
    bytes: Option<&'static [u8]>,
    operator: Option<crate::local_state::OperatorLoadouts>,
    requested_name: Option<Arc<str>>,
    nav: Option<nav_planner::contract::NavLease>,
}

/// The read-only inputs the gather step needs from the slot, so it never borrows
/// the seat's owner while the seat is borrowed.
struct ProgressPrep<'a> {
    token: u64,
    quest: &'a str,
    journal_only: bool,
    nav: Option<nav_planner::contract::NavLease>,
    game_data: Option<Arc<api::game_data::SelectedGameData>>,
    control_generation: u64,
    runtime_generation: u64,
    local_state: Option<&'a crate::local_state::SlotState>,
}

/// Gather the selected game data, the run generation, the path bytes and the
/// operator loadouts, refusing the attempt (and returning `None`) when any is
/// unavailable.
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
    let bytes = if prep.journal_only {
        None
    } else {
        let Some(bytes) = crate::quester::registry::bundled_path(prep.quest) else {
            refuse_progress_page(seat, prep.token, "unknown-path");
            return None;
        };
        Some(bytes)
    };
    let operator = if prep.journal_only {
        None
    } else {
        match lease_operator_loadouts(prep.local_state) {
            Ok(operator) => Some(operator),
            Err(code) => {
                refuse_progress_page(seat, prep.token, format!("unavailable:{code}"));
                return None;
            }
        }
    };
    Some(ProgressGathered {
        selected,
        generation,
        bytes,
        operator,
        requested_name: prep.journal_only.then(|| Arc::<str>::from(prep.quest)),
        nav: prep.nav,
    })
}

/// Finish the request: build the bounded preparation input and bind the slot
/// worker, refusing the attempt when either is unavailable.
fn finalize_progress_request(
    seat: &mut ApiSeat,
    token: u64,
    gathered: ProgressGathered,
    incarnation: u64,
    journal_only: bool,
) -> Option<ProgressStartRequest> {
    let ProgressGathered {
        selected,
        generation,
        bytes,
        operator,
        requested_name,
        nav,
    } = gathered;
    let input = match PreparationInput::new(
        generation,
        bytes.map_or(0, |bytes| bytes.len()),
        2 * 1024 * 1024,
        2 * 1024 * 1024,
    ) {
        Ok(input) if journal_only => input,
        Ok(input) => input.with_quester_progress_compile(),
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
        bytes,
        requested_name,
        operator,
        nav,
        generation,
    })
}

/// Submit the gathered job and move the seat into the matching state: a fresh
/// job prepares, a full worker waits for admission, any other refusal publishes
/// the reason.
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
        bytes,
        requested_name,
        operator,
        nav,
        generation,
    } = request;
    let job = submit_progress(ProgressSubmission {
        slot,
        input,
        selected: Arc::clone(&selected),
        bytes,
        requested_name: requested_name.clone(),
        operator,
        nav,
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
                bytes,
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
        nav: Option<nav_planner::contract::NavLease>,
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
                nav,
                game_data,
                control_generation: self.control_generation,
                runtime_generation: self.runtime_generation,
                local_state: self.local_state.as_deref(),
            },
        ) else {
            return;
        };
        let generation = gathered.generation;
        let Some(request) =
            finalize_progress_request(seat, token, gathered, self.incarnation, journal_only)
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
