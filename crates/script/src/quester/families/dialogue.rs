//! Native chat and selected scroll/book continuation driver.

use super::reach;
use crate::dialogue_outcome::DialogueOutcome;
use crate::interact::InteractReq;
use crate::native::{
    ActionContext, ActionError, ActionHandle, HoldResume, InteractionDispatch, ModalWaitLease,
    NativeActions, NativeMachine, WaitDeadline,
};
use crate::reach_rules::{Approach, Serve, Target};
use api::snapshot::{chat_page_fingerprint, WidgetRoot, WidgetView};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;
use std::task::Poll;

/// Quiet ticks after the chat is observed closed before the conversation counts as over, unless
/// the step authors `gap_ticks`: the same `IfClose` also runs before a `p_delay` and a later page.
pub const DIALOG_GAP_TICKS: u64 = 1;
/// Ticks from the engine's `opnpc1` trigger to the first chat-page write, covering the largest
/// pre-page `p_delay` in the scanned handlers.
pub const DIALOGUE_PAGE_DELAY_TICKS: u64 = 3;
/// One more observed tick after the page's own cycle: the client's 5-packets-per-frame read can
/// still miss the page on the first poll.
pub const DIALOGUE_OBSERVE_TICKS: u64 = 1;
/// Observed ticks from the engine's trigger to the first-page deadline, where the trigger is the
/// later of the accepted click and arrival beside the NPC; an NPC-script message re-anchors it.
/// Before the host accepts the Talk-to, the open wait follows the dispatch lifecycle, not a tick
/// count.
pub const DIALOGUE_OPEN_TICKS: u64 = DIALOGUE_PAGE_DELAY_TICKS + DIALOGUE_OBSERVE_TICKS;
/// Slack ticks on an approach walk: one for the engine's input read and one for the next position
/// observation; walking is one tile per cycle (two when running).
pub(crate) const DIALOGUE_APPROACH_SLACK_TICKS: u32 = 2;
/// The progress-post sequence before a router-planned approach walk's first post; the ledger
/// numbers its posts from 0 and wraps before it reaches this value.
const NO_WALK_PROGRESS: u32 = u32::MAX;
pub const DRIVE_STEPS: u32 = 120;
/// The most close-gap rearms one dialogue grants: one per drive step.
const GAP_REARMS_MAX: u8 = 120;
const _: () = assert!(GAP_REARMS_MAX as u32 == DRIVE_STEPS);
/// Active-clock bound for Choice and Main-document acknowledgements. A
/// Continue's acknowledgement counts observed ticks ([`PAGE_ACK_TICKS`]).
pub const PAGE_ACK_MS: u64 = 3_000;
/// Observed ticks from a Continue request to the host's dispatch receipt; one tick covers a drain
/// that waits for the next observation.
const CONTINUE_DISPATCH_TICKS: u64 = 1;
/// The engine reads the Continue in the cycle after the receipt's tick and writes the next
/// `p_pausebutton` page in that same handler cycle.
const CONTINUE_ENGINE_TICKS: u64 = 1;
/// Cycles from the Continue to the next page when content pauses: the largest scanned `p_delay` is
/// 6 (`king_narnode.rs2:55`), resumed at `currentTick + 1 + n`.
const CONTINUE_PAGE_DELAY_TICKS: u64 = 6 + 1;
/// Observed ticks one page gets to be acknowledged from its first Continue: dispatch, the engine's
/// read cycle, the longest content delay, and one tick for the page's packets. A repeat keeps the
/// first press's bound, so a page that never changes still ends the wait.
pub const PAGE_ACK_TICKS: u64 = BUTTON_ECHO_TICKS + CONTINUE_PAGE_DELAY_TICKS;
/// Observed ticks from an interface-button press to an immediate content reply (no `p_delay`):
/// dispatch, the engine's read cycle, and one tick for the reply's packets.
pub(crate) const BUTTON_ECHO_TICKS: u64 =
    CONTINUE_DISPATCH_TICKS + CONTINUE_ENGINE_TICKS + DIALOGUE_OBSERVE_TICKS;
/// Ticks before acting on a same-root text change, whose later packets may still be arriving; a
/// Continue or a new root needs none.
pub const PAGE_SETTLE_TICKS: u64 = 1;
mod approach;
mod drive;
mod flow;
mod machine;
mod matching;
mod observe;
mod options;
mod page;
mod state;
mod talk;

pub(crate) use approach::*;
pub use machine::*;
pub(in crate::quester::families) use matching::*;
pub(crate) use observe::*;
pub use options::*;
pub use page::*;
pub(in crate::quester::families) use state::*;
pub(in crate::quester::families) use talk::*;

pub fn poll_dialogue(
    actions: &mut NativeActions,
    handle: &ActionHandle<Dialogue>,
    cx: &mut ActionContext<'_>,
) -> Poll<Result<DialogueOutcome, ActionError>> {
    actions.poll(handle, cx)
}
