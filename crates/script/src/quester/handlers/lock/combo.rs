//! The four-dial combination machine: the dial and confirm clicks, and the
//! hold resumes that keep them in step with the lock's echoes.
use super::{dial_button, dial_value, lock_ui_open, BUTTON_ECHO_TICKS};
use crate::interact::InteractReq;
use crate::native::{ActionContext, ActionError, HoldResume, InteractionDispatch, NativeMachine};
use crate::quester::families::reach;
use api::combination_lock::{CombinationLock, DIALS};
use std::sync::Arc;
use std::task::Poll;

/// A dial click's state: the dial value, the clicks counted, and the deadline.
type DialClickState = (Option<i32>, u8, u64);

pub(super) struct ComboArgs {
    pub(super) lock: Arc<CombinationLock>,
    pub(super) dials: [i32; DIALS],
}

enum ComboPhase {
    Dial {
        index: usize,
        last: Option<i32>,
        clicks: u8,
        deadline: u64,
        request_id: Option<u64>,
    },
    Confirm {
        chat_since: i32,
        request_id: Option<u64>,
        sent: bool,
        deadline: u64,
    },
}

/// Sets the four dials and presses confirm. Each press is a content-timed
/// step: the script echoes the new letter with `if_settext` in the cycle that
/// reads the press, so the next decision waits for the echo
/// ([`BUTTON_ECHO_TICKS`]) and repeats a press whose echo never came.
pub(super) struct Combo {
    lock: Arc<CombinationLock>,
    dials: [i32; DIALS],
    phase: ComboPhase,
}

impl NativeMachine for Combo {
    type Args = ComboArgs;
    type Output = ();

    fn begin(args: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        if !lock_ui_open(cx, &args.lock) {
            return Err(ActionError::Failed(Arc::from(
                "combination lock interface is not open",
            )));
        }
        Ok(Self {
            lock: args.lock,
            dials: args.dials,
            phase: ComboPhase::Dial {
                index: 0,
                last: None,
                clicks: 0,
                // The interface's text packets may still be arriving.
                deadline: cx.evidence().tick + BUTTON_ECHO_TICKS,
                request_id: None,
            },
        })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<(), ActionError>> {
        match self.phase {
            ComboPhase::Dial {
                index,
                last,
                clicks,
                deadline,
                request_id,
            } => self.poll_dial(cx, index, last, clicks, deadline, request_id),
            ComboPhase::Confirm {
                chat_since,
                request_id,
                sent,
                deadline,
            } => self.poll_confirm(cx, chat_since, request_id, sent, deadline),
        }
    }

    fn cancel(&mut self) {}

    const RESUMES_AFTER_HOLD: bool = true;

    fn after_hold(&mut self, cx: &mut ActionContext<'_>) -> Result<HoldResume, ActionError> {
        let tick = cx.evidence().tick;
        match self.phase {
            ComboPhase::Dial {
                request_id: None, ..
            } => Ok(HoldResume::Kept("no dial click is pending")),
            ComboPhase::Dial {
                index,
                last,
                clicks,
                request_id: Some(request_id),
                ..
            } => self.dial_hold(cx, tick, (index, last, clicks), request_id),
            ComboPhase::Confirm {
                request_id: None, ..
            } => Ok(HoldResume::Kept("no confirm click is pending")),
            ComboPhase::Confirm {
                chat_since,
                request_id: Some(request_id),
                deadline,
                ..
            } => self.confirm_hold(cx, tick, (chat_since, deadline), request_id),
        }
    }
}

impl Combo {
    /// A dial click still in flight when the hold ends: it is kept while the
    /// host holds it, or reissued once its echo is due.
    fn dial_hold(
        &mut self,
        cx: &mut ActionContext<'_>,
        tick: u64,
        (index, last, clicks): (usize, Option<i32>, u8),
        request_id: u64,
    ) -> Result<HoldResume, ActionError> {
        let current = dial_value(cx, &self.lock, index);
        let goal_met = current == Some(self.dials[index]);
        let changed = current.is_some_and(|value| Some(value) != last);
        let (queued, unsent) = match cx.interaction_dispatch(request_id) {
            InteractionDispatch::Queued => (true, false),
            InteractionDispatch::Unsent => (false, true),
            InteractionDispatch::Settled(_) => (false, false),
        };
        if queued && !goal_met && !changed {
            return Ok(HoldResume::Kept("the host still holds the dial click"));
        }
        if !queued && !unsent {
            return Ok(HoldResume::Kept(
                "the dial click was dispatched; waiting for its echo",
            ));
        }
        cx.cancel_request(request_id);
        self.phase = ComboPhase::Dial {
            index,
            last: None,
            clicks: clicks.saturating_sub(1),
            deadline: tick + BUTTON_ECHO_TICKS,
            request_id: None,
        };
        Ok(if goal_met {
            HoldResume::Kept("the dial already shows its goal")
        } else {
            HoldResume::Reissued("lock dial click")
        })
    }

    /// A confirm click still in flight when the hold ends: it is kept while the
    /// host holds it, or reissued once the lock's answer is due.
    fn confirm_hold(
        &mut self,
        cx: &mut ActionContext<'_>,
        tick: u64,
        (chat_since, deadline): (i32, u64),
        request_id: u64,
    ) -> Result<HoldResume, ActionError> {
        let goal_met = reach::saw_game_message(cx, chat_since, &self.lock.solved_message)
            || reach::saw_game_message(cx, chat_since, &self.lock.failed_message);
        let (queued, unsent) = match cx.interaction_dispatch(request_id) {
            InteractionDispatch::Queued => (true, false),
            InteractionDispatch::Unsent => (false, true),
            InteractionDispatch::Settled(_) => (false, false),
        };
        if queued && !goal_met {
            return Ok(HoldResume::Kept("the host still holds the confirm click"));
        }
        if !queued && !unsent {
            return Ok(HoldResume::Kept(
                "the confirm click was dispatched; waiting for the lock's response",
            ));
        }
        cx.cancel_request(request_id);
        self.phase = ComboPhase::Confirm {
            chat_since,
            request_id: None,
            sent: goal_met,
            deadline: if goal_met {
                deadline
            } else {
                tick + BUTTON_ECHO_TICKS
            },
        };
        Ok(if goal_met {
            HoldResume::Kept("the lock already answered")
        } else {
            HoldResume::Reissued("lock confirm click")
        })
    }
}

impl Combo {
    fn poll_dial(
        &mut self,
        cx: &mut ActionContext<'_>,
        index: usize,
        last: Option<i32>,
        clicks: u8,
        deadline: u64,
        request_id: Option<u64>,
    ) -> Poll<Result<(), ActionError>> {
        if !lock_ui_open(cx, &self.lock) {
            return Poll::Ready(Err(ActionError::Failed(Arc::from(
                "combination lock interface closed",
            ))));
        }
        let tick = cx.evidence().tick;
        let current = dial_value(cx, &self.lock, index);
        let had_request = request_id.is_some();
        let (last, clicks, deadline) = match self.settle_dial_click(
            cx,
            current,
            (last, clicks, deadline),
            request_id,
        ) {
            Ok(state) => state,
            Err(pending) => return pending,
        };
        if had_request {
            self.phase = ComboPhase::Dial {
                index,
                last,
                clicks,
                deadline,
                request_id: None,
            };
        }
        let Some(current) = current else {
            return Self::unreadable_dial(tick, deadline);
        };
        if current == self.dials[index] {
            return self.dial_reached(cx, index);
        }
        self.press_dial(cx, index, current, (last, clicks, deadline))
    }

    /// Settles the dial click in flight. `Err` ends this tick's poll: the
    /// click is still queued with the host, and its echo is awaited.
    fn settle_dial_click(
        &mut self,
        cx: &mut ActionContext<'_>,
        current: Option<i32>,
        (last, clicks, deadline): DialClickState,
        request_id: Option<u64>,
    ) -> Result<DialClickState, Poll<Result<(), ActionError>>> {
        let Some(request_id) = request_id else {
            return Ok((last, clicks, deadline));
        };
        let tick = cx.evidence().tick;
        let (queued, unsent, receipt_tick) = match cx.interaction_dispatch(request_id) {
            InteractionDispatch::Queued => (true, false, None),
            InteractionDispatch::Unsent => (false, true, None),
            InteractionDispatch::Settled(receipt) => (false, false, Some(receipt.evidence.tick)),
        };
        if queued && (current.is_none() || current == last) {
            return Err(Poll::Pending);
        }
        if queued || unsent {
            cx.cancel_request(request_id);
            Ok((None, clicks.saturating_sub(1), tick + BUTTON_ECHO_TICKS))
        } else {
            Ok((
                last,
                clicks,
                receipt_tick.expect("settled interaction has a receipt") + BUTTON_ECHO_TICKS,
            ))
        }
    }

    /// The dial text is written with the interface, so an unreadable dial is
    /// one whose packets are still arriving.
    fn unreadable_dial(tick: u64, deadline: u64) -> Poll<Result<(), ActionError>> {
        if tick <= deadline {
            return Poll::Pending;
        }
        Poll::Ready(Err(ActionError::Failed(Arc::from(
            "combination lock dial is not readable",
        ))))
    }

    /// The dial shows its goal: the next dial, or the confirm press after the last.
    fn dial_reached(&mut self, cx: &mut ActionContext<'_>, index: usize) -> Poll<Result<(), ActionError>> {
        let tick = cx.evidence().tick;
        let next = index + 1;
        if next >= DIALS {
            let chat_since = reach::last_chat_seq(cx);
            self.phase = ComboPhase::Confirm {
                chat_since,
                request_id: None,
                sent: false,
                deadline: tick + BUTTON_ECHO_TICKS,
            };
            return self.poll_confirm(cx, chat_since, None, false, tick + BUTTON_ECHO_TICKS);
        }
        self.phase = ComboPhase::Dial {
            index: next,
            last: None,
            clicks: 0,
            deadline: tick + BUTTON_ECHO_TICKS,
            request_id: None,
        };
        Poll::Pending
    }

    /// Presses the dial's arrow toward its goal, unless the last press's echo
    /// is still due or the press budget is spent.
    fn press_dial(
        &mut self,
        cx: &mut ActionContext<'_>,
        index: usize,
        current: i32,
        (last, clicks, deadline): (Option<i32>, u8, u64),
    ) -> Poll<Result<(), ActionError>> {
        let tick = cx.evidence().tick;
        // A press is repeated only after its echo is overdue.
        if last == Some(current) && tick <= deadline {
            return Poll::Pending;
        }
        if clicks > u8::try_from(self.lock.wheel()).unwrap_or(u8::MAX) {
            return Poll::Ready(Err(ActionError::Failed(Arc::from(
                "combination lock dial did not reach its letter",
            ))));
        }
        let component_id = dial_button(&self.lock, index, current, self.dials[index]);
        let request_id = match cx.emit(InteractReq::IfButton { component_id }) {
            Ok(request_id) => request_id,
            Err(error) => return budget_retry(error),
        };
        self.phase = ComboPhase::Dial {
            index,
            last: Some(current),
            clicks: clicks.saturating_add(1),
            deadline: tick + BUTTON_ECHO_TICKS,
            request_id: Some(request_id),
        };
        Poll::Pending
    }

    fn poll_confirm(
        &mut self,
        cx: &mut ActionContext<'_>,
        chat_since: i32,
        request_id: Option<u64>,
        sent: bool,
        deadline: u64,
    ) -> Poll<Result<(), ActionError>> {
        if reach::saw_game_message(cx, chat_since, &self.lock.solved_message) {
            Self::release_confirm(cx, request_id);
            return Poll::Ready(Ok(()));
        }
        if reach::saw_game_message(cx, chat_since, &self.lock.failed_message) {
            Self::release_confirm(cx, request_id);
            return Poll::Ready(Err(ActionError::Failed(Arc::from(
                "combination lock refused the combination",
            ))));
        }
        let tick = cx.evidence().tick;
        let (sent, deadline) = match self.settle_confirm_click(
            cx,
            chat_since,
            (sent, deadline),
            request_id,
        ) {
            Ok(state) => state,
            Err(pending) => return pending,
        };
        if !sent {
            return self.press_confirm(cx, chat_since);
        }
        if tick > deadline {
            return Poll::Ready(Err(ActionError::Failed(Arc::from(
                "combination lock did not answer the combination",
            ))));
        }
        Poll::Pending
    }

    /// Cancels the confirm click in flight, unless the host already settled it.
    fn release_confirm(cx: &mut ActionContext<'_>, request_id: Option<u64>) {
        if let Some(request_id) = request_id {
            let settled = matches!(
                cx.interaction_dispatch(request_id),
                InteractionDispatch::Settled(_)
            );
            if !settled {
                cx.cancel_request(request_id);
            }
        }
    }

    /// Settles the confirm click in flight. `Err` ends this tick's poll.
    fn settle_confirm_click(
        &mut self,
        cx: &mut ActionContext<'_>,
        chat_since: i32,
        (sent, deadline): (bool, u64),
        request_id: Option<u64>,
    ) -> Result<(bool, u64), Poll<Result<(), ActionError>>> {
        let Some(request_id) = request_id else {
            return Ok((sent, deadline));
        };
        let tick = cx.evidence().tick;
        let (queued, unsent, receipt_tick) = match cx.interaction_dispatch(request_id) {
            InteractionDispatch::Queued => (true, false, None),
            InteractionDispatch::Unsent => (false, true, None),
            InteractionDispatch::Settled(receipt) => (false, false, Some(receipt.evidence.tick)),
        };
        if queued {
            return Err(Poll::Pending);
        }
        if unsent {
            cx.cancel_request(request_id);
            self.phase = ComboPhase::Confirm {
                chat_since,
                request_id: None,
                sent: false,
                deadline: tick + BUTTON_ECHO_TICKS,
            };
            return Err(Poll::Pending);
        }
        let deadline =
            receipt_tick.expect("settled interaction has a receipt") + BUTTON_ECHO_TICKS;
        self.phase = ComboPhase::Confirm {
            chat_since,
            request_id: None,
            sent: true,
            deadline,
        };
        Ok((true, deadline))
    }

    /// Presses the confirm button: the lock answers it with a message.
    fn press_confirm(&mut self, cx: &mut ActionContext<'_>, chat_since: i32) -> Poll<Result<(), ActionError>> {
        let tick = cx.evidence().tick;
        let request_id = match cx.emit(InteractReq::IfButton {
            component_id: self.lock.confirm,
        }) {
            Ok(request_id) => request_id,
            Err(error) => return budget_retry(error),
        };
        self.phase = ComboPhase::Confirm {
            chat_since,
            request_id: Some(request_id),
            sent: false,
            deadline: tick + BUTTON_ECHO_TICKS,
        };
        Poll::Pending
    }
}

/// A dial or confirm click finds this observed tick's one event already spent
/// (`ledger.rs` `TickBudget::event`), for example when a fresh snapshot in the
/// same tick already shows the letter that the last click echoed
/// (`quest_totem.rs2` `tribal_door_combo` ends in `if_settext`). Phase state
/// is only committed after a successful emit, so waiting one tick repeats the
/// same decision; any other emit error still ends the step.
fn budget_retry(error: ActionError) -> Poll<Result<(), ActionError>> {
    crate::native::defer_budget(Err(error))
}
