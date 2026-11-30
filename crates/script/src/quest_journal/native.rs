//! One click, selected title/root validation, capture, permitted modal close,
//! observed close.
use crate::interact::{InteractReq, ModalCloseCapability};
use crate::native::{ActionContext, ActionError, NativeMachine, QuietReadLease, WaitDeadline};
use api::quest_facts::QuestCatalog;
use api::quest_progress::{EvidenceStamp, JournalRead};
use api::selected::{ClientRevision, FactKey};
use std::{sync::Arc, task::Poll, time::Duration};

#[path = "native_377.rs"]
mod revision_377;

#[derive(Clone, Copy)]
enum Layout {
    R289,
    R377,
}

impl Layout {
    fn root(self) -> i32 {
        match self {
            Self::R289 => ROOT_289,
            Self::R377 => revision_377::ROOT,
        }
    }

    fn title(self) -> i32 {
        match self {
            Self::R289 => TITLE_289,
            Self::R377 => revision_377::TITLE,
        }
    }

    fn capture<'a>(
        self,
        snapshot: api::snapshot::SnapshotView<'_>,
        page_lines: impl Iterator<Item = &'a str>,
    ) -> Result<Arc<[Arc<str>]>, ActionError> {
        match self {
            Self::R289 => Ok(page_lines.map(Arc::<str>::from).collect()),
            Self::R377 => Ok(revision_377::body(snapshot)?
                .into_iter()
                .filter(|line| !line.is_empty())
                .map(Arc::<str>::from)
                .collect()),
        }
    }

    fn unchanged<'a>(
        self,
        snapshot: api::snapshot::SnapshotView<'_>,
        page_lines: impl Iterator<Item = &'a str>,
        lines: &[Arc<str>],
    ) -> Result<bool, ActionError> {
        Ok(match self {
            Self::R289 => page_lines.eq(lines.iter().map(AsRef::as_ref)),
            Self::R377 => revision_377::body(snapshot)?
                .into_iter()
                .filter(|line| !line.is_empty())
                .eq(lines.iter().map(AsRef::as_ref)),
        })
    }
}

// Selected 289 interface.pack: questjournal_scroll and :ifquestname. The
// generic player/quest_journal.rs2 opens this root for every roster journal.
pub const ROOT_289: i32 = 8134;
pub const TITLE_289: i32 = 8144;
/// Each phase's window in observed game ticks (5 × 600 ms = the former 3 s).
/// A host hitch that freezes the snapshot does not spend it.
const WINDOW_TICKS: u64 = 5;
const OVERALL: Duration = Duration::from_secs(8);
pub struct JournalRequest {
    pub quest: FactKey,
    pub facts: Arc<QuestCatalog>,
    pub modal_close: ModalCloseCapability,
}

enum Phase {
    CloseAllowedModal,
    ClosingAllowedModal { request: u64, target_root: i32 },
    Click,
    Acquire { request: u64 },
    Adopt { before: EvidenceStamp },
    Close,
    Closing { request: u64 },
}

pub struct JournalMachine {
    quest: FactKey,
    title: Arc<str>,
    component: i32,
    colour: i32,
    layout: Layout,
    modal_close: ModalCloseCapability,
    lease: Option<QuietReadLease>,
    phase: Phase,
    deadline_tick: u64,
    overall_deadline: Duration,
    acquired: Option<EvidenceStamp>,
    lines: Arc<[Arc<str>]>,
}

fn failure(reason: &'static str) -> ActionError {
    ActionError::Failed(Arc::from(reason))
}

pub fn title_matches(actual: &str, expected: &str) -> bool {
    // The selected server prefixes the title with @dre@. Do not infer a title
    // from body position or accept a different quest on the same root.
    actual.strip_prefix("@dre@").unwrap_or(actual).trim() == expected
}

fn strictly_later(actual: EvidenceStamp, before: EvidenceStamp) -> bool {
    actual.meets(before) && actual != before
}

fn display_title(actual: &str) -> &str {
    actual.strip_prefix("@dre@").unwrap_or(actual).trim()
}

fn foreign_modal_failure(root: i32, texts: &[String]) -> Option<ActionError> {
    if root >= 0 {
        let text = texts.iter().find(|text| !text.is_empty());
        return Some(match text {
            Some(text) => ActionError::Failed(Arc::from(format!(
                "journal blocked by modal root {root} ({text})"
            ))),
            None => ActionError::Failed(Arc::from(format!("journal blocked by modal root {root}"))),
        });
    }
    texts.iter().find(|text| !text.is_empty()).map(|text| {
        ActionError::Failed(Arc::from(format!("journal blocked by modal text ({text})")))
    })
}
impl NativeMachine for JournalMachine {
    type Args = JournalRequest;
    type Output = JournalRead;

    fn begin(args: JournalRequest, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        let layout = match cx.revision() {
            ClientRevision::R289 => Layout::R289,
            ClientRevision::R377 => Layout::R377,
            _ => {
                return Err(ActionError::Unavailable(Arc::from(
                    "journal interface unavailable for selected revision",
                )));
            }
        };
        let facts = args
            .facts
            .quest(args.quest.0.as_ref())
            .map_err(|_| failure("unknown journal quest"))?;
        let title = facts
            .journal_title
            .as_ref()
            .ok_or_else(|| failure("journal title unavailable"))?;
        let expected_component = if matches!(layout, Layout::R377) {
            Some(revision_377::admit(facts)?)
        } else {
            None
        };
        let modal_close = args.modal_close;

        let snapshot = cx.snapshot();
        let pair = snapshot.main_modal().ok_or(ActionError::Busy)?;
        let chat = snapshot.chat_modal().ok_or(ActionError::Busy)?;
        let phase = if chat.value.root != -1
            || !chat.value.texts.is_empty()
            || chat.value.continue_component_id >= 0
        {
            return Err(ActionError::Busy);
        } else if pair.value.root == layout.root() {
            match snapshot.journal_widgets(layout.root(), layout.title()) {
                Some(page) if title_matches(page.value.title, title) => {
                    Phase::Adopt { before: page.stamp }
                }
                Some(page) => {
                    return Err(ActionError::Failed(Arc::from(format!(
                        "journal blocked by quest journal '{}'",
                        display_title(page.value.title)
                    ))));
                }
                None => return Err(ActionError::Busy),
            }
        } else if modal_close.allows(pair.value.root) {
            if snapshot
                .count_dialog_open()
                .is_none_or(|dialog| dialog.value)
            {
                return Err(ActionError::Busy);
            }
            Phase::CloseAllowedModal
        } else if pair.value.root != -1 || !pair.value.texts.is_empty() {
            return Err(foreign_modal_failure(pair.value.root, pair.value.texts)
                .unwrap_or(ActionError::Busy));
        } else {
            Phase::Click
        };
        let rows = snapshot
            .quest_statuses()
            .ok_or_else(|| failure("quest tab unavailable"))?;
        let row = rows
            .value
            .iter()
            .find(|row| row.name.eq_ignore_ascii_case(&facts.display))
            .filter(|row| row.component_id >= 0)
            .ok_or_else(|| failure("quest row unavailable"))?;
        if expected_component.is_some_and(|expected| row.component_id != expected) {
            return Err(failure("selected 377 journal quest row component mismatch"));
        }
        let component = row.component_id;
        let colour = row.colour;
        let title = Arc::clone(title);
        // The lease carries this machine's own window (`poll`: `tick >=
        // deadline_tick` fails the read); each new window renews it.
        let deadline_tick = cx.evidence().tick + WINDOW_TICKS;
        let lease = cx.begin_quiet_read(cx.action_id(), WaitDeadline::Tick(deadline_tick))?;
        Ok(Self {
            quest: args.quest,
            title,
            component,
            colour,
            layout,
            modal_close,
            lease: Some(lease),
            phase,
            deadline_tick,
            overall_deadline: cx.active_now() + OVERALL,
            acquired: None,
            lines: Arc::from([]),
        })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<JournalRead, ActionError>> {
        if cx.active_now() >= self.overall_deadline {
            return Poll::Ready(Err(failure("journal transaction timeout")));
        }
        if !self.lease.as_ref().is_some_and(QuietReadLease::live) {
            return Poll::Ready(Err(failure("journal quiet lease expired")));
        }
        if cx.evidence().tick >= self.deadline_tick {
            return Poll::Ready(Err(failure("journal modal timeout")));
        }
        let snapshot = cx.snapshot();
        let Some(pair) = snapshot.main_modal() else {
            return Poll::Pending;
        };
        // A capture falls through to the Close arm on the same poll: the
        // click that produced the page spent an earlier tick's event, so the
        // CloseModal goes out on the capture tick (TICK-FIX #6, E-Q6).
        loop {
            match self.phase {
                Phase::CloseAllowedModal => {
                    if snapshot.chat_modal().is_none_or(|chat| {
                        chat.value.root != -1
                            || !chat.value.texts.is_empty()
                            || chat.value.continue_component_id >= 0
                    }) || snapshot
                        .count_dialog_open()
                        .is_none_or(|dialog| dialog.value)
                    {
                        return Poll::Ready(Err(ActionError::Busy));
                    }
                    if pair.value.root == -1 && pair.value.texts.is_empty() {
                        self.phase = Phase::Click;
                        self.arm_window(cx);
                        continue;
                    }
                    if !self.modal_close.allows(pair.value.root) {
                        return Poll::Ready(Err(foreign_modal_failure(
                            pair.value.root,
                            pair.value.texts,
                        )
                        .unwrap_or(ActionError::Busy)));
                    }
                    match cx.emit(InteractReq::CloseModal) {
                        Ok(request) => {
                            self.phase = Phase::ClosingAllowedModal {
                                request,
                                target_root: pair.value.root,
                            };
                            self.arm_window(cx);
                        }
                        Err(ActionError::BudgetExhausted) => return Poll::Pending,
                        Err(error) => return Poll::Ready(Err(error)),
                    }
                }
                Phase::ClosingAllowedModal {
                    request,
                    target_root,
                } => {
                    let Some(receipt) = cx.interaction_receipt(request) else {
                        return Poll::Pending;
                    };
                    if !receipt.accepted {
                        return Poll::Ready(Err(failure("path modal close refused")));
                    }
                    if !pair.stamp.meets(receipt.evidence) || pair.stamp == receipt.evidence {
                        return Poll::Pending;
                    }
                    if snapshot.chat_modal().is_none_or(|chat| {
                        chat.value.root != -1
                            || !chat.value.texts.is_empty()
                            || chat.value.continue_component_id >= 0
                    }) || snapshot
                        .count_dialog_open()
                        .is_none_or(|dialog| dialog.value)
                    {
                        return Poll::Ready(Err(ActionError::Busy));
                    }
                    if self.modal_close.target_closed(target_root, pair.value.root) {
                        if pair.value.root == -1 && pair.value.texts.is_empty() {
                            self.phase = Phase::Click;
                            self.arm_window(cx);
                            continue;
                        }
                        if self.modal_close.allows(pair.value.root) {
                            self.phase = Phase::CloseAllowedModal;
                            self.arm_window(cx);
                            continue;
                        }
                        return Poll::Ready(Err(foreign_modal_failure(
                            pair.value.root,
                            pair.value.texts,
                        )
                        .unwrap_or(ActionError::Busy)));
                    }
                    return Poll::Pending;
                }
                Phase::Click => {
                    if pair.value.root != -1
                        || !pair.value.texts.is_empty()
                        || snapshot.chat_modal().is_none_or(|chat| {
                            chat.value.root != -1 || chat.value.continue_component_id >= 0
                        })
                    {
                        return Poll::Ready(Err(ActionError::Busy));
                    }
                    match cx.emit(InteractReq::IfButton {
                        component_id: self.component,
                    }) {
                        Ok(request) => {
                            self.phase = Phase::Acquire { request };
                            self.arm_window(cx);
                        }
                        Err(ActionError::BudgetExhausted) => {}
                        Err(error) => return Poll::Ready(Err(error)),
                    }
                }
                Phase::Acquire { request } => {
                    let Some(receipt) = cx.interaction_receipt(request) else {
                        return Poll::Pending;
                    };
                    if !receipt.accepted {
                        return Poll::Ready(Err(failure("journal click refused")));
                    }
                    if !pair.stamp.meets(receipt.evidence) || pair.stamp == receipt.evidence {
                        return Poll::Pending;
                    }
                    if pair.value.root == -1 && pair.value.texts.is_empty() {
                        return Poll::Pending;
                    }
                    if self.modal_close.allows(pair.value.root) {
                        self.phase = Phase::CloseAllowedModal;
                        self.arm_window(cx);
                        continue;
                    }
                    if pair.value.root != self.layout.root() {
                        return Poll::Ready(Err(foreign_modal_failure(
                            pair.value.root,
                            pair.value.texts,
                        )
                        .unwrap_or(failure("journal root changed"))));
                    }
                    let Some(page) =
                        snapshot.journal_widgets(self.layout.root(), self.layout.title())
                    else {
                        return Poll::Pending;
                    };
                    if !title_matches(page.value.title, &self.title) {
                        return Poll::Ready(Err(failure("journal title changed")));
                    }
                    self.lines = match self.layout.capture(snapshot, page.value.lines()) {
                        Ok(lines) => lines,
                        Err(error) => return Poll::Ready(Err(error)),
                    };
                    self.acquired = Some(page.stamp);
                    self.phase = Phase::Close;
                    self.arm_window(cx);
                    continue;
                }
                Phase::Adopt { before } => {
                    if snapshot
                        .chat_modal()
                        .is_none_or(|chat| chat.value.root != -1 || !chat.value.texts.is_empty())
                    {
                        return Poll::Ready(Err(failure("journal ownership lost before close")));
                    }
                    let Some(page) =
                        snapshot.journal_widgets(self.layout.root(), self.layout.title())
                    else {
                        return Poll::Ready(Err(failure("journal ownership lost before close")));
                    };
                    if !strictly_later(page.stamp, before)
                        || !title_matches(page.value.title, &self.title)
                    {
                        if !strictly_later(page.stamp, before) {
                            return Poll::Pending;
                        }
                        return Poll::Ready(Err(failure("journal ownership lost before close")));
                    }
                    self.lines = match self.layout.capture(snapshot, page.value.lines()) {
                        Ok(lines) => lines,
                        Err(error) => return Poll::Ready(Err(error)),
                    };
                    self.acquired = Some(page.stamp);
                    self.phase = Phase::Close;
                    self.arm_window(cx);
                    continue;
                }
                Phase::Close => {
                    if snapshot
                        .chat_modal()
                        .is_none_or(|chat| chat.value.root != -1 || !chat.value.texts.is_empty())
                    {
                        return Poll::Ready(Err(failure("journal ownership lost before close")));
                    }
                    let Some(page) =
                        snapshot.journal_widgets(self.layout.root(), self.layout.title())
                    else {
                        return Poll::Ready(Err(failure("journal ownership lost before close")));
                    };
                    if !title_matches(page.value.title, &self.title)
                        || !match self
                            .layout
                            .unchanged(snapshot, page.value.lines(), &self.lines)
                        {
                            Ok(unchanged) => unchanged,
                            Err(error) => return Poll::Ready(Err(error)),
                        }
                    {
                        return Poll::Ready(Err(failure("journal ownership lost before close")));
                    }
                    match cx.emit(InteractReq::CloseModal) {
                        Ok(request) => {
                            self.phase = Phase::Closing { request };
                            self.arm_window(cx);
                        }
                        Err(ActionError::BudgetExhausted) => {}
                        Err(error) => return Poll::Ready(Err(error)),
                    }
                }
                Phase::Closing { request } => {
                    let Some(receipt) = cx.interaction_receipt(request) else {
                        return Poll::Pending;
                    };
                    if !receipt.accepted {
                        return Poll::Ready(Err(failure("journal close refused")));
                    }
                    if !pair.stamp.meets(receipt.evidence) || pair.stamp == receipt.evidence {
                        return Poll::Pending;
                    }
                    if snapshot
                        .chat_modal()
                        .is_none_or(|chat| chat.value.root != -1 || !chat.value.texts.is_empty())
                    {
                        return Poll::Ready(Err(failure("journal ownership lost while closing")));
                    }
                    if pair.value.root == -1 && pair.value.texts.is_empty() {
                        let closed = pair.stamp;
                        if let Some(lease) = self.lease.take() {
                            cx.end_quiet_read(lease);
                        }
                        return Poll::Ready(Ok(JournalRead {
                            quest: self.quest.clone(),
                            root: self.layout.root(),
                            lines: Arc::clone(&self.lines),
                            colour: Some(self.colour),
                            acquired: self.acquired.expect("captured before close"),
                            closed,
                        }));
                    }
                    if pair.value.root != self.layout.root() {
                        return Poll::Ready(Err(failure("journal ownership lost while closing")));
                    }
                }
            }
            return Poll::Pending;
        }
    }

    fn cancel(&mut self) {
        // Revocation precedes this callback. No compensating close can target
        // somebody else's modal; releasing the lease is unconditional.
        self.lease = None;
    }
}

impl JournalMachine {
    /// Arm the next phase's window and renew the lease's deadline with it.
    fn arm_window(&mut self, cx: &mut ActionContext<'_>) {
        self.deadline_tick = cx.evidence().tick + WINDOW_TICKS;
        if let Some(lease) = &self.lease {
            cx.renew_quiet_read(lease, WaitDeadline::Tick(self.deadline_tick));
        }
    }
}

#[cfg(test)]
#[path = "native_tests.rs"]
pub mod tests;

#[cfg(test)]
#[path = "native_377_tests.rs"]
mod tests_377;
