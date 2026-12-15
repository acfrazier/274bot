//! Self-contained dialogue continuation & option chooser for Quester v2.
//!
//! Reads `chat_options`, `chat_continue`, and `chat_modal` directly from
//! `SnapshotView` and emits `InteractReq::ContinueDialog` / `InteractReq::Answer`
//! with a bounded quiet-tick close window so it has zero coupling to legacy
//! `quester::families::dialogue`.

use crate::interact::InteractReq;
use crate::native::ActionContext;
use api::snapshot::{ChatOptionView, SnapshotView};

/// Quiet ticks after the chat box closes before a conversation counts as done.
const CLOSE_QUIET_TICKS: u64 = 2;
/// Maximum ticks to wait for an initial chat page after clicking Talk-to.
const OPEN_TIMEOUT_TICKS: u64 = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialoguePoll {
    /// Still conversing or waiting for the next page.
    Working,
    /// Conversation opened and finished cleanly.
    Done,
    /// Timed out waiting for dialogue to open or advance.
    TimedOut,
}

#[derive(Debug, Clone)]
pub struct DialogueDrive {
    choices: Vec<String>,
    saw_open: bool,
    start_tick: Option<u64>,
    last_send_tick: Option<u64>,
    closed_since_tick: Option<u64>,
}

impl DialogueDrive {
    pub fn new(choices: Vec<String>) -> Self {
        Self {
            choices,
            saw_open: false,
            start_tick: None,
            last_send_tick: None,
            closed_since_tick: None,
        }
    }

    pub fn poll(
        &mut self,
        cx: &mut ActionContext<'_>,
        snapshot: &SnapshotView<'_>,
    ) -> DialoguePoll {
        let tick = cx.evidence().tick;
        let start = *self.start_tick.get_or_insert(tick);
        let options = snapshot.chat_options().map_or(&[][..], |o| o.value);
        let has_continue = snapshot.chat_continue().is_some_and(|c| c.value >= 0);
        let modal_open = snapshot.chat_modal().is_some_and(|m| m.value.root >= 0);
        let is_open = !options.is_empty() || has_continue || modal_open;

        if is_open {
            self.saw_open = true;
            self.closed_since_tick = None;
            if self.last_send_tick == Some(tick) {
                return DialoguePoll::Working;
            }
            if !options.is_empty() {
                let pick = pick_option(&self.choices, options);
                let _ = cx.emit(InteractReq::Answer { option: pick });
                self.last_send_tick = Some(tick);
            } else if has_continue {
                let comp = snapshot
                    .chat_continue()
                    .map(|c| c.value)
                    .filter(|&v| v >= 0);
                let _ = cx.emit(InteractReq::ContinueDialog { component_id: comp });
                self.last_send_tick = Some(tick);
            }
            return DialoguePoll::Working;
        }

        if self.saw_open {
            let since = *self.closed_since_tick.get_or_insert(tick);
            if tick.saturating_sub(since) >= CLOSE_QUIET_TICKS {
                return DialoguePoll::Done;
            }
            return DialoguePoll::Working;
        }

        if tick.saturating_sub(start) >= OPEN_TIMEOUT_TICKS {
            return DialoguePoll::TimedOut;
        }
        DialoguePoll::Working
    }
}

fn pick_option(prefer: &[String], options: &[ChatOptionView]) -> i32 {
    for want in prefer {
        let needle = want.trim().to_ascii_lowercase();
        if needle.is_empty() {
            continue;
        }
        if let Some((idx, _)) = options
            .iter()
            .enumerate()
            .find(|(_, opt)| opt.text.to_ascii_lowercase().contains(&needle))
        {
            return (idx + 1) as i32;
        }
    }
    1
}
