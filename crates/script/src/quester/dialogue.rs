//! Self-contained dialogue continuation & option chooser for Quester.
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
const CLOSE_QUIET_TICKS: u64 = 8;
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
    until_dialog: Option<String>,
    saw_until_dialog: bool,
    saw_open: bool,
    start_tick: Option<u64>,
    last_send_tick: Option<u64>,
    last_continue_page: Option<u64>,
    last_options: Vec<String>,
    closed_since_tick: Option<u64>,
    turns: u16,
    emit: PendingEmit,
}

enum ChatAction {
    Answer(i32, Option<usize>, Vec<String>),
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
            until_dialog: None,
            saw_until_dialog: false,
            saw_open: false,
            start_tick: None,
            last_send_tick: None,
            last_continue_page: None,
            last_options: Vec::new(),
            closed_since_tick: None,
            turns: 0,
            emit: PendingEmit::new(),
        }
    }

    pub fn saw_open(&self) -> bool {
        self.saw_open
    }

    pub fn with_until_dialog(mut self, needle: Option<String>) -> Self {
        self.until_dialog = needle.map(|s| s.to_ascii_lowercase());
        self
    }

    pub fn poll(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
    ) -> DialoguePoll {
        let consumed = self.emit.busy();
        if consumed && !(self.emit.poll(actions, cx) == Some(true) && cx.may_continue_this_tick()) {
            return DialoguePoll::Working;
        }
        if self.turns >= MAX_DIALOGUE_TURNS {
            return DialoguePoll::TimedOut;
        }
        let tick = cx.evidence().tick;
        let start = *self.start_tick.get_or_insert(tick);
        self.observe_dialog_text(cx);
        let action = self.inspect_chat(cx);
        if consumed && !self.is_new_page(&action, cx) {
            return DialoguePoll::Working;
        }
        match action {
            ChatAction::Answer(pick, used_idx, opts) => {
                self.send_answer(actions, cx, tick, pick, used_idx, opts);
                DialoguePoll::Working
            }
            ChatAction::Continue(comp) => {
                self.send_continue(actions, cx, tick, comp);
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

    fn send_answer(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        tick: u64,
        pick: i32,
        used_idx: Option<usize>,
        opts: Vec<String>,
    ) {
        self.saw_open = true;
        self.closed_since_tick = None;
        let min_gap = if opts == self.last_options { 2 } else { 1 };
        let ready = self
            .last_send_tick
            .is_none_or(|t| tick.saturating_sub(t) >= min_gap);
        if ready
            && self
                .emit
                .send(actions, cx, InteractReq::Answer { option: pick })
        {
            if let Some(slot) = used_idx.and_then(|idx| self.used.get_mut(idx)) {
                *slot = true;
            }
            self.last_send_tick = Some(tick);
            self.last_continue_page = None;
            self.last_options = opts;
            self.turns = self.turns.saturating_add(1);
        }
    }

    fn send_continue(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        tick: u64,
        comp: Option<i32>,
    ) {
        self.saw_open = true;
        self.closed_since_tick = None;
        let page = continue_page(cx);
        if self.last_send_tick != Some(tick)
            && self.emit.send(
                actions,
                cx,
                InteractReq::ContinueDialog { component_id: comp },
            )
        {
            self.last_send_tick = Some(tick);
            self.last_continue_page = Some(page);
            self.last_options.clear();
            self.turns = self.turns.saturating_add(1);
        }
    }

    fn is_new_page(&self, action: &ChatAction, cx: &ActionContext<'_>) -> bool {
        match action {
            ChatAction::Answer(..) => true,
            ChatAction::Continue(_) => self.last_continue_page != Some(continue_page(cx)),
            ChatAction::Wait | ChatAction::Closed => false,
        }
    }

    fn inspect_chat(&self, cx: &ActionContext<'_>) -> ChatAction {
        let snapshot = cx.snapshot();
        let options = snapshot.chat_options().map_or(&[][..], |o| o.value);
        let has_continue = snapshot.chat_continue().is_some_and(|c| c.value >= 0);
        let modal_open = snapshot.chat_modal().is_some_and(|m| m.value.root >= 0);
        if !options.is_empty() {
            let (pick, used_idx) = pick_option(&self.choices, &self.used, options);
            let texts = options.iter().map(|opt| opt.text.clone()).collect();
            ChatAction::Answer(pick, used_idx, texts)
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

    fn observe_dialog_text(&mut self, cx: &ActionContext<'_>) {
        let Some(needle) = self.until_dialog.as_deref() else {
            return;
        };
        if self.saw_until_dialog {
            return;
        }
        let snap = cx.snapshot();
        let Some(modal) = snap.chat_modal() else {
            return;
        };
        if modal
            .value
            .texts
            .iter()
            .any(|line| line.to_ascii_lowercase().contains(needle))
        {
            self.saw_until_dialog = true;
        }
    }

    fn poll_closed(&mut self, tick: u64, start: u64) -> DialoguePoll {
        if self.saw_open {
            let since = *self.closed_since_tick.get_or_insert(tick);
            if tick.saturating_sub(since) >= CLOSE_QUIET_TICKS {
                if self.until_dialog.is_some() && !self.saw_until_dialog {
                    return DialoguePoll::TimedOut;
                }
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

fn continue_page(cx: &ActionContext<'_>) -> u64 {
    cx.snapshot().chat_modal().map_or(0, |modal| {
        api::snapshot::chat_page_fingerprint(modal.value.texts, std::iter::empty())
    })
}

fn pick_option(
    prefer: &[String],
    used: &[bool],
    options: &[ChatOptionView],
) -> (i32, Option<usize>) {
    if let Some((pref_idx, opt_idx)) = find_matching_option(prefer, used, options, true) {
        return ((opt_idx + 1) as i32, Some(pref_idx));
    }
    if let Some((_, opt_idx)) = find_matching_option(prefer, used, options, false) {
        return ((opt_idx + 1) as i32, None);
    }
    (1, None)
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
