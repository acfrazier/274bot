//! The Strange box family: the modal / inventory / server-message outcome
/// machine and its bounded retry budget.
use super::*;

use api::hostlog::{Category, Level};

/// Open has one `p_delay(0)` before its modal. Answers close the modal and
/// consume/replicate a box without a delay. Allow the input-processing tick,
/// that one delayed tick, and one packet-delivery tick, counted only through
/// PLAYER_INFO (`macro_event_strange_box.rs2:231-275,298-304`;
/// `PlayerOps.ts:376-379`; client packet drain: `client.rs:12744`).
const BOX_OUTCOME_TICKS: u32 = 3;
/// Chosen bound: one attempt plus two retries tolerates transient missing
/// outcomes without holding the script indefinitely. Each attempt waits for
/// Open's modal or the answer's inventory/server-message result within
/// BOX_OUTCOME_TICKS. Content does not prescribe the number of retries.
const BOX_MAX_FAILURES: u8 = 3;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum BoxPhase {
    #[default]
    Ready,
    Opening {
        tick: u32,
    },
    Answering {
        tick: u32,
        count: i32,
        sequence: i32,
    },
    Retry,
    Stalled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BoxFailure {
    OpenTimeout,
    AnswerTimeout,
    WrongAnswer,
    MissingModels,
    UnknownQuestion,
    OpenRefused(api::interact::SendReason),
    AnswerRefused,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct BoxSolve {
    pub(super) phase: BoxPhase,
    pub(super) failures: u8,
    pub(super) last_failure: Option<BoxFailure>,
}

impl Guardian {
    pub(super) fn box_solve(&self) -> BoxSolve {
        match self.family() {
            Family::Box(solve) => *solve,
            _ => BoxSolve::default(),
        }
    }

    pub(super) fn box_mut(&mut self) -> &mut BoxSolve {
        let family = &mut self.active_mut().family;
        if !matches!(family, Family::Box(_)) {
            *family = Family::Box(BoxSolve::default());
        }
        let Family::Box(solve) = family else {
            unreachable!("the family was just made a box")
        };
        solve
    }

    /// Solve boxes from their modal, inventory and server-message outcomes.
    /// Missing outcomes retry within observed game ticks, then release the
    /// slot with the last failure retained until the event leaves.
    pub(super) fn step_box<D: Driver>(&mut self, driver: &mut D, snap: &GameSnapshot) {
        let count: i32 = snap
            .inventory()
            .iter()
            .filter(|item| item.def.id == STRANGE_BOX_OBJ)
            .map(|item| item.count.max(0))
            .sum();
        if count == 0 {
            self.end_family(RandomKind::Box);
            self.end_solver();
            return;
        }
        if !self.settle_box_phase(snap, count) {
            return;
        }
        if snap.modals().main == CUBE_IF_ROOT && self.box_solve().phase != BoxPhase::Retry {
            self.answer_cube(driver, snap, count);
            return;
        }
        self.open_box(driver, snap);
    }

    /// Fold the in-flight phase into this tick's outcome. `false` stops the
    /// pass; `true` continues to the modal / Open send.
    fn settle_box_phase(&mut self, snap: &GameSnapshot, count: i32) -> bool {
        match self.box_solve().phase {
            BoxPhase::Stalled => {
                self.end_solver();
                false
            }
            BoxPhase::Answering {
                tick: sent,
                count: before,
                sequence,
            } => self.settle_box_answer(snap, sent, count, before, sequence),
            BoxPhase::Opening { tick: sent } if snap.modals().main != CUBE_IF_ROOT => {
                if snap.tick().wrapping_sub(sent) >= BOX_OUTCOME_TICKS {
                    self.fail_box(BoxFailure::OpenTimeout);
                }
                false
            }
            _ => true,
        }
    }

    /// The answer phase: a completed cube retries, a wrong answer or the
    /// outcome window failing settles the attempt. `true` lets the pass
    /// continue with the retry budget restored.
    fn settle_box_answer(
        &mut self,
        snap: &GameSnapshot,
        sent: u32,
        count: i32,
        before: i32,
        sequence: i32,
    ) -> bool {
        if answer_succeeded(snap, count, before, sequence) {
            *self.box_mut() = BoxSolve {
                phase: BoxPhase::Retry,
                ..BoxSolve::default()
            };
            return true;
        }
        if answer_wrong(snap, sequence) {
            self.fail_box(BoxFailure::WrongAnswer);
            return false;
        }
        if snap.tick().wrapping_sub(sent) >= BOX_OUTCOME_TICKS {
            self.fail_box(BoxFailure::AnswerTimeout);
            return false;
        }
        false
    }

    /// Read the cube interface and press the solved answer. An unsolved
    /// question or missing model fails the attempt once the outcome window
    /// has run.
    fn answer_cube<D: Driver>(&mut self, driver: &mut D, snap: &GameSnapshot, count: i32) {
        let tick = snap.tick();
        let started = match self.box_solve().phase {
            BoxPhase::Opening { tick } => tick,
            _ => {
                self.box_mut().phase = BoxPhase::Opening { tick };
                tick
            }
        };
        let ctx = ReadContext::new(snap);
        let question = ctx.component_text(CUBE_IF_QUESTION).unwrap_or("");
        let models = CUBE_IF_MODELS.map(|id| ctx.component_model_obj_id(id));
        let Some(answer) = solve_cube(question, models) else {
            if tick.wrapping_sub(started) >= BOX_OUTCOME_TICKS {
                self.fail_box(if models.iter().any(Option::is_none) {
                    BoxFailure::MissingModels
                } else {
                    BoxFailure::UnknownQuestion
                });
            }
            return;
        };
        if press(driver, CUBE_IF_BUTTONS[answer]) {
            self.box_mut().phase = BoxPhase::Answering {
                tick,
                count,
                sequence: snap.chat_lines().first().map_or(0, |line| line.sequence),
            };
        } else {
            self.fail_box(BoxFailure::AnswerRefused);
        }
    }

    /// Open the held box from its inventory action.
    fn open_box<D: Driver>(&mut self, driver: &mut D, snap: &GameSnapshot) {
        let Some(held) = snap
            .inventory()
            .iter()
            .find(|item| item.def.id == STRANGE_BOX_OBJ)
        else {
            return;
        };
        let mut ix = Interactions::new(snap, driver);
        match ix.interact(OpTarget::Item(held), ActionSpec::Label("Open".to_string())) {
            SendResult::Sent { .. } => {
                self.box_mut().phase = BoxPhase::Opening { tick: snap.tick() }
            }
            SendResult::Refused { reason, .. } => self.fail_box(BoxFailure::OpenRefused(reason)),
        }
    }

    fn fail_box(&mut self, failure: BoxFailure) {
        let solve = self.box_mut();
        solve.failures += 1;
        solve.last_failure = Some(failure);
        if solve.failures >= BOX_MAX_FAILURES {
            solve.phase = BoxPhase::Stalled;
            let (failures, last_failure) = (solve.failures, solve.last_failure);
            self.end_solver();
            api::host_log!(
                Category::RandomEvent,
                Level::Warn,
                "strange box: stopped after {failures} failed attempts; last failure: {last_failure:?}"
            );
        } else {
            solve.phase = BoxPhase::Retry;
        }
    }
}

fn answer_succeeded(snap: &GameSnapshot, count: i32, before: i32, sequence: i32) -> bool {
    count < before
        || server_chat_has_after(snap, sequence, |text| {
            text.contains("You have completed this cube, but there are more for you to do.")
        })
}

fn answer_wrong(snap: &GameSnapshot, sequence: i32) -> bool {
    server_chat_has_after(snap, sequence, |text| {
        text.contains("Oh dear, you have answered the question incorrectly")
    })
}
