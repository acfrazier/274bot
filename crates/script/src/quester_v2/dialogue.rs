//! Self-contained dialogue continuation & option chooser for Quester v2.
//!
//! Reads `chat_options`, `chat_continue`, and `chat_modal` directly from
//! `SnapshotView` and emits `InteractReq::ContinueDialog` / `InteractReq::Answer`
//! with a bounded quiet-tick close window so it has zero coupling to legacy
//! `quester::families::dialogue`.

use super::emit::PendingEmit;
use crate::interact::InteractReq;
use crate::native::{ActionContext, NativeActions};
use api::snapshot::ChatOptionView;

/// Quiet ticks after the chat box closes before a conversation counts as done.
/// Must exceed 3 ticks so dialogues that `if_close; p_delay(3);` before the
/// next menu (e.g. Luthas paying for the banana crate) stay alive.
const CLOSE_QUIET_TICKS: u64 = 4;
/// Maximum ticks to wait for an initial chat page after clicking Talk-to.
const OPEN_TIMEOUT_TICKS: u64 = 16;
/// Upper bound on total dialogue answers/continues before timing out a looping menu.
const MAX_DIALOGUE_TURNS: u16 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialoguePoll {
    /// Still conversing or waiting for the next page.
    Working,
    /// Conversation opened and finished cleanly.
    Done,
    /// Timed out waiting for dialogue to open or advance.
    TimedOut,
}

pub struct DialogueDrive {
    choices: Vec<String>,
    used: Vec<bool>,
    saw_open: bool,
    start_tick: Option<u64>,
    last_send_tick: Option<u64>,
    closed_since_tick: Option<u64>,
    turns: u16,
    emit: PendingEmit,
}

enum ChatAction {
    Answer(i32),
    Continue(Option<i32>),
    Wait,
    Closed,
}

impl DialogueDrive {
    pub fn new(choices: Vec<String>) -> Self {
        let len = choices.len();
        Self {
            choices,
            used: vec![false; len],
            saw_open: false,
            start_tick: None,
            last_send_tick: None,
            closed_since_tick: None,
            turns: 0,
            emit: PendingEmit::new(),
        }
    }

    pub fn poll(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
    ) -> DialoguePoll {
        if self.emit.busy() {
            self.emit.poll(actions, cx);
            return DialoguePoll::Working;
        }
        if self.turns >= MAX_DIALOGUE_TURNS {
            return DialoguePoll::TimedOut;
        }
        let tick = cx.evidence().tick;
        let start = *self.start_tick.get_or_insert(tick);
        let action = self.inspect_chat(cx);
        match action {
            ChatAction::Answer(pick) => {
                self.saw_open = true;
                self.closed_since_tick = None;
                if self.last_send_tick != Some(tick)
                    && self
                        .emit
                        .send(actions, cx, InteractReq::Answer { option: pick })
                {
                    self.last_send_tick = Some(tick);
                    self.turns = self.turns.saturating_add(1);
                }
                DialoguePoll::Working
            }
            ChatAction::Continue(comp) => {
                self.saw_open = true;
                self.closed_since_tick = None;
                if self.last_send_tick != Some(tick)
                    && self.emit.send(
                        actions,
                        cx,
                        InteractReq::ContinueDialog { component_id: comp },
                    )
                {
                    self.last_send_tick = Some(tick);
                    self.turns = self.turns.saturating_add(1);
                }
                DialoguePoll::Working
            }
            ChatAction::Wait => {
                self.saw_open = true;
                self.closed_since_tick = None;
                DialoguePoll::Working
            }
            ChatAction::Closed => self.poll_closed(tick, start),
        }
    }

    fn inspect_chat(&mut self, cx: &ActionContext<'_>) -> ChatAction {
        let snapshot = cx.snapshot();
        let options = snapshot.chat_options().map_or(&[][..], |o| o.value);
        let has_continue = snapshot.chat_continue().is_some_and(|c| c.value >= 0);
        let modal_open = snapshot.chat_modal().is_some_and(|m| m.value.root >= 0);
        if !options.is_empty() {
            ChatAction::Answer(pick_option(&self.choices, &mut self.used, options))
        } else if has_continue {
            let comp = snapshot
                .chat_continue()
                .map(|c| c.value)
                .filter(|&v| v >= 0);
            ChatAction::Continue(comp)
        } else if modal_open {
            ChatAction::Wait
        } else {
            ChatAction::Closed
        }
    }

    fn poll_closed(&mut self, tick: u64, start: u64) -> DialoguePoll {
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

fn pick_option(prefer: &[String], used: &mut [bool], options: &[ChatOptionView]) -> i32 {
    if let Some((pref_idx, opt_idx)) = find_matching_option(prefer, used, options, true) {
        if let Some(slot) = used.get_mut(pref_idx) {
            *slot = true;
        }
        return (opt_idx + 1) as i32;
    }
    if let Some((_, opt_idx)) = find_matching_option(prefer, used, options, false) {
        return (opt_idx + 1) as i32;
    }
    1
}

fn find_matching_option(
    prefer: &[String],
    used: &[bool],
    options: &[ChatOptionView],
    unused_only: bool,
) -> Option<(usize, usize)> {
    for (pref_idx, want) in prefer.iter().enumerate() {
        if unused_only && used.get(pref_idx).copied().unwrap_or(false) {
            continue;
        }
        let needle = want.trim().to_ascii_lowercase();
        if needle.is_empty() {
            continue;
        }
        if let Some(opt_idx) = match_choice_text(options, &needle) {
            return Some((pref_idx, opt_idx));
        }
    }
    None
}

fn match_choice_text(options: &[ChatOptionView], needle: &str) -> Option<usize> {
    options
        .iter()
        .position(|opt| opt.text.to_ascii_lowercase().contains(needle))
}
