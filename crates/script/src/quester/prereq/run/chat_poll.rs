//! Driving one dialogue turn: settle the pending send, open or continue the page, and report how the conversation ended.
use super::chat::{talk_log, ChatDone, ChatDrive, PageFlags, PendingPage};
use super::outcome::{action_failure, record};
use super::page::{chat_open, contains};
use super::wait::wait_log;
use crate::dialogue_outcome::DialogueOutcome;
use crate::local_state::SlotState;
use crate::native::{
    ActionContext, ActionError, ActionHandle, NativeActions, PrereqFailure, TalkReachCause, WalkEnd,
};
use crate::quester::families::dialogue::{Dialogue, DialogueSendKind};
use crate::quester::families::reach;
use api::prereq_knowledge::FactSource;
use api::prereq_steps::{BranchOutcome, OpenerRequirement, PrereqStep};
use api::selected::QuestGate;
use api::snapshot::chat_page_matches;
use std::task::Poll;

/// What the owned dialogue shows before this turn moves it.
#[derive(Clone, Copy)]
struct DialogueReads {
    /// `None` when no page is owned; otherwise the opener branch it matches, if any.
    owned: Option<Option<usize>>,
    /// The pending Talk was acknowledged, its page is closed, and the target is out of range.
    out_of_range: bool,
}

/// The opener branch for an owned page: an exact opener first, then the wildcard branch.
fn opener_branch(row: &PrereqStep, texts: &[String]) -> Option<usize> {
    row.talk
        .branches
        .iter()
        .position(|branch| {
            branch.opener.as_ref() != "*" && chat_page_matches(texts, &branch.opener)
        })
        .or_else(|| wildcard_branch(row))
}

fn wildcard_branch(row: &PrereqStep) -> Option<usize> {
    row.talk
        .branches
        .iter()
        .position(|branch| branch.opener.as_ref() == "*")
}

/// The owned page's opener branch, read from the dialogue that owns it.
fn owned_opener(
    dialogue: &Dialogue,
    cx: &ActionContext<'_>,
    row: &PrereqStep,
) -> Option<Option<usize>> {
    dialogue
        .owned_chat_page(cx)
        .map(|page| opener_branch(row, page.texts))
}

/// The approach walk arrived, yet the target is still not ready: this attempt failed.
fn approach_spent(
    handle: &ActionHandle<Dialogue>,
    cx: &mut ActionContext<'_>,
    approach: &Option<Option<WalkEnd>>,
) -> bool {
    matches!(approach, Some(Some(WalkEnd::Arrived)))
        && handle
            .inspect_in(cx, |dialogue, cx| dialogue.target_ready(cx))
            .is_some_and(|ready| !ready)
}

/// Free slots of the 28-slot bag, or `None` when the inventory is not observed.
fn free_slots(cx: &ActionContext<'_>) -> Option<usize> {
    let inventory = cx.snapshot().inventory()?;
    let mut occupied = 0usize;
    for item in inventory.value.iter() {
        if item.def.id > 0 && item.count > 0 {
            occupied += 1;
        }
    }
    Some(28usize.saturating_sub(occupied))
}

impl ChatDrive {
    pub(super) fn poll(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        state: Option<&SlotState>,
        row: &PrereqStep,
        ordinal: u16,
        gate: &QuestGate,
    ) -> Poll<Result<ChatDone, PrereqFailure>> {
        if self.handle.is_none() {
            if let Some(stop) = self.restart(actions, cx, row) {
                return stop;
            }
        }
        let reads = self.reads(cx, row);
        if let Some(stop) = self.settle(cx, row, state, ordinal, reads) {
            return stop;
        }
        if let Some(stop) = self.page_turn(actions, cx, state, row, ordinal, reads) {
            return stop;
        }
        if self.probe && self.refusal.is_none() {
            self.note_probe_refusal(cx, row, state, ordinal, gate);
        }
        let effect = self.effect_page_open(cx, row);
        let terminal = self.terminal_page_open(cx, row);
        let result = actions.poll(self.handle.as_ref().expect("dialogue owner"), cx);
        self.record_newer_send(cx, row, PageFlags { effect, terminal });
        self.dialogue_outcome(cx, result)
    }

    /// Start the dialogue when it is not owned yet; a retry waits for a later observed tick.
    fn restart(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        row: &PrereqStep,
    ) -> Option<Poll<Result<ChatDone, PrereqFailure>>> {
        if self
            .retry_after
            .is_some_and(|tick| cx.evidence().tick <= tick)
        {
            return Some(Poll::Pending);
        }
        match self.start(actions, cx, row) {
            Ok(()) => None,
            Err(ActionError::BudgetExhausted) => Some(Poll::Pending),
            Err(error) => Some(Poll::Ready(Err(action_failure(error)))),
        }
    }

    fn reads(&self, cx: &mut ActionContext<'_>, row: &PrereqStep) -> DialogueReads {
        let handle = self.handle.as_ref().expect("dialogue owner");
        let owned = handle
            .inspect_in(cx, |dialogue, cx| owned_opener(dialogue, cx, row))
            .flatten();
        let talk_passed = self
            .pending
            .as_ref()
            .filter(|pending| pending.send.kind == DialogueSendKind::Talk)
            .and_then(|pending| cx.interaction_receipt(pending.send.request_id).copied())
            .is_some_and(|receipt| cx.evidence().tick > receipt.evidence.tick);
        let out_of_range = talk_passed
            && !chat_open(cx)
            && handle
                .inspect_in(cx, |dialogue, cx| dialogue.target_out_of_range(cx))
                .unwrap_or(false);
        DialogueReads {
            owned,
            out_of_range,
        }
    }

    /// Settle the pending send. `Some` ends this turn; `None` lets the page logic run.
    fn settle(
        &mut self,
        cx: &ActionContext<'_>,
        row: &PrereqStep,
        state: Option<&SlotState>,
        ordinal: u16,
        reads: DialogueReads,
    ) -> Option<Poll<Result<ChatDone, PrereqFailure>>> {
        match self.acknowledge(cx, row, state, ordinal, reads.owned.is_some()) {
            Ok(()) => self.pending_turn(cx, row, reads.out_of_range),
            Err(why) => Some(Poll::Ready(Err(why))),
        }
    }

    /// Settle the pending send's receipt: a rejected send fails, an observed one is acknowledged.
    fn acknowledge(
        &mut self,
        cx: &ActionContext<'_>,
        row: &PrereqStep,
        state: Option<&SlotState>,
        ordinal: u16,
        owned: bool,
    ) -> Result<(), PrereqFailure> {
        let Some(pending) = self.pending.as_mut() else {
            return Ok(());
        };
        let Some(receipt) = cx.interaction_receipt(pending.send.request_id).copied() else {
            return Ok(());
        };
        if !receipt.accepted {
            return Err(PrereqFailure::Action("dialogue send was rejected".into()));
        }
        pending.wait.since = receipt.evidence.tick;
        pending.wait.chat_mark = receipt.chat_since;
        if cx.evidence().tick > receipt.evidence.tick
            && pending.wait.changed(cx)
            && (pending.send.kind != DialogueSendKind::Talk || owned)
        {
            if pending.effect && !pending.effect_written {
                if let Some(index) = self.branch {
                    record(
                        state,
                        row,
                        row.talk.branches[index].proves,
                        None,
                        FactSource::Page {
                            row: ordinal,
                            line: index as u16,
                        },
                        cx.evidence(),
                    );
                    self.effect_seen = true;
                    pending.effect_written = true;
                }
            }
            if !pending.terminal || !chat_open(cx) {
                self.terminal_seen |= pending.terminal;
                wait_log(
                    pending.name,
                    pending.wait,
                    cx.evidence().tick,
                    "acknowledged",
                );
                self.pending = None;
            }
        }
        Ok(())
    }

    /// After the acknowledgement: a cancelled Talk, a target that moved away, or a spent wait ends the turn.
    fn pending_turn(
        &mut self,
        cx: &ActionContext<'_>,
        row: &PrereqStep,
        out_of_range: bool,
    ) -> Option<Poll<Result<ChatDone, PrereqFailure>>> {
        let pending = self.pending.as_ref()?;
        let receipted = cx.interaction_receipt(pending.send.request_id).is_some();
        let cancelled = receipted
            && pending.send.kind == DialogueSendKind::Talk
            && reach::saw_cant_reach(cx, pending.wait.chat_mark);
        if cancelled {
            return Some(self.talk_cancelled(cx, row));
        }
        if out_of_range {
            let pending = self
                .pending
                .take()
                .expect("a pending Talk moved out of range");
            let tick = cx.evidence().tick;
            wait_log(pending.name, pending.wait, tick, "unreachable");
            talk_log(cx, row, "moved-out-of-range", tick);
            return Some(self.reach_failed(
                cx,
                row,
                TalkReachCause::Approach { walk: None },
                pending.wait.since,
            ));
        }
        let pending = self.pending.as_ref()?;
        if pending.wait.spent(cx.evidence().tick) {
            return Some(Poll::Ready(Err(pending
                .wait
                .failure(pending.name, cx.evidence().tick))));
        }
        None
    }

    /// The opener step of a non-probe conversation. `Some` ends the turn; `None` lets the page logic run.
    fn page_turn(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        state: Option<&SlotState>,
        row: &PrereqStep,
        ordinal: u16,
        reads: DialogueReads,
    ) -> Option<Poll<Result<ChatDone, PrereqFailure>>> {
        if self.probe || self.branch.is_some() {
            return None;
        }
        match reads.owned {
            Some(index) => self.opened_page(cx, row, state, ordinal, index),
            None => Some(self.unowned_turn(actions, cx, row)),
        }
    }

    /// The owned page is the opener: no matching branch closes it; a satisfied branch witnesses it.
    fn opened_page(
        &mut self,
        cx: &ActionContext<'_>,
        row: &PrereqStep,
        state: Option<&SlotState>,
        ordinal: u16,
        index: Option<usize>,
    ) -> Option<Poll<Result<ChatDone, PrereqFailure>>> {
        let Some(index) = index else {
            return Some(Poll::Ready(Ok(ChatDone::Close {
                missing: None,
                witnessed: false,
            })));
        };
        self.branch = Some(index);
        let branch = &row.talk.branches[index];
        if let Some(OpenerRequirement::FreeSlots { count, .. }) = &branch.requires_at_opener {
            if free_slots(cx).is_none_or(|free| free < usize::from(*count)) {
                return Some(Poll::Ready(Ok(ChatDone::Close {
                    missing: Some(u16::from(*count)),
                    witnessed: false,
                })));
            }
        }
        if branch.outcome == BranchOutcome::Satisfied {
            record(
                state,
                row,
                branch.proves,
                None,
                FactSource::Page {
                    row: ordinal,
                    line: index as u16,
                },
                cx.evidence(),
            );
            return Some(Poll::Ready(Ok(ChatDone::Close {
                missing: None,
                witnessed: true,
            })));
        }
        None
    }

    /// No owned page: an open page with no send closes; a closed page keeps the approach or re-reads it.
    fn unowned_turn(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        row: &PrereqStep,
    ) -> Poll<Result<ChatDone, PrereqFailure>> {
        let handle = self.handle.as_ref().expect("dialogue owner");
        if chat_open(cx) {
            if handle.inspect(Dialogue::last_send).flatten().is_none() {
                // An existing page is never an opener owned by this Talk-to.
                return Poll::Ready(Ok(ChatDone::Close {
                    missing: None,
                    witnessed: false,
                }));
            }
            return Poll::Pending;
        }
        // After a cancel, a failed re-approach is a reach failure
        // of the same budget, not the end of the conversation.
        // The walk receipt is read before the poll: a failed
        // machine is dropped with its walk request.
        let approach = if self.reach_failures > 0 {
            handle
                .inspect_in(cx, |dialogue, cx| dialogue.approach_walk(cx))
                .flatten()
        } else {
            None
        };
        if approach_spent(handle, cx, &approach) {
            // The completed approach spent this attempt. Inspect
            // before polling, which can otherwise retarget and
            // hide that failure from the conversation's budget.
            let walk = approach.flatten();
            talk_log(
                cx,
                row,
                &format!("approach-failed walk={walk:?}"),
                cx.evidence().tick,
            );
            return self.reach_failed(
                cx,
                row,
                TalkReachCause::Approach { walk },
                self.attempt_since,
            );
        }
        let result = actions.poll(handle, cx);
        self.record_newer_send(cx, row, PageFlags::none());
        match result {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(action_failure(error))),
            Poll::Ready(Ok(DialogueOutcome::Failed)) if approach.is_some() => {
                let walk = approach.flatten();
                let tick = cx.evidence().tick;
                talk_log(cx, row, &format!("approach-failed walk={walk:?}"), tick);
                let since = self.attempt_since;
                self.reach_failed(cx, row, TalkReachCause::Approach { walk }, since)
            }
            Poll::Ready(Ok(_)) => Poll::Ready(Err(PrereqFailure::DialogueFailed)),
        }
    }

    fn note_probe_refusal(
        &mut self,
        cx: &ActionContext<'_>,
        row: &PrereqStep,
        state: Option<&SlotState>,
        ordinal: u16,
        gate: &QuestGate,
    ) {
        if let Some((index, refusal)) = row
            .probe
            .refuse
            .iter()
            .enumerate()
            .find(|(_, refusal)| contains(cx, &refusal.page))
        {
            self.refusal = Some(index);
            let refused = match gate {
                QuestGate::Window(window) | QuestGate::WindowOrComplete(window) => {
                    Some(window.values)
                }
                _ => None,
            };
            record(
                state,
                row,
                refusal.proves,
                refused,
                FactSource::Refusal {
                    row: ordinal,
                    entry: index as u8,
                },
                cx.evidence(),
            );
        }
    }

    fn effect_page_open(&self, cx: &ActionContext<'_>, row: &PrereqStep) -> bool {
        let Some(index) = self.branch else {
            return false;
        };
        row.talk.branches[index]
            .effect_page
            .as_deref()
            .is_some_and(|text| contains(cx, text))
    }

    fn terminal_page_open(&self, cx: &ActionContext<'_>, row: &PrereqStep) -> bool {
        if self.probe {
            return self
                .refusal
                .is_some_and(|index| contains(cx, &row.probe.refuse[index].page));
        }
        let Some(index) = self.branch else {
            return false;
        };
        row.talk.branches[index]
            .terminal
            .as_deref()
            .is_some_and(|text| contains(cx, text))
    }

    /// Map the dialogue's poll to this turn's outcome; a finished page ends the conversation.
    fn dialogue_outcome(
        &self,
        cx: &ActionContext<'_>,
        result: Poll<Result<DialogueOutcome, ActionError>>,
    ) -> Poll<Result<ChatDone, PrereqFailure>> {
        match result {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(action_failure(error))),
            Poll::Ready(Ok(DialogueOutcome::Failed)) => {
                Poll::Ready(Err(PrereqFailure::DialogueFailed))
            }
            Poll::Ready(Ok(DialogueOutcome::Completed))
                if self.probe || (self.effect_seen && self.terminal_seen && !chat_open(cx)) =>
            {
                Poll::Ready(Ok(ChatDone::Drained {
                    branch: self.branch,
                    refusal: self.refusal,
                }))
            }
            Poll::Ready(Ok(_)) => Poll::Ready(Err(PrereqFailure::DialogueFailed)),
        }
    }

    /// Record a send the dialogue made since the last turn, with the page flags it carries.
    fn record_newer_send(&mut self, cx: &ActionContext<'_>, row: &PrereqStep, flags: PageFlags) {
        let newer = self
            .handle
            .as_ref()
            .and_then(|handle| handle.inspect(Dialogue::last_send).flatten())
            .filter(|send| send.request_id != self.last_send);
        if let Some(send) = newer {
            self.last_send = send.request_id;
            self.pending = Some(PendingPage::new(send, cx, row, flags));
        }
    }
}
