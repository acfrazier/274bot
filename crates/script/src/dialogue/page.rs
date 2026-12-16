//! Page acknowledgement, send and target types for the dialogue driver.

use super::*;

/// The native dialogue acknowledgement shared with the v1 adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageAcknowledgement {
    pub(super) modal: i32,
    pub(super) continue_visible: bool,
    pub(super) fingerprint: u64,
}

impl PageAcknowledgement {
    pub fn capture(modal: i32, continue_visible: bool, fingerprint: u64) -> Self {
        Self {
            modal,
            continue_visible,
            fingerprint,
        }
    }

    pub fn acknowledged(self, modal: i32, continue_visible: bool, fingerprint: u64) -> bool {
        modal != self.modal
            || continue_visible != self.continue_visible
            || fingerprint != self.fingerprint
    }
}

impl Default for PageAcknowledgement {
    fn default() -> Self {
        Self::capture(-1, false, 0)
    }
}

/// Last queued send, retained so an enclosing content-timed machine can bind
/// its wait to the host's receipt without taking over this dialogue's owner.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DialogueSend {
    pub request_id: u64,
    pub evidence: api::quest_progress::EvidenceStamp,
    pub page: PageAcknowledgement,
    pub kind: DialogueSendKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DialogueSendKind {
    Talk,
    Advance,
}

#[derive(Clone)]
pub enum DialogueTarget {
    Npc {
        id: i32,
        name: Arc<str>,
    },
    /// Drive the chat opened by a previous host action. Never talk or walk.
    Continuation,
}

#[derive(Clone)]
pub struct LineRule {
    pub when_line: Arc<str>,
    pub choose: Arc<str>,
}
