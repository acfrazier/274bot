//! M-279 NPC bank access policy, shared by the compat and native adapters.

use crate::interact::InteractReq;
use api::snapshot::ChatOptionView;

pub(crate) const READY_MS: u64 = 4_000;
pub(crate) const PAGE_ACK_MS: u64 = 3_000;
pub(crate) const CONTINUE_TICKS: u64 = 1;
pub(crate) const CHOICE_TICKS: u64 = 2;
pub(crate) const NPC_DIALOG_MS: u64 = 6_000;
pub(crate) const NPC_OPEN_MS: u64 = 3_000;
const NPC_ATTEMPTS: u8 = 3;
const NPC_PRESSES: u8 = 12;

#[derive(Clone, Copy)]
pub(crate) enum NpcOp<'a> {
    Name(&'a str),
    Index(i32),
}

pub(crate) struct Intent<'a> {
    pub name: &'a str,
    pub op: NpcOp<'a>,
    pub choose: &'a str,
}

pub(crate) struct Banker {
    pub name: String,
    pub action: String,
    pub index: i32,
}

#[derive(Clone, Copy)]
pub(crate) struct Chat {
    pub tick: u64,
    pub modal: i32,
    pub can_continue: bool,
}

impl Chat {
    fn open(self) -> bool {
        self.modal != -1
    }
}

pub(crate) trait Context {
    type Error;
    fn bank_open(&self) -> bool;
    fn bank_loaded(&self) -> bool;
    fn chat(&self) -> Chat;
    fn banker(&self, name: &str, op: NpcOp<'_>) -> Option<Banker>;
    fn choice(&self, choose: &str) -> Option<i32>;
    fn arm(&mut self, millis: u64);
    fn expired(&mut self) -> bool;
    fn emit(&mut self, request: InteractReq) -> Result<(), Self::Error>;
}

pub(crate) enum Note {
    NoBanker,
    NoDialogue,
    NotOpened,
    Unloaded,
}

impl Note {
    pub fn message(self, name: &str) -> String {
        match self {
            Self::NoBanker => format!("no '{name}' in the scene to bank with"),
            Self::NoDialogue => format!("'{name}' never opened a dialogue"),
            Self::NotOpened => format!("could not get {name} to open the bank"),
            Self::Unloaded => "bank: opened but the item list never arrived".into(),
        }
    }
}

pub(crate) enum Step {
    Wait,
    Note(Note),
    Done(bool),
}

#[derive(Clone, Copy)]
enum Phase {
    Attempt,
    WaitDialog,
    Delay,
    Drive,
    Press,
    Settle,
    Ready,
    ReadyWait,
    Finish(bool),
}

/// The adapters retain the intent and supply their existing pause-aware clock.
/// Sequencing contains neither isolate state nor a second native dialogue loop.
#[derive(Clone, Copy)]
pub(crate) struct NpcAccess {
    phase: Phase,
    attempt: u8,
    presses: u8,
    choice: bool,
    ack_modal: i32,
    due: Option<u64>,
}

impl NpcAccess {
    pub fn new() -> Self {
        Self {
            phase: Phase::Attempt,
            attempt: 0,
            presses: 0,
            choice: false,
            ack_modal: -1,
            due: None,
        }
    }

    pub fn step<C: Context>(&mut self, intent: Intent<'_>, cx: &mut C) -> Result<Step, C::Error> {
        loop {
            let outcome = match self.phase {
                Phase::Attempt => self.on_attempt(&intent, cx)?,
                Phase::WaitDialog => self.on_wait_dialog(cx),
                Phase::Delay => self.on_delay(cx),
                Phase::Drive => self.on_drive(&intent, cx)?,
                Phase::Press => self.on_press(cx),
                Phase::Settle => self.on_settle(cx),
                Phase::Ready => self.on_ready(cx),
                Phase::ReadyWait => self.on_ready_wait(cx),
                Phase::Finish(open) => Some(Step::Done(open)),
            };
            if let Some(step) = outcome {
                return Ok(step);
            }
        }
    }

    /// `Attempt`: open the banker's dialogue, or give up on this attempt.
    fn on_attempt<C: Context>(
        &mut self,
        intent: &Intent<'_>,
        cx: &mut C,
    ) -> Result<Option<Step>, C::Error> {
        if self.attempt >= NPC_ATTEMPTS || cx.bank_open() {
            self.phase = Phase::Ready;
            if !cx.bank_open() {
                return Ok(Some(Step::Note(Note::NotOpened)));
            }
            return Ok(None);
        }
        let chat = cx.chat();
        if chat.open() || chat.can_continue {
            self.presses = 0;
            self.phase = Phase::Drive;
            return Ok(None);
        }
        let Some(banker) = cx.banker(intent.name, intent.op) else {
            self.due = Some(chat.tick.saturating_add(1));
            self.phase = Phase::Delay;
            return Ok(Some(Step::Note(Note::NoBanker)));
        };
        cx.arm(NPC_DIALOG_MS);
        cx.emit(InteractReq::Npc {
            name: banker.name,
            action: banker.action,
            index: Some(banker.index),
        })?;
        self.phase = Phase::WaitDialog;
        Ok(Some(Step::Wait))
    }

    /// `WaitDialog`: the dialogue opened, or the wait for it expired.
    fn on_wait_dialog<C: Context>(&mut self, cx: &mut C) -> Option<Step> {
        let chat = cx.chat();
        if chat.open() || chat.can_continue || cx.bank_open() {
            self.presses = 0;
            self.phase = Phase::Drive;
            None
        } else if cx.expired() {
            self.attempt += 1;
            self.phase = Phase::Attempt;
            Some(Step::Note(Note::NoDialogue))
        } else {
            Some(Step::Wait)
        }
    }

    /// `Delay`: wait out the tick the missing banker was last seen by.
    fn on_delay<C: Context>(&mut self, cx: &mut C) -> Option<Step> {
        if self.due.is_some_and(|due| cx.chat().tick < due) {
            return Some(Step::Wait);
        }
        self.phase = Phase::Attempt;
        self.attempt += 1;
        self.due = None;
        None
    }

    /// `Drive`: answer the open choice, continue the page, or settle.
    fn on_drive<C: Context>(
        &mut self,
        intent: &Intent<'_>,
        cx: &mut C,
    ) -> Result<Option<Step>, C::Error> {
        if self.presses >= NPC_PRESSES || cx.bank_open() {
            self.arm_open_window(cx);
            return Ok(None);
        }
        let chat = cx.chat();
        let option = (!intent.choose.is_empty())
            .then(|| cx.choice(intent.choose))
            .flatten();
        let (request, choice) = match option {
            Some(option) => (InteractReq::Answer { option }, true),
            None if chat.can_continue => {
                (InteractReq::ContinueDialog { component_id: None }, false)
            }
            None => {
                self.arm_open_window(cx);
                return Ok(None);
            }
        };
        cx.arm(PAGE_ACK_MS);
        cx.emit(request)?;
        self.choice = choice;
        self.ack_modal = chat.modal;
        self.due = None;
        self.phase = Phase::Press;
        Ok(Some(Step::Wait))
    }

    /// Arm the bank-open window and wait for the bank to settle.
    fn arm_open_window<C: Context>(&mut self, cx: &mut C) {
        cx.arm(NPC_OPEN_MS);
        self.phase = Phase::Settle;
    }

    /// `Press`: wait for the page to acknowledge the last press, then press again.
    fn on_press<C: Context>(&mut self, cx: &mut C) -> Option<Step> {
        let chat = cx.chat();
        if let Some(due) = self.due {
            if chat.tick < due {
                return Some(Step::Wait);
            }
        } else {
            let acked = chat.modal != self.ack_modal
                || if self.choice {
                    chat.can_continue
                } else {
                    !chat.can_continue
                };
            if acked {
                let ticks = if self.choice {
                    CHOICE_TICKS
                } else {
                    CONTINUE_TICKS
                };
                self.due = Some(chat.tick.saturating_add(ticks));
                return Some(Step::Wait);
            }
            if !cx.expired() {
                return Some(Step::Wait);
            }
        }
        self.presses += 1;
        self.phase = Phase::Drive;
        None
    }

    /// `Settle`: the bank opened, or the open window expired.
    fn on_settle<C: Context>(&mut self, cx: &mut C) -> Option<Step> {
        if !cx.bank_open() && !cx.expired() {
            return Some(Step::Wait);
        }
        self.attempt += 1;
        self.phase = Phase::Attempt;
        None
    }

    /// `Ready`: the bank is open; wait for its item list unless it is loaded.
    fn on_ready<C: Context>(&mut self, cx: &mut C) -> Option<Step> {
        if !cx.bank_open() {
            self.phase = Phase::Finish(false);
            return None;
        }
        if cx.bank_loaded() {
            self.phase = Phase::Finish(true);
            return None;
        }
        cx.arm(READY_MS);
        self.phase = Phase::ReadyWait;
        Some(Step::Wait)
    }

    /// `ReadyWait`: the item list arrives, the bank closes, or the wait expires.
    fn on_ready_wait<C: Context>(&mut self, cx: &mut C) -> Option<Step> {
        if !cx.bank_open() {
            self.phase = Phase::Finish(false);
            None
        } else if cx.bank_loaded() {
            self.phase = Phase::Finish(true);
            None
        } else if cx.expired() {
            self.phase = Phase::Finish(true);
            Some(Step::Note(Note::Unloaded))
        } else {
            Some(Step::Wait)
        }
    }
}

pub(crate) fn name_matches(actual: &str, wanted: &str) -> bool {
    let actual = actual.trim();
    let wanted = wanted.trim();
    if actual.is_ascii() && wanted.is_ascii() {
        actual.eq_ignore_ascii_case(wanted)
    } else {
        actual
            .chars()
            .flat_map(char::to_lowercase)
            .eq(wanted.chars().flat_map(char::to_lowercase))
    }
}

pub(crate) fn action_matches(actual: &str, index: usize, wanted: NpcOp<'_>) -> bool {
    if actual.is_empty() || actual == "hidden" {
        return false;
    }
    match wanted {
        NpcOp::Name(name) => name_matches(actual, name),
        NpcOp::Index(op) => usize::try_from(op).is_ok_and(|op| index + 1 == op),
    }
}

pub(crate) fn option_matches(actual: &str, wanted: &str) -> bool {
    if wanted.is_empty() {
        return false;
    }
    if actual.is_ascii() && wanted.is_ascii() {
        return actual
            .as_bytes()
            .windows(wanted.len())
            .any(|window| window.eq_ignore_ascii_case(wanted.as_bytes()));
    }
    actual
        .char_indices()
        .any(|(at, _)| starts_folded(&actual[at..], wanted))
}

/// Whether `actual` begins with `wanted`, compared after per-char lowercasing.
fn starts_folded(actual: &str, wanted: &str) -> bool {
    let mut actual = actual.chars().flat_map(char::to_lowercase);
    wanted
        .chars()
        .flat_map(char::to_lowercase)
        .all(|wanted| actual.next() == Some(wanted))
}

/// The banker both adapters pick from native scene rows: named `name`,
/// carrying `op` (by label or by packed 1-based index), nearest first from the
/// explicit player network path head.
///
/// A row with no posted name reads as empty, so it can only match an empty
/// wanted name; adapters never ask for one.
pub(crate) fn banker_scan<'a>(
    rows: &'a [api::snapshot::NpcView],
    here: api::snapshot::WorldTile,
    name: &str,
    op: NpcOp<'_>,
) -> Option<(&'a api::snapshot::NpcView, &'a str)> {
    rows.iter()
        .filter(|row| name_matches(row.name.as_deref().unwrap_or_default(), name))
        .filter_map(|row| Some((row, offered_action(row, op)?)))
        .min_by_key(|(row, _)| api::query::chebyshev_to(here, row.network))
}

/// The first action label on `row` that `op` selects, with its index in `row`.
fn offered_action<'a>(row: &'a api::snapshot::NpcView, op: NpcOp<'_>) -> Option<&'a str> {
    row.actions.iter().enumerate().find_map(|(index, label)| {
        let label = label.as_deref()?;
        action_matches(label, index, op).then_some(label)
    })
}

/// The 1-based dialogue index of the first chat option whose text matches `choose`.
pub(crate) fn choice_index(options: Option<&[ChatOptionView]>, choose: &str) -> Option<i32> {
    options?
        .iter()
        .position(|option| option_matches(&option.text, choose))
        .and_then(|index| i32::try_from(index + 1).ok())
}
