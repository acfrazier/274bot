//! One click, selected title/root validation, capture, passive modal close,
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
    ClosePassiveModal,
    ClosingPassiveModal { request: u64, target_root: i32 },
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

/// The main modal as one poll observed it.
#[derive(Clone, Copy)]
struct MainModal<'a> {
    root: i32,
    texts: &'a [String],
    stamp: EvidenceStamp,
}

/// One phase step's outcome: `None` re-enters the phase loop, `Some` ends the poll.
type Step = Option<Poll<Result<JournalRead, ActionError>>>;

/// The chat modal holds a message or continue prompt, so the journal may not act.
fn chat_occupied(snapshot: api::snapshot::SnapshotView<'_>) -> bool {
    snapshot
        .chat_modal()
        .is_none_or(|chat| chat.value.root != -1 || !chat.value.texts.is_empty())
}

/// Whether the main modal is a passive interface the journal may close, as a
/// player does before clicking the quest tab: a scroll, book, letter, plaque or
/// any other interface that holds no transaction. A bank, shop, trade or
/// production menu is a transaction another owner drives and is never closed,
/// and `journal_root` is the page being read.
pub(crate) fn passive_modal_closeable(
    snapshot: api::snapshot::SnapshotView<'_>,
    journal_root: i32,
    root: i32,
) -> bool {
    root >= 0
        && root != journal_root
        && !snapshot.bank_session().is_some_and(|bank| bank.value.open)
        && !snapshot.shop().is_some_and(|shop| shop.value.open)
        && !snapshot
            .trade()
            .is_some_and(|trade| trade.value.offer_open || trade.value.confirm_open)
        && !snapshot
            .main_make()
            .is_some_and(|products| !products.value.is_empty())
}

/// The chat modal or a count dialog blocks a close click.
fn close_guard_blocks(snapshot: api::snapshot::SnapshotView<'_>) -> bool {
    snapshot.chat_modal().is_none_or(|chat| {
        chat.value.root != -1
            || !chat.value.texts.is_empty()
            || chat.value.continue_component_id >= 0
    }) || snapshot
        .count_dialog_open()
        .is_none_or(|dialog| dialog.value)
}

fn layout_for(revision: ClientRevision) -> Result<Layout, ActionError> {
    match revision {
        ClientRevision::R289 => Ok(Layout::R289),
        ClientRevision::R377 => Ok(Layout::R377),
        _ => Err(ActionError::Unavailable(Arc::from(
            "journal interface unavailable for selected revision",
        ))),
    }
}

/// The phase a click starts from, given the modals the snapshot shows.
fn initial_phase(
    snapshot: api::snapshot::SnapshotView<'_>,
    layout: Layout,
    title: &str,
) -> Result<Phase, ActionError> {
    let pair = snapshot.main_modal().ok_or(ActionError::Busy)?;
    let chat = snapshot.chat_modal().ok_or(ActionError::Busy)?;
    if chat.value.root != -1
        || !chat.value.texts.is_empty()
        || chat.value.continue_component_id >= 0
    {
        return Err(ActionError::Busy);
    }
    if pair.value.root == layout.root() {
        return match snapshot.journal_widgets(layout.root(), layout.title()) {
            Some(page) if title_matches(page.value.title, title) => {
                Ok(Phase::Adopt { before: page.stamp })
            }
            Some(page) => Err(ActionError::Failed(Arc::from(format!(
                "journal blocked by quest journal '{}'",
                display_title(page.value.title)
            )))),
            None => Err(ActionError::Busy),
        };
    }
    if passive_modal_closeable(snapshot, layout.root(), pair.value.root) {
        if snapshot
            .count_dialog_open()
            .is_none_or(|dialog| dialog.value)
        {
            return Err(ActionError::Busy);
        }
        return Ok(Phase::ClosePassiveModal);
    }
    if pair.value.root != -1 || !pair.value.texts.is_empty() {
        return Err(
            foreign_modal_failure(pair.value.root, pair.value.texts).unwrap_or(ActionError::Busy)
        );
    }
    Ok(Phase::Click)
}

/// The quest's tab row: its component and colour, checked against the 377 admit.
fn quest_row(
    snapshot: api::snapshot::SnapshotView<'_>,
    display: &str,
    expected_component: Option<i32>,
) -> Result<(i32, i32), ActionError> {
    let rows = snapshot
        .quest_statuses()
        .ok_or_else(|| failure("quest tab unavailable"))?;
    let row = rows
        .value
        .iter()
        .find(|row| row.name.eq_ignore_ascii_case(display))
        .filter(|row| row.component_id >= 0)
        .ok_or_else(|| failure("quest row unavailable"))?;
    if expected_component.is_some_and(|expected| row.component_id != expected) {
        return Err(failure("selected 377 journal quest row component mismatch"));
    }
    Ok((row.component_id, row.colour))
}
impl NativeMachine for JournalMachine {
    type Args = JournalRequest;
    type Output = JournalRead;

    fn begin(args: JournalRequest, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        let layout = layout_for(cx.revision())?;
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

        let snapshot = cx.snapshot();
        let phase = initial_phase(snapshot, layout, title)?;
        let (component, colour) = quest_row(snapshot, &facts.display, expected_component)?;
        let title = Arc::clone(title);
        let deadline_tick = cx.evidence().tick + WINDOW_TICKS;
        let lease = cx.begin_quiet_read(cx.action_id(), WaitDeadline::Tick(deadline_tick))?;
        Ok(Self {
            quest: args.quest,
            title,
            component,
            colour,
            layout,
            lease: Some(lease),
            phase,
            deadline_tick,
            overall_deadline: cx.active_now() + OVERALL,
            acquired: None,
            lines: Arc::from([]),
        })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<JournalRead, ActionError>> {
        if let Some(error) = self.timeout_failure(cx) {
            return Poll::Ready(Err(error));
        }
        let snapshot = cx.snapshot();
        let Some(pair) = snapshot.main_modal() else {
            return Poll::Pending;
        };
        let modal = MainModal {
            root: pair.value.root,
            texts: pair.value.texts,
            stamp: pair.stamp,
        };
        loop {
            let step = match self.phase {
                Phase::ClosePassiveModal => self.step_close_passive(snapshot, modal, cx),
                Phase::ClosingPassiveModal {
                    request,
                    target_root,
                } => self.step_closing_passive(snapshot, modal, request, target_root, cx),
                Phase::Click => self.step_click(snapshot, modal, cx),
                Phase::Acquire { request } => self.step_acquire(snapshot, modal, request, cx),
                Phase::Adopt { before } => self.step_adopt(snapshot, before, cx),
                Phase::Close => self.step_close(snapshot, cx),
                Phase::Closing { request } => self.step_closing(snapshot, modal, request, cx),
            };
            if let Some(done) = step {
                return done;
            }
        }
    }

    fn cancel(&mut self) {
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

/// The phase step functions below return `None` to re-enter the phase loop
/// (the original `continue`) and `Some` to end this poll with that result.
impl JournalMachine {
    fn step_close_passive(
        &mut self,
        snapshot: api::snapshot::SnapshotView<'_>,
        modal: MainModal<'_>,
        cx: &mut ActionContext<'_>,
    ) -> Step {
        if close_guard_blocks(snapshot) {
            return Some(Poll::Ready(Err(ActionError::Busy)));
        }
        if modal.root == -1 && modal.texts.is_empty() {
            self.phase = Phase::Click;
            self.arm_window(cx);
            return None;
        }
        if !passive_modal_closeable(snapshot, self.layout.root(), modal.root) {
            return Some(Poll::Ready(Err(foreign_modal_failure(
                modal.root,
                modal.texts,
            )
            .unwrap_or(ActionError::Busy))));
        }
        match cx.emit(InteractReq::CloseModal) {
            Ok(request) => {
                self.phase = Phase::ClosingPassiveModal {
                    request,
                    target_root: modal.root,
                };
                self.arm_window(cx);
                Some(Poll::Pending)
            }
            Err(ActionError::BudgetExhausted) => Some(Poll::Pending),
            Err(error) => Some(Poll::Ready(Err(error))),
        }
    }

    /// The timeout, quiet-lease or modal window that has run out, if any.
    fn timeout_failure(&self, cx: &ActionContext<'_>) -> Option<ActionError> {
        if cx.active_now() >= self.overall_deadline {
            return Some(failure("journal transaction timeout"));
        }
        if !self.lease.as_ref().is_some_and(QuietReadLease::live) {
            return Some(failure("journal quiet lease expired"));
        }
        if cx.evidence().tick >= self.deadline_tick {
            return Some(failure("journal modal timeout"));
        }
        None
    }

    fn step_closing_passive(
        &mut self,
        snapshot: api::snapshot::SnapshotView<'_>,
        modal: MainModal<'_>,
        request: u64,
        target_root: i32,
        cx: &mut ActionContext<'_>,
    ) -> Step {
        let Some(receipt) = cx.interaction_receipt(request) else {
            return Some(Poll::Pending);
        };
        if !receipt.accepted {
            return Some(Poll::Ready(Err(failure("path modal close refused"))));
        }
        if !modal.stamp.meets(receipt.evidence) || modal.stamp == receipt.evidence {
            return Some(Poll::Pending);
        }
        if close_guard_blocks(snapshot) {
            return Some(Poll::Ready(Err(ActionError::Busy)));
        }
        if target_root == modal.root {
            return Some(Poll::Pending);
        }
        self.after_target_closed(snapshot, modal, cx)
    }

    /// The allowed modal closed: the journal's own click follows once the main
    /// modal is clear, or the next allowed modal is closed.
    fn after_target_closed(
        &mut self,
        snapshot: api::snapshot::SnapshotView<'_>,
        modal: MainModal<'_>,
        cx: &mut ActionContext<'_>,
    ) -> Step {
        if modal.root == -1 && modal.texts.is_empty() {
            self.phase = Phase::Click;
            self.arm_window(cx);
            return None;
        }
        if passive_modal_closeable(snapshot, self.layout.root(), modal.root) {
            self.phase = Phase::ClosePassiveModal;
            self.arm_window(cx);
            return None;
        }
        Some(Poll::Ready(Err(foreign_modal_failure(
            modal.root,
            modal.texts,
        )
        .unwrap_or(ActionError::Busy))))
    }

    fn step_click(
        &mut self,
        snapshot: api::snapshot::SnapshotView<'_>,
        modal: MainModal<'_>,
        cx: &mut ActionContext<'_>,
    ) -> Step {
        if modal.root != -1
            || !modal.texts.is_empty()
            || snapshot
                .chat_modal()
                .is_none_or(|chat| chat.value.root != -1 || chat.value.continue_component_id >= 0)
        {
            return Some(Poll::Ready(Err(ActionError::Busy)));
        }
        match cx.emit(InteractReq::IfButton {
            component_id: self.component,
        }) {
            Ok(request) => {
                self.phase = Phase::Acquire { request };
                self.arm_window(cx);
            }
            Err(ActionError::BudgetExhausted) => {}
            Err(error) => return Some(Poll::Ready(Err(error))),
        }
        Some(Poll::Pending)
    }

    fn step_acquire(
        &mut self,
        snapshot: api::snapshot::SnapshotView<'_>,
        modal: MainModal<'_>,
        request: u64,
        cx: &mut ActionContext<'_>,
    ) -> Step {
        let Some(receipt) = cx.interaction_receipt(request) else {
            return Some(Poll::Pending);
        };
        if !receipt.accepted {
            return Some(Poll::Ready(Err(failure("journal click refused"))));
        }
        if !modal.stamp.meets(receipt.evidence) || modal.stamp == receipt.evidence {
            return Some(Poll::Pending);
        }
        if modal.root == -1 && modal.texts.is_empty() {
            return Some(Poll::Pending);
        }
        self.after_click(snapshot, modal, cx)
    }

    /// The journal page a click produced, once the modal the click opened is read.
    fn after_click(
        &mut self,
        snapshot: api::snapshot::SnapshotView<'_>,
        modal: MainModal<'_>,
        cx: &mut ActionContext<'_>,
    ) -> Step {
        if passive_modal_closeable(snapshot, self.layout.root(), modal.root) {
            self.phase = Phase::ClosePassiveModal;
            self.arm_window(cx);
            return None;
        }
        if modal.root != self.layout.root() {
            return Some(Poll::Ready(Err(foreign_modal_failure(
                modal.root,
                modal.texts,
            )
            .unwrap_or(failure("journal root changed")))));
        }
        let Some(page) = snapshot.journal_widgets(self.layout.root(), self.layout.title()) else {
            return Some(Poll::Pending);
        };
        if !title_matches(page.value.title, &self.title) {
            return Some(Poll::Ready(Err(failure("journal title changed"))));
        }
        self.enter_close_phase(snapshot, page.stamp, page.value.lines(), cx)
    }

    fn step_adopt(
        &mut self,
        snapshot: api::snapshot::SnapshotView<'_>,
        before: EvidenceStamp,
        cx: &mut ActionContext<'_>,
    ) -> Step {
        if chat_occupied(snapshot) {
            return Some(Poll::Ready(Err(failure(
                "journal ownership lost before close",
            ))));
        }
        let Some(page) = snapshot.journal_widgets(self.layout.root(), self.layout.title()) else {
            return Some(Poll::Ready(Err(failure(
                "journal ownership lost before close",
            ))));
        };
        if !strictly_later(page.stamp, before) || !title_matches(page.value.title, &self.title) {
            if !strictly_later(page.stamp, before) {
                return Some(Poll::Pending);
            }
            return Some(Poll::Ready(Err(failure(
                "journal ownership lost before close",
            ))));
        }
        self.enter_close_phase(snapshot, page.stamp, page.value.lines(), cx)
    }

    fn step_close(
        &mut self,
        snapshot: api::snapshot::SnapshotView<'_>,
        cx: &mut ActionContext<'_>,
    ) -> Step {
        if let Err(error) = self.ownership_intact(snapshot) {
            return Some(Poll::Ready(Err(error)));
        }
        match cx.emit(InteractReq::CloseModal) {
            Ok(request) => {
                self.phase = Phase::Closing { request };
                self.arm_window(cx);
            }
            Err(ActionError::BudgetExhausted) => {}
            Err(error) => return Some(Poll::Ready(Err(error))),
        }
        Some(Poll::Pending)
    }

    /// The captured page is still the journal this close was started for, and it
    /// is unchanged since the capture.
    fn ownership_intact(
        &self,
        snapshot: api::snapshot::SnapshotView<'_>,
    ) -> Result<(), ActionError> {
        let lost = || failure("journal ownership lost before close");
        if chat_occupied(snapshot) {
            return Err(lost());
        }
        let Some(page) = snapshot.journal_widgets(self.layout.root(), self.layout.title()) else {
            return Err(lost());
        };
        if !title_matches(page.value.title, &self.title) {
            return Err(lost());
        }
        let unchanged = self
            .layout
            .unchanged(snapshot, page.value.lines(), &self.lines)?;
        if unchanged {
            Ok(())
        } else {
            Err(lost())
        }
    }

    fn step_closing(
        &mut self,
        snapshot: api::snapshot::SnapshotView<'_>,
        modal: MainModal<'_>,
        request: u64,
        cx: &mut ActionContext<'_>,
    ) -> Step {
        let Some(receipt) = cx.interaction_receipt(request) else {
            return Some(Poll::Pending);
        };
        if !receipt.accepted {
            return Some(Poll::Ready(Err(failure("journal close refused"))));
        }
        if !modal.stamp.meets(receipt.evidence) || modal.stamp == receipt.evidence {
            return Some(Poll::Pending);
        }
        if chat_occupied(snapshot) {
            return Some(Poll::Ready(Err(failure(
                "journal ownership lost while closing",
            ))));
        }
        if modal.root == -1 && modal.texts.is_empty() {
            Some(Poll::Ready(Ok(self.finish_read(modal.stamp, cx))))
        } else if modal.root != self.layout.root() {
            Some(Poll::Ready(Err(failure(
                "journal ownership lost while closing",
            ))))
        } else {
            Some(Poll::Pending)
        }
    }

    /// Ends the quiet read and returns the closed journal's read.
    fn finish_read(&mut self, closed: EvidenceStamp, cx: &mut ActionContext<'_>) -> JournalRead {
        if let Some(lease) = self.lease.take() {
            cx.end_quiet_read(lease);
        }
        JournalRead {
            quest: self.quest.clone(),
            root: self.layout.root(),
            lines: Arc::clone(&self.lines),
            colour: Some(self.colour),
            acquired: self.acquired.expect("captured before close"),
            closed,
        }
    }

    /// Captures the page and enters the Close phase, the same as a click that
    /// observed the journal page.
    fn enter_close_phase<'a>(
        &mut self,
        snapshot: api::snapshot::SnapshotView<'_>,
        stamp: EvidenceStamp,
        page_lines: impl Iterator<Item = &'a str>,
        cx: &mut ActionContext<'_>,
    ) -> Step {
        self.lines = match self.layout.capture(snapshot, page_lines) {
            Ok(lines) => lines,
            Err(error) => return Some(Poll::Ready(Err(error))),
        };
        self.acquired = Some(stamp);
        self.phase = Phase::Close;
        self.arm_window(cx);
        None
    }
}
