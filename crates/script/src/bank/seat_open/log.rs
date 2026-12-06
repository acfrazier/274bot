//! Output log queue and the transfer-hook mailbox for opening effects.

use crate::bank::seat_transfer::{TransferAnswer, TransferCall, TransferHooks};
use crate::native::ActionError;
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::task::Poll;

pub(super) const MAX_LOG_TEXT_BYTES: usize = api::script_contract::PROMPT_ARGS_MAX_BYTES - 6;

pub(super) fn truncate_log_text(line: &mut String) {
    if line.len() > MAX_LOG_TEXT_BYTES {
        let mut end = MAX_LOG_TEXT_BYTES;
        while !line.is_char_boundary(end) {
            end -= 1;
        }
        line.truncate(end);
    }
}

#[derive(Default)]
pub(super) struct LogCall {
    pub(super) line: Option<String>,
    pub(super) waiting: bool,
}

impl LogCall {
    pub(super) fn queue(&mut self, mut line: String, enabled: bool) {
        if enabled {
            truncate_log_text(&mut line);
            self.line = Some(line);
        }
    }

    pub(super) fn poll(
        &mut self,
        hooks: &Arc<Mutex<TransferHooks>>,
    ) -> Poll<Result<(), ActionError>> {
        let Some(line) = self.line.as_ref() else {
            return Poll::Ready(Ok(()));
        };
        let mut mailbox = lock_hooks(hooks);
        if self.waiting {
            let Some(answer) = mailbox.answer.take() else {
                return Poll::Pending;
            };
            mailbox.pending.take();
            self.waiting = false;
            self.line.take();
            return match answer {
                TransferAnswer::Value(_) => Poll::Ready(Ok(())),
                TransferAnswer::Failed => {
                    Poll::Ready(Err(ActionError::Failed(Arc::from("bank callback failed"))))
                }
            };
        }
        if mailbox.pending.is_some() || mailbox.answer.is_some() {
            return Poll::Pending;
        }
        mailbox.pending = Some(TransferCall {
            hook: "log",
            args: vec![Value::String(line.clone())],
        });
        self.waiting = true;
        Poll::Pending
    }
}

pub(super) fn lock_hooks(hooks: &Mutex<TransferHooks>) -> std::sync::MutexGuard<'_, TransferHooks> {
    hooks
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(super) fn unavailable(message: &'static str) -> ActionError {
    ActionError::Unavailable(Arc::from(message))
}
