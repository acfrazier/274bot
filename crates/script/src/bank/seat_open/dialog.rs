//! Dialogue continuation for bank object and NPC openings.

use super::log::unavailable;
use super::timing::TickBound;
use super::*;
use crate::bank::npc;
use crate::interact::InteractReq;

#[derive(Clone, Copy)]
pub(super) struct NativeChat {
    pub(super) tick: u64,
    pub(super) modal: i32,
    pub(super) can_continue: bool,
}

pub(super) fn native_chat(cx: &ActionContext<'_>) -> NativeChat {
    let snapshot = cx.snapshot();
    NativeChat {
        tick: cx.evidence().tick,
        modal: snapshot.chat_modal().map_or(-1, |modal| modal.value.root),
        can_continue: snapshot
            .chat_continue()
            .is_some_and(|continue_id| continue_id.value >= 0),
    }
}

pub(super) struct DialogPress {
    pub(super) choice: bool,
    pub(super) ack_modal: i32,
    pub(super) deadline: TickBound,
    pub(super) due: Option<u64>,
}

impl DialogPress {
    pub(super) fn send(
        cx: &mut ActionContext<'_>,
        choice: bool,
        chat: NativeChat,
    ) -> Result<Self, ActionError> {
        let request = if choice {
            InteractReq::Answer { option: 0 }
        } else {
            InteractReq::ContinueDialog { component_id: None }
        };
        // `choice` is not currently sent through this object-access branch.
        if choice {
            return Err(unavailable("bank object choice unavailable"));
        }
        cx.emit(request)?;
        Ok(Self {
            choice,
            ack_modal: chat.modal,
            deadline: TickBound::new(cx, npc::PAGE_ACK_MS),
            due: None,
        })
    }

    pub(super) fn poll(&mut self, cx: &ActionContext<'_>) -> Option<bool> {
        let chat = native_chat(cx);
        if let Some(due) = self.due {
            return (chat.tick >= due).then_some(true);
        }
        let acked = chat.modal != self.ack_modal
            || if self.choice {
                chat.can_continue
            } else {
                !chat.can_continue
            };
        if acked {
            let ticks = if self.choice {
                npc::CHOICE_TICKS
            } else {
                npc::CONTINUE_TICKS
            };
            self.due = Some(chat.tick.saturating_add(ticks));
            return None;
        }
        self.deadline.reached(cx).then_some(false)
    }
}
