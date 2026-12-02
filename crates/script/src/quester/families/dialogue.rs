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
/// Observed ticks to wait for the router's answer to one route assessment; a lost request uses
/// the shared three-attempt approach budget.
const DIALOGUE_ASSESS_TICKS: u64 = 8;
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

/// The native dialogue acknowledgement shared with the v1 adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageAcknowledgement {
    modal: i32,
    continue_visible: bool,
    fingerprint: u64,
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

/// `prefer` entries one conversation can remember when `answer_once` is set:
/// one bit per entry in the driver's fixed-size mask.
pub const ANSWER_ONCE_PREFER_MAX: usize = u32::BITS as usize;

#[derive(Clone)]
pub struct DialogueOptions {
    pub prefer: Arc<[Arc<str>]>,
    pub choose: Option<i32>,
    pub line_rules: Arc<[LineRule]>,
    pub strict: bool,
    /// Skip a `prefer` entry that already answered a page in this conversation; `line_rules` and
    /// `choose` are unaffected.
    pub answer_once: bool,
    /// Chat continue clicks only: a Main document or modal ends the driver
    /// without a click, so it is left to its owner.
    pub chat_only: bool,
    /// Authored end gap in quiet ticks after the chat closes; `None` uses
    /// [`DIALOG_GAP_TICKS`].
    pub gap_ticks: Option<u16>,
    /// A content row's first-page allowance in observed ticks after the accepted Talk; `None` keeps
    /// the generic deadline.
    pub first_page_allowance_ticks: Option<u16>,
    /// Let the engine approach a visible NPC when the live flood proves a
    /// route. Prerequisite recovery keeps its explicit approach walk.
    pub local_approach: bool,
}

impl Default for DialogueOptions {
    fn default() -> Self {
        static PREFER: std::sync::LazyLock<Arc<[Arc<str>]>> =
            std::sync::LazyLock::new(|| Arc::from([]));
        static RULES: std::sync::LazyLock<Arc<[LineRule]>> =
            std::sync::LazyLock::new(|| Arc::from([]));
        Self {
            prefer: Arc::clone(&PREFER),
            choose: None,
            line_rules: Arc::clone(&RULES),
            strict: false,
            answer_once: false,
            chat_only: false,
            gap_ticks: None,
            first_page_allowance_ticks: None,
            local_approach: false,
        }
    }
}

impl DialogueOptions {
    pub(crate) fn continue_only() -> Self {
        Self {
            strict: true,
            ..Self::default()
        }
    }

    /// Continue clicks on Chat pages only; a menu fails strict, and a Main modal ends the driver
    /// untouched.
    pub(crate) fn chat_continue_only() -> Self {
        Self {
            strict: true,
            chat_only: true,
            ..Self::default()
        }
    }

    /// Select the answer for one page; a selection names the `prefer` entry it used so the caller
    /// marks it only once the receipt is accepted and the page advances.
    fn select(&self, obs: &ChatObs<'_>, used: u32) -> Option<Selection> {
        if let Some(rule) = self.line_rules.iter().find(|rule| {
            obs.texts
                .iter()
                .any(|text| text_matches(text, &rule.when_line))
        }) {
            match matching_option(obs.options, &rule.choose, self.strict) {
                Ok(Some(index)) => return Some(Selection::option(index)),
                Err(()) => return None,
                Ok(None) if self.strict => return None,
                Ok(None) => {}
            }
        }
        if let Some(option) = self.choose {
            return (option > 0 && option as usize <= obs.options.len())
                .then(|| Selection::option_fixed(option));
        }
        if self.strict {
            for (index, fragment) in self.prefer.iter().enumerate() {
                if self.answer_once && prefer_used(used, index) {
                    continue;
                }
                match matching_option(obs.options, fragment, true) {
                    Ok(Some(option)) => {
                        return Some(Selection {
                            option: (option + 1) as i32,
                            prefer: self.answer_once.then_some(index),
                        })
                    }
                    Err(()) => return None,
                    Ok(None) => {}
                }
            }
            None
        } else {
            match self
                .prefer
                .iter()
                .enumerate()
                .find_map(|(index, fragment)| {
                    if self.answer_once && prefer_used(used, index) {
                        return None;
                    }
                    matching_option(obs.options, fragment, false)
                        .ok()
                        .flatten()
                        .map(|option| (index, option))
                }) {
                Some((index, option)) => Some(Selection {
                    option: (option + 1) as i32,
                    prefer: self.answer_once.then_some(index),
                }),
                None => Some(Selection::option_fixed(obs.options.len() as i32)),
            }
        }
    }
}

/// One chosen answer and the `prefer` entry that chose it, if any.
#[derive(Debug, Clone, Copy)]
struct Selection {
    option: i32,
    prefer: Option<usize>,
}

impl Selection {
    fn option(index: usize) -> Self {
        Self {
            option: (index + 1) as i32,
            prefer: None,
        }
    }

    fn option_fixed(option: i32) -> Self {
        Self {
            option,
            prefer: None,
        }
    }
}

/// Whether `prefer[index]` already answered a page in this conversation.
/// An index outside the mask width is never used; compilation rejects it.
fn prefer_used(used: u32, index: usize) -> bool {
    used & 1u32.checked_shl(index as u32).unwrap_or(0) != 0
}

#[derive(Clone)]
pub struct DialogueArgs {
    pub target: DialogueTarget,
    pub options: DialogueOptions,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Surface {
    Unselected,
    Chat,
    Main,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChatTransitionAck {
    Accepted,
    Pending,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Approach,
    /// Waiting for the router's route length before the walk starts, or for the
    /// tick on which a fresh plan follows a walk failure.
    Plan,
    Open,
    Drive,
    WaitContinueAck,
    WaitContinueTick,
    WaitChoiceAck,
    WaitChoiceTicks,
    WaitMainForwardAck,
    WaitMainForwardTick,
    WaitMainCloseAck,
    WaitMainCloseTick,
    WaitGap,
    Failed,
}

impl Phase {
    /// Wait for this dialogue's own send: the Talk's first or continuation page, a Continue or
    /// choice acknowledgement, a Main forward or close, or the end gap. The host holds auto-run
    /// meanwhile; the approach and an open page wait for none of these.
    fn awaits_page(self) -> bool {
        matches!(
            self,
            Phase::Open
                | Phase::WaitContinueAck
                | Phase::WaitChoiceAck
                | Phase::WaitMainForwardAck
                | Phase::WaitMainCloseAck
                | Phase::WaitGap
        )
    }
}

/// The deadline of the current page wait, as this machine checks it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WaitBound {
    /// The host has not accepted the Talk, so its page budget has not begun.
    AwaitingDispatch,
    /// Open, Continue acknowledgement and end-gap waits use observed ticks.
    Tick(u64),
    /// Choice and Main acknowledgements use the owner's active clock
    /// (`now >= self.deadline_ms`).
    ActiveMs(u64),
}

impl WaitBound {
    /// Bound in this machine's own clock (`ActiveMs` against `cx.active_now()`), so a paused
    /// machine's bound is not spent.
    fn deadline(self) -> WaitDeadline {
        match self {
            WaitBound::AwaitingDispatch => WaitDeadline::AwaitingDispatch,
            WaitBound::Tick(tick) => WaitDeadline::Tick(tick),
            WaitBound::ActiveMs(ms) => WaitDeadline::Active(std::time::Duration::from_millis(ms)),
        }
    }
}

pub struct Dialogue {
    args: DialogueArgs,
    phase: Phase,
    surface: Surface,
    main_ui: Option<api::game_data::DialogueUiIds>,
    steps: u32,
    /// One bit per `prefer` entry whose answer was accepted; read only when `answer_once` is set.
    answers_used: u32,
    /// The `prefer` entry and request id of the answer awaiting acknowledgement; stays unmarked
    /// until the receipt is accepted and the page advances.
    pending_prefer: Option<(usize, u64)>,
    due_tick: u64,
    gap_inventory: Option<u64>,
    gap_position: Option<api::WorldTile>,
    gap_chat_mark: i32,
    gap_rearms_left: u8,
    /// The last close-gap rearm tick, as a [`tick_stamp`].
    gap_rearm_tick: Option<u32>,
    /// The first tick the bot was observed beside the NPC after the Talk click.
    talk_arrival_tick: Option<u64>,
    /// The tick the NPC's first game message after the Talk click was observed.
    talk_message_tick: Option<u64>,
    ack_page: PageAcknowledgement,
    npc_index: i32,
    npc_action: Arc<str>,
    deadline_ms: u64,
    /// Deadline for the current approach route, route assessment or first-page
    /// wait.
    content_deadline_tick: u64,
    walk_request_id: u64,
    /// Shared attempt accounting. `due_tick` holds its later-tick retry.
    walk_recovery: crate::native::ReturnStallRecovery,
    /// Remaining routes to replan after the NPC wanders.
    approach_replans_left: u16,
    /// Planned walking ticks plus slack from Talk request to adjacent stand.
    talk_approach_budget_ticks: u32,
    /// An explicit refusal has started the one recovery approach.
    refusal_recovery_active: bool,
    /// NPC tile that the current route was planned for. A route that ends
    /// short replans only when the NPC has since moved.
    plan_npc: api::WorldTile,
    /// Target tile of the planned walk (a stand beside the NPC, or the NPC's
    /// tile for the router).
    plan_tile: api::WorldTile,
    /// Arrival radius of the planned route.
    plan_radius: u16,
    /// NPC tile from the newest snapshot that showed the NPC. While the NPC
    /// is missing from the snapshot, the approach holds this tile.
    last_seen_tile: api::WorldTile,
    /// Compute-only route assessment awaited in `Phase::Plan`; 0 when none.
    assess_request_id: u64,
    talk_request_id: Option<u64>,
    talk_baseline: Option<PageAcknowledgement>,
    talk_chat_mark: Option<i32>,
    chat_advanced: bool,
    chat_page_owned: bool,
    chat_advance_request_id: Option<u64>,
    /// Attack marks when the dialogue began; a differing mark reached the player afterwards.
    /// `None` keeps the earlier evidence rule.
    attack_baseline: Option<api::snapshot::AttackMarks>,
    /// A fight was going on at begin or a poll (`fight_going`); a hit then counts as an attack
    /// without further evidence. A stale raised window with nothing attacking does not count.
    fight_going: bool,
    last_send: Option<DialogueSend>,
    /// The wait for the page of the current send; see [`Phase::awaits_page`].
    modal_wait: Option<ModalWaitLease>,
    /// `(steps, gap_rearms_left)` when `modal_wait` was taken: each new send
    /// and each re-armed end gap takes a new lease, so each wait is short.
    modal_wait_epoch: (u32, u8),
    /// The bound the lease reports: the phase's own deadline.
    modal_wait_bound: WaitBound,
}
// Measured 520 B on Linux; keep under 528 B. The epoch mirrors the u8 counter (a u64 wasted 8 B),
// and `gap_rearms_left`/`gap_rearm_tick` are narrowed because they stay small.
const _: () = assert!(std::mem::size_of::<Dialogue>() <= 528);

impl NativeMachine for Dialogue {
    type Args = DialogueArgs;
    type Output = DialogueOutcome;

    fn begin(args: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        let approach_replans_left = match &args.target {
            DialogueTarget::Npc { id, .. } => npc_approach_replan_budget(cx, *id),
            DialogueTarget::Continuation => 0,
        };
        let mut dialogue = Self {
            args,
            phase: Phase::Open,
            main_ui: selected_dialogue_ui(cx),
            steps: 0,
            answers_used: 0,
            pending_prefer: None,
            due_tick: 0,
            gap_inventory: None,
            gap_position: None,
            gap_chat_mark: reach::last_chat_seq(cx),
            // Each held unit can be transferred once; four extra observed changes cover batched
            // rewards or server-driven movement.
            gap_rearms_left: u8::try_from(
                cx.snapshot()
                    .inventory()
                    .map_or(0, |inventory| {
                        inventory.value.iter().fold(0u64, |count, item| {
                            count.saturating_add(item.count.max(0) as u64)
                        })
                    })
                    .saturating_add(4)
                    .min(u64::from(GAP_REARMS_MAX)),
            )
            .unwrap_or(GAP_REARMS_MAX),
            gap_rearm_tick: None,
            talk_arrival_tick: None,
            talk_message_tick: None,
            ack_page: PageAcknowledgement::default(),
            npc_index: -1,
            npc_action: Arc::from("Talk-to"),
            deadline_ms: 0,
            content_deadline_tick: 0,
            walk_request_id: 0,
            walk_recovery: crate::native::ReturnStallRecovery::with_max_attempts(
                crate::native::QUEST_WALK_MAX_ATTEMPTS,
            ),
            approach_replans_left,
            talk_approach_budget_ticks: 0,
            refusal_recovery_active: false,
            plan_npc: api::WorldTile {
                x: 0,
                z: 0,
                level: 0,
            },
            plan_tile: api::WorldTile {
                x: 0,
                z: 0,
                level: 0,
            },
            plan_radius: 0,
            last_seen_tile: api::WorldTile {
                x: 0,
                z: 0,
                level: 0,
            },
            assess_request_id: 0,
            surface: Surface::Unselected,
            talk_request_id: None,
            talk_baseline: None,
            talk_chat_mark: None,
            chat_advanced: false,
            chat_page_owned: false,
            chat_advance_request_id: None,
            attack_baseline: local_attack_marks(cx),
            fight_going: api::snapshot::AttackMarks::fight_going(
                false,
                local_in_combat(cx),
                attacker_visible(cx, -1),
            ),
            last_send: None,
            modal_wait: None,
            modal_wait_epoch: (0, 0),
            modal_wait_bound: WaitBound::Tick(0),
        };
        dialogue.open(cx)?;
        dialogue.sync_modal_wait(cx)?;
        Ok(dialogue)
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        let result = self.poll_phase(cx);
        if result.is_pending() {
            if let Err(error) = self.sync_modal_wait(cx) {
                return Poll::Ready(Err(error));
            }
        }
        result
    }

    const RESUMES_AFTER_HOLD: bool = true;

    /// A guardian hold can drop the Talk-to unsent, replace it, or lose the walk; each is re-issued
    /// once while no page is open. An open page, a held request, a refusal and a followed walk are
    /// left to `poll`.
    fn after_hold(&mut self, cx: &mut ActionContext<'_>) -> Result<HoldResume, ActionError> {
        let tick = cx.evidence().tick;
        match self.phase {
            Phase::Open => {
                let Some(request_id) = self.talk_request_id else {
                    return Ok(HoldResume::Kept("no Talk-to is in flight"));
                };
                if observe(cx).is_some_and(|obs| obs.ready) {
                    return Ok(HoldResume::Kept("the dialogue page is open"));
                }
                match cx.interaction_dispatch(request_id) {
                    InteractionDispatch::Queued => {
                        Ok(HoldResume::Kept("the host still holds the Talk-to"))
                    }
                    InteractionDispatch::Settled(receipt) if !receipt.accepted => {
                        Ok(HoldResume::Kept("the host refused the Talk-to"))
                    }
                    InteractionDispatch::Unsent | InteractionDispatch::Settled(_) => {
                        self.open(cx)?;
                        Ok(HoldResume::Reissued("Talk-to"))
                    }
                }
            }
            Phase::Approach | Phase::Plan => {
                let goal = self
                    .npc_id()
                    .and_then(|id| nearest_talk(cx, id))
                    .map(|target| approach_goal(cx, &target, self.args.options.local_approach))
                    .unwrap_or_else(|| held_goal(cx, self.last_seen_tile));
                if goal.close {
                    return Ok(HoldResume::Kept("the NPC is already in reach"));
                }
                let walk_lost = self.walk_request_id != 0
                    && cx.walk_unsent(self.walk_request_id)
                    && cx.walk_receipt(self.walk_request_id).is_none();
                // The hold's observed ticks are spent against the route's
                // budget: a route that ran out in it was not slow.
                let out_of_budget = tick >= self.content_deadline_tick
                    && (self.phase == Phase::Plan
                        || (self.walk_request_id != 0
                            && cx.walk_receipt(self.walk_request_id).is_none()));
                if !(walk_lost || out_of_budget) {
                    return Ok(HoldResume::Kept("the approach is still followed"));
                }
                self.start_route(cx, goal)?;
                Ok(HoldResume::Reissued("approach walk"))
            }
            _ => Ok(HoldResume::Kept("no request is in flight")),
        }
    }

    fn cancel(&mut self) {}
}

impl Dialogue {
    /// Hold one modal-wait lease while a phase waits for a page; a new send takes a new lease, and
    /// completing or dropping the machine releases it.
    fn sync_modal_wait(&mut self, cx: &mut ActionContext<'_>) -> Result<(), ActionError> {
        let epoch = (self.steps, self.gap_rearms_left);
        if !self.phase.awaits_page() {
            self.modal_wait = None;
            return Ok(());
        }
        let bound = match self.phase {
            Phase::Open
                if self.talk_request_id.is_some_and(|request| {
                    matches!(
                        cx.interaction_dispatch(request),
                        InteractionDispatch::Queued | InteractionDispatch::Unsent
                    )
                }) =>
            {
                WaitBound::AwaitingDispatch
            }
            Phase::Open | Phase::WaitContinueAck => WaitBound::Tick(self.content_deadline_tick),
            Phase::WaitGap => WaitBound::Tick(self.due_tick),
            _ => WaitBound::ActiveMs(self.deadline_ms),
        };
        if self.modal_wait.is_none() || self.modal_wait_epoch != epoch {
            self.modal_wait = Some(cx.begin_modal_wait(bound.deadline())?);
            self.modal_wait_epoch = epoch;
            self.modal_wait_bound = bound;
        } else if self.modal_wait_bound != bound {
            if let Some(lease) = &self.modal_wait {
                cx.renew_modal_wait(lease, bound.deadline());
            }
            self.modal_wait_bound = bound;
        }
        Ok(())
    }

    fn poll_phase(
        &mut self,
        cx: &mut ActionContext<'_>,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        let now = cx.active_now().as_millis() as u64;
        if self.phase == Phase::Failed {
            return Poll::Ready(Ok(DialogueOutcome::Failed));
        }
        let Some(obs) = observe(cx) else {
            return Poll::Pending;
        };
        let Some(main) = observe_main(cx, self.main_ui) else {
            return Poll::Pending;
        };
        if !self.chat_page_owned && self.owned_chat_page(cx).is_some() {
            self.chat_page_owned = true;
        }
        let chat_active = obs.ready;
        let main_active = main.open();
        match self.surface {
            Surface::Main => {
                if chat_active {
                    // A level-up page can open on chat after our own Main close (Cook's hand-in);
                    // once the modal is observed closed, adopt it as a continuation and drain it.
                    let own_close = matches!(
                        self.phase,
                        Phase::WaitMainCloseAck | Phase::WaitMainCloseTick
                    );
                    if own_close && main.root == -1 {
                        let phase_before_drive = self.phase;
                        let result = self.drive(cx, &obs);
                        if self.phase != phase_before_drive {
                            self.surface = Surface::Chat;
                        }
                        return result;
                    } else {
                        return Poll::Ready(Ok(DialogueOutcome::Failed));
                    }
                } else {
                    return self.poll_main(cx, &main, now);
                }
            }
            Surface::Chat if main_active => {
                if !chat_active {
                    // A chat-only caller never adopts what the page opened.
                    if self.args.options.chat_only {
                        return Poll::Ready(Ok(DialogueOutcome::Completed));
                    }
                    // A selected document continues on Main; once our own accepted advance opened
                    // it, the conversation is over and the step's settle judges the modal.
                    let document = matches!(main.kind, MainKind::Scroll | MainKind::Book);
                    if document || self.chat_advance_request_id.is_some() {
                        match self.chat_transition_acknowledgement(cx) {
                            ChatTransitionAck::Accepted if document => {
                                let previous_phase = self.phase;
                                self.phase = Phase::Open;
                                let result = self.poll_main(cx, &main, now);
                                if self.phase == Phase::Open && result.is_pending() {
                                    self.phase = previous_phase;
                                } else {
                                    self.surface = Surface::Main;
                                }
                                return result;
                            }
                            ChatTransitionAck::Accepted => {
                                return Poll::Ready(Ok(DialogueOutcome::Completed));
                            }
                            ChatTransitionAck::Pending if obs.tick < self.content_deadline_tick => {
                                return Poll::Pending;
                            }
                            ChatTransitionAck::Pending | ChatTransitionAck::Failed => {}
                        }
                    }
                }
                return Poll::Ready(Ok(DialogueOutcome::Failed));
            }
            Surface::Chat => {}
            Surface::Unselected => {
                if chat_active && main_active {
                    return Poll::Ready(Ok(DialogueOutcome::Failed));
                }
                if main_active {
                    if matches!(&self.args.target, DialogueTarget::Continuation)
                        && !self.args.options.chat_only
                    {
                        self.surface = Surface::Main;
                        return self.poll_main(cx, &main, now);
                    }
                    return Poll::Ready(Ok(DialogueOutcome::Failed));
                }
                if chat_active {
                    self.surface = Surface::Chat;
                }
            }
        }
        // The hit window outlives a fight by 300 client cycles and an NPC that only faces the
        // player looks like an attacker; a closed chat counts as combat only with attacker
        // evidence and a hit after the dialogue began. A visible Continue is an active page.
        if self.combat_closed(cx, obs.ready, obs.in_combat, obs.attacker_evidence) {
            return Poll::Ready(Err(ActionError::CombatInterrupted));
        }
        match self.phase {
            Phase::Approach | Phase::Plan => {
                let seen = self
                    .npc_id()
                    .and_then(|id| nearest_talk(cx, id))
                    .map(|target| approach_goal(cx, &target, self.args.options.local_approach));
                // An NPC missing from a snapshot during an approach is transient (wandering, scene
                // edge); the route keeps its last seen tile, and a later snapshot reacquires it.
                let goal = match seen {
                    Some(goal) => {
                        self.last_seen_tile = goal.npc;
                        goal
                    }
                    None => held_goal(cx, self.last_seen_tile),
                };
                let terminal_walk = (self.walk_request_id != 0)
                    .then(|| cx.walk_receipt(self.walk_request_id).cloned())
                    .flatten()
                    .filter(|receipt| {
                        !crate::native::WalkRetryState::retryable_receipt(receipt)
                            && receipt.end != crate::native::WalkEnd::Arrived
                    });
                if let Some(receipt) = terminal_walk {
                    self.cancel_route(cx);
                    return Poll::Ready(Err(receipt
                        .into_arrival()
                        .expect_err("non-arrival walk receipt must return an error")));
                }
                if goal.close {
                    self.walk_recovery.reset();
                    std::task::ready!(crate::native::defer_budget(self.open(cx)))?;
                    self.cancel_route(cx);
                    return Poll::Pending;
                }
                self.poll_route(cx, obs.tick, goal)
            }
            Phase::Open => {
                if obs.ready {
                    self.talk_chat_mark = None;
                    self.refusal_recovery_active = false;
                    return self.drive(cx, &obs);
                }
                // NPC content can send a game message before its first chat page; keep waiting
                // unless the engine refuses reach or the host reports a typed approach end.
                let approach_end = self
                    .talk_request_id
                    .and_then(|id| cx.approach_end(id))
                    .map(|receipt| receipt.end);
                if approach_end.is_some()
                    || self
                        .talk_chat_mark
                        .is_some_and(|since| reach::saw_game_message(cx, since, reach::CANT_REACH))
                {
                    let refusal = move || match approach_end {
                        Some(end) => approach_end_error(end),
                        None => dialogue_refusal_error(),
                    };
                    let Some(npc_id) = self.npc_id() else {
                        self.cancel_talk_request(cx);
                        return Poll::Ready(Err(refusal()));
                    };
                    if self.refusal_recovery_active {
                        self.cancel_talk_request(cx);
                        return Poll::Ready(Err(refusal()));
                    }
                    let goal = nearest_talk(cx, npc_id)
                        .map(|target| approach_goal(cx, &target, self.args.options.local_approach));
                    let Some(goal) = goal else {
                        self.cancel_talk_request(cx);
                        return Poll::Ready(Err(refusal()));
                    };
                    // The recovery walk gets the same route length as any approach.
                    std::task::ready!(crate::native::defer_budget(self.start_route(cx, goal)))?;
                    self.cancel_talk_request(cx);
                    self.refusal_recovery_active = true;
                    self.walk_recovery.reset();
                    self.chat_advanced = false;
                    self.chat_page_owned = false;
                    self.chat_advance_request_id = None;
                    return Poll::Pending;
                }
                self.observe_talk_arrival(cx, obs.tick);
                self.observe_talk_message(cx, obs.tick);
                let deadline_inclusive = match self.update_talk_open_deadline(cx) {
                    // The host still holds the click, so the engine never saw it and the page
                    // budget does not run yet.
                    TalkDispatch::Queued => return Poll::Pending,
                    // A held tick, guardian hold or reset dropped it unsent; send it again.
                    TalkDispatch::Unsent => {
                        std::task::ready!(crate::native::defer_budget(self.open(cx)))?;
                        return Poll::Pending;
                    }
                    // The host took and did not send it; its receipt is settled, so no later
                    // acceptance can follow.
                    TalkDispatch::Refused(tick) => {
                        return Poll::Ready(Err(self.talk_refused_error(cx, tick)));
                    }
                    TalkDispatch::Accepted { deadline_inclusive } => deadline_inclusive,
                    TalkDispatch::NotRequested => false,
                };
                if obs.tick > self.content_deadline_tick
                    || (!deadline_inclusive && obs.tick == self.content_deadline_tick)
                {
                    static REASON: std::sync::LazyLock<Arc<str>> =
                        std::sync::LazyLock::new(|| Arc::from("expected dialogue did not open"));
                    return Poll::Ready(Err(ActionError::Failed(Arc::clone(&REASON))));
                }
                Poll::Pending
            }
            Phase::WaitContinueAck => {
                // A Continue is acknowledged by its own accepted receipt on a later tick, or by a
                // changed page; a server-reused chat root makes an identical next page rely on the
                // receipt. A repeat keeps the first press's bound, however many receipts arrive.
                let page_changed =
                    self.ack_page
                        .acknowledged(obs.modal, obs.r#continue, obs.page_fingerprint());
                if page_changed {
                    // The engine resumes the paused script in the ack cycle and writes the next
                    // page there; a Continue does not read text, so it is safe to press at once.
                    // A closed chat starts the end gap now.
                    self.phase = Phase::Drive;
                    return self.drive(cx, &obs);
                }
                if obs.ready
                    && obs.r#continue
                    && obs.tick <= self.content_deadline_tick
                    && self.continue_receipt_acknowledged(cx)
                {
                    return self.press_repeat(cx, &obs);
                }
                if obs.tick >= self.content_deadline_tick {
                    return Poll::Ready(Ok(DialogueOutcome::Failed));
                }
                Poll::Pending
            }
            Phase::WaitChoiceAck => {
                if self
                    .ack_page
                    .acknowledged(obs.modal, obs.r#continue, obs.page_fingerprint())
                {
                    // Mark the `prefer` entry only when the answer's own receipt was accepted and
                    // before `drive` selects the next page.
                    self.mark_answer_once(cx);
                    // A choice resumes the paused script in the ack cycle. A new chat root or a
                    // closed chat means drive now; a same-root text change waits one tick because
                    // option rows may still arrive.
                    if !obs.ready || obs.modal != self.ack_page.modal {
                        self.phase = Phase::Drive;
                        return self.drive(cx, &obs);
                    }
                    self.phase = Phase::WaitChoiceTicks;
                    self.due_tick = obs.tick.saturating_add(PAGE_SETTLE_TICKS);
                    return Poll::Pending;
                }
                if now >= self.deadline_ms {
                    return Poll::Ready(Ok(DialogueOutcome::Failed));
                }
                Poll::Pending
            }
            Phase::WaitContinueTick | Phase::WaitChoiceTicks => {
                if obs.tick >= self.due_tick {
                    self.drive(cx, &obs)
                } else {
                    Poll::Pending
                }
            }
            Phase::WaitGap => {
                if obs.ready {
                    self.drive(cx, &obs)
                } else {
                    let inventory = inventory_fingerprint(cx);
                    let position = cx.snapshot().here().map(|here| here.value);
                    let moved = position
                        .zip(self.gap_position)
                        .is_some_and(|(here, before)| here != before);
                    // Scripted `mes` arrives as game chat (`type_ == 0`, no username); a new one
                    // re-arms the gap on the same finite budget.
                    let chat_mark = reach::last_chat_seq(cx);
                    let chat_new =
                        cx.snapshot()
                            .chat_lines(self.gap_chat_mark)
                            .is_some_and(|lines| {
                                lines
                                    .value
                                    .iter()
                                    .any(|line| line.username.is_none() && line.type_ == 0)
                            });
                    let evidence_changed = inventory != self.gap_inventory || moved || chat_new;
                    if evidence_changed {
                        // Process every wake so later changes use the latest
                        // baseline, but charge only once per observed tick.
                        self.gap_inventory = inventory;
                        self.gap_position = position;
                        self.gap_chat_mark = chat_mark;
                        if self.gap_rearms_left > 0
                            && self.gap_rearm_tick != Some(tick_stamp(obs.tick))
                        {
                            self.gap_rearms_left -= 1;
                            self.gap_rearm_tick = Some(tick_stamp(obs.tick));
                            self.due_tick = obs.tick.saturating_add(self.gap_ticks());
                        }
                    }
                    if obs.tick >= self.due_tick {
                        let animation_active = cx
                            .snapshot()
                            .local_player()
                            .is_some_and(|player| player.value.player.actor.animation >= 0);
                        if animation_active && self.gap_rearms_left > 0 {
                            if self.gap_rearm_tick == Some(tick_stamp(obs.tick)) {
                                return Poll::Pending;
                            }
                            // Scripted work can close chat before its final page.
                            // Share the evidence-tick limit with changed evidence.
                            self.gap_rearms_left -= 1;
                            self.gap_rearm_tick = Some(tick_stamp(obs.tick));
                            self.due_tick = obs.tick.saturating_add(self.gap_ticks());
                            return Poll::Pending;
                        }
                        Poll::Ready(Ok(DialogueOutcome::Completed))
                    } else {
                        Poll::Pending
                    }
                }
            }
            Phase::Drive => self.drive(cx, &obs),
            Phase::WaitMainForwardAck
            | Phase::WaitMainForwardTick
            | Phase::WaitMainCloseAck
            | Phase::WaitMainCloseTick
            | Phase::Failed => Poll::Ready(Ok(DialogueOutcome::Failed)),
        }
    }
}

impl Dialogue {
    pub(crate) fn last_send(&self) -> Option<DialogueSend> {
        self.last_send
    }

    /// This dialogue's approach walk receipt, read before a poll because a failed machine drops its
    /// walk request.
    pub(crate) fn approach_walk(
        &self,
        cx: &ActionContext<'_>,
    ) -> Option<Option<crate::native::WalkEnd>> {
        (self.phase == Phase::Approach).then(|| {
            (self.walk_request_id != 0)
                .then(|| cx.walk_receipt(self.walk_request_id))
                .flatten()
                .map(|receipt| receipt.end.clone())
        })
    }

    /// Use the same visible-target and live-reach predicate as `open`.
    /// Callers must inspect it before a completed approach can retarget.
    pub(crate) fn target_ready(&self, cx: &ActionContext<'_>) -> bool {
        self.npc_id()
            .and_then(|id| nearest_talk(cx, id))
            .is_some_and(|target| {
                approach_goal(cx, &target, self.args.options.local_approach).close
            })
    }

    /// A visible target is outside the final two-tile server approach.
    /// Missing actors cannot prove movement; this check needs no reach flood.
    pub(crate) fn target_out_of_range(&self, cx: &ActionContext<'_>) -> bool {
        cx.snapshot().here().is_some_and(|here| {
            self.npc_id()
                .and_then(|id| nearest_talk(cx, id))
                .and_then(|target| {
                    api::query::npc_footprint_distance(
                        here.value,
                        target.npc.network,
                        target.npc.size,
                    )
                })
                .is_some_and(|distance| distance > 2)
        })
    }

    /// Quiet ticks this conversation waits after the chat closes, and after
    /// each re-arm signal.
    fn gap_ticks(&self) -> u64 {
        self.args
            .options
            .gap_ticks
            .map_or(DIALOG_GAP_TICKS, u64::from)
    }

    fn npc_id(&self) -> Option<i32> {
        match &self.args.target {
            DialogueTarget::Npc { id, .. } => Some(*id),
            DialogueTarget::Continuation => None,
        }
    }
    fn chat_transition_acknowledgement(&self, cx: &ActionContext<'_>) -> ChatTransitionAck {
        let Some(request_id) = self.chat_advance_request_id else {
            return if self.chat_page_owned {
                ChatTransitionAck::Accepted
            } else {
                ChatTransitionAck::Failed
            };
        };
        let Some(receipt) = cx.interaction_receipt(request_id) else {
            return ChatTransitionAck::Pending;
        };
        let evidence = cx.evidence();
        if !receipt.accepted || receipt.evidence.run != evidence.run {
            ChatTransitionAck::Failed
        } else if evidence.tick <= receipt.evidence.tick {
            ChatTransitionAck::Pending
        } else {
            ChatTransitionAck::Accepted
        }
    }

    /// Combat closed the chat: no page open, health-bar window raised, and attacker evidence after
    /// this dialogue began. A projectile counts alone; a hitmark, animation or spot animation needs
    /// an attacking actor or a fight going on. A closed chat with no new mark is content's own close.
    fn combat_closed(
        &mut self,
        cx: &ActionContext<'_>,
        page_open: bool,
        in_combat: bool,
        attacker_evidence: bool,
    ) -> bool {
        let attacker = attacker_evidence && attacker_visible(cx, self.npc_index);
        let landed = attack_after(cx, self.attack_baseline, self.fight_going, attacker);
        self.fight_going =
            api::snapshot::AttackMarks::fight_going(self.fight_going, in_combat, attacker);
        DialogueOutcome::combat_interrupted(page_open, in_combat, attacker_evidence && landed)
    }

    /// This driver's own Continue was accepted and a later observed tick arrived; an accept on the
    /// send tick is not yet proof that the next page is up.
    fn continue_receipt_acknowledged(&self, cx: &ActionContext<'_>) -> bool {
        let Some(request_id) = self.chat_advance_request_id else {
            return false;
        };
        let Some(receipt) = cx.interaction_receipt(request_id) else {
            return false;
        };
        let evidence = cx.evidence();
        receipt.accepted
            && receipt.evidence.run == evidence.run
            && evidence.tick
                >= receipt
                    .evidence
                    .tick
                    .saturating_add(CONTINUE_ENGINE_TICKS + DIALOGUE_OBSERVE_TICKS)
    }

    /// Mark the pending `prefer` entry only after the answer's own receipt is accepted; queueing
    /// the answer is not acceptance.
    fn mark_answer_once(&mut self, cx: &ActionContext<'_>) {
        let Some((index, request_id)) = self.pending_prefer.take() else {
            return;
        };
        let accepted = cx
            .interaction_receipt(request_id)
            .is_some_and(|receipt| receipt.accepted);
        if accepted {
            self.answers_used |= 1u32.checked_shl(index as u32).unwrap_or(0);
        }
    }
    fn cancel_talk_request(&mut self, cx: &mut ActionContext<'_>) {
        if let Some(request_id) = self.talk_request_id.take() {
            cx.cancel_request(request_id);
        }
        self.talk_baseline = None;
        self.talk_chat_mark = None;
    }

    /// Named terminal failure of an approach whose retries are spent; names the NPC and last seen
    /// tile when it is missing from the snapshot.
    fn approach_error(&self, cx: &ActionContext<'_>, why: WalkFailure) -> ActionError {
        let text = match why {
            WalkFailure::NoRoute(detail) => format!("no route to the NPC: {detail}"),
            WalkFailure::Ended(detail) => {
                format!("the walk ended before the NPC was in reach: {detail}")
            }
            WalkFailure::Late => format!(
                "the walk did not reach the NPC by observed tick {}",
                self.content_deadline_tick
            ),
            WalkFailure::NoAnswer => format!(
                "the router did not answer the route assessment by observed tick {}",
                self.content_deadline_tick
            ),
            WalkFailure::NpcKeepsMoving => "the NPC kept moving through every replan".to_owned(),
        };
        let text = match &self.args.target {
            DialogueTarget::Npc { id, name } if nearest_talk(cx, *id).is_none() => {
                let tile = self.last_seen_tile;
                format!(
                    "{text}; {name} is not in view, last seen at ({}, {}, level {})",
                    tile.x, tile.z, tile.level
                )
            }
            _ => text,
        };
        let reason = if self.refusal_recovery_active {
            format!("{DIALOGUE_REFUSAL}; recovery walk failed: {text}")
        } else {
            format!("dialogue approach failed: {text}")
        };
        ActionError::Failed(Arc::from(reason))
    }

    /// Cancel the walk and the route assessment, whichever is in flight.
    fn cancel_route(&mut self, cx: &mut ActionContext<'_>) {
        cx.cancel_request(self.walk_request_id);
        self.walk_request_id = 0;
        cx.cancel_request(self.assess_request_id);
        self.assess_request_id = 0;
    }

    /// Record a started walk. Its deadline counts observed ticks from the
    /// tick on which the walk was requested.
    fn begin_walk(&mut self, cx: &ActionContext<'_>, request_id: u64, budget_ticks: u32) {
        self.walk_request_id = request_id;
        self.phase = Phase::Approach;
        self.content_deadline_tick = cx.evidence().tick.saturating_add(u64::from(budget_ticks));
    }

    /// Start the goal's walk: the stand beside the NPC, or its tile for the router; the route
    /// length is the walk budget.
    fn start_route(
        &mut self,
        cx: &mut ActionContext<'_>,
        goal: ApproachGoal,
    ) -> Result<(), ActionError> {
        let request = reach::walk_request(goal.tile, goal.radius, None, cx.evidence());
        let previous = self.walk_request_id;
        match goal.route_steps {
            Some(steps) => {
                let request_id = cx.walk(request)?;
                self.begin_walk(
                    cx,
                    request_id,
                    steps.saturating_add(DIALOGUE_APPROACH_SLACK_TICKS),
                );
            }
            None => {
                self.assess_request_id = cx.assess_walk(request)?;
                self.walk_request_id = 0;
                self.phase = Phase::Plan;
                self.content_deadline_tick =
                    cx.evidence().tick.saturating_add(DIALOGUE_ASSESS_TICKS);
            }
        }
        if previous != 0 && previous != self.walk_request_id {
            cx.cancel_request(previous);
        }
        self.plan_npc = goal.npc;
        self.plan_tile = goal.tile;
        self.plan_radius = goal.radius;
        self.last_seen_tile = goal.npc;
        self.talk_arrival_tick = None;
        self.talk_message_tick = None;
        Ok(())
    }

    /// Follow the route. A refusal stops at once. A retryable failure gets a
    /// fresh plan from the observed position on a later tick.
    fn poll_route(
        &mut self,
        cx: &mut ActionContext<'_>,
        tick: u64,
        goal: ApproachGoal,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        if self.phase == Phase::Plan {
            return self.poll_plan(cx, tick, goal);
        }
        let receipt = (self.walk_request_id != 0)
            .then(|| cx.walk_receipt(self.walk_request_id).cloned())
            .flatten();
        if let Some(receipt) = receipt.as_ref() {
            if !crate::native::WalkRetryState::retryable_receipt(receipt)
                && receipt.end != crate::native::WalkEnd::Arrived
            {
                self.cancel_route(cx);
                return Poll::Ready(Err(receipt
                    .clone()
                    .into_arrival()
                    .expect_err("non-arrival walk receipt must return an error")));
            }
        }
        if receipt.is_none() && tick < self.content_deadline_tick {
            return Poll::Pending;
        }
        let why = receipt.as_ref().map_or(WalkFailure::Late, |receipt| {
            WalkFailure::Ended(
                receipt
                    .failure_detail()
                    .unwrap_or_else(|| Arc::from(format!("{:?}", receipt.end))),
            )
        });
        if goal.npc != self.plan_npc {
            if self.approach_replans_left == 0 {
                self.cancel_route(cx);
                return Poll::Ready(Err(self.approach_error(cx, WalkFailure::NpcKeepsMoving)));
            }
            std::task::ready!(crate::native::defer_budget(self.start_route(cx, goal)))?;
            self.approach_replans_left -= 1;
            self.walk_recovery.reset();
            return Poll::Pending;
        }
        self.walk_failed(cx, tick, why)
    }

    /// `Phase::Plan`: wait for the router's route length, then walk with it.
    /// Only the router's no-route refusal uses the bounded retry budget.
    fn poll_plan(
        &mut self,
        cx: &mut ActionContext<'_>,
        tick: u64,
        goal: ApproachGoal,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        if self.assess_request_id == 0 {
            if tick < self.due_tick {
                return Poll::Pending;
            }
            std::task::ready!(crate::native::defer_budget(self.start_route(cx, goal)))?;
            self.walk_recovery.action_submitted();
            return Poll::Pending;
        }
        let Some(receipt) = cx.assess_receipt(self.assess_request_id) else {
            if tick >= self.content_deadline_tick {
                return self.walk_failed(cx, tick, WalkFailure::NoAnswer);
            }
            return Poll::Pending;
        };
        if let Some(refusal) = &receipt.refusal {
            let detail = receipt
                .detail
                .clone()
                .unwrap_or_else(|| Arc::from(refusal.to_string()));
            if matches!(
                refusal,
                crate::native::WalkRefusal::NoRouteWithinBounds { .. }
            ) {
                return self.walk_failed(cx, tick, WalkFailure::NoRoute(detail));
            }
            self.cancel_route(cx);
            return Poll::Ready(Err(ActionError::Blocked(detail)));
        }
        let route_ticks = receipt.route_ticks;
        let request = reach::walk_request(self.plan_tile, self.plan_radius, None, cx.evidence());
        let request_id = std::task::ready!(crate::native::defer_budget(cx.walk(request)))?;
        cx.cancel_request(self.assess_request_id);
        self.assess_request_id = 0;
        self.begin_walk(
            cx,
            request_id,
            route_ticks.saturating_add(DIALOGUE_APPROACH_SLACK_TICKS),
        );
        Poll::Pending
    }

    /// A route failed with the NPC still or unseen. Spend a bounded fresh
    /// plan from the observed position, or report the last failure once spent.
    fn walk_failed(
        &mut self,
        cx: &mut ActionContext<'_>,
        tick: u64,
        why: WalkFailure,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        let walk_request_id = self.walk_request_id;
        let assess_request_id = self.assess_request_id;
        let attempt = self.walk_recovery.retry_attempt_number().saturating_sub(1);
        let retry = self.walk_recovery.observe_retryable(true);
        let result = if retry { "retry" } else { "exhausted" };
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "quester-dialogue-approach-{result} tick={tick} attempt={attempt}/{} remaining={} walk_request={walk_request_id} assess_request={assess_request_id} goal={:?} reason={why:?}",
            crate::native::QUEST_WALK_MAX_ATTEMPTS,
            crate::native::QUEST_WALK_MAX_ATTEMPTS.saturating_sub(attempt),
            self.plan_tile,
        );
        self.cancel_route(cx);
        if !retry {
            return Poll::Ready(Err(self.approach_error(cx, why)));
        }
        self.phase = Phase::Plan;
        self.due_tick = tick.saturating_add(1);
        Poll::Pending
    }

    fn observe_talk_arrival(&mut self, cx: &ActionContext<'_>, tick: u64) {
        if self.talk_arrival_tick.is_some() {
            return;
        }
        let Some(target) = self.npc_id().and_then(|id| nearest_talk(cx, id)) else {
            return;
        };
        if Target::npc(target.npc).operable(cx.snapshot()) {
            self.talk_arrival_tick = Some(tick);
        }
    }

    /// The NPC script's first game message after the click proves `opnpc1` ran and anchors the
    /// page wait, which follows by the content's own `p_delay`.
    fn observe_talk_message(&mut self, cx: &ActionContext<'_>, tick: u64) {
        if self.talk_message_tick.is_some() {
            return;
        }
        if self
            .talk_chat_mark
            .is_some_and(|since| reach::saw_game_message(cx, since, ""))
        {
            self.talk_message_tick = Some(tick);
        }
    }

    /// What the host did with the Talk-to, and the first-page deadline once accepted. Before
    /// acceptance the dispatch lifecycle settles the click; after it the deadline counts from the
    /// engine's trigger, which is the click's read cycle or the arrival cycle.
    fn update_talk_open_deadline(&mut self, cx: &ActionContext<'_>) -> TalkDispatch {
        let Some(request_id) = self.talk_request_id else {
            return TalkDispatch::NotRequested;
        };
        let receipt = match cx.interaction_dispatch(request_id) {
            InteractionDispatch::Queued => return TalkDispatch::Queued,
            InteractionDispatch::Unsent => return TalkDispatch::Unsent,
            InteractionDispatch::Settled(receipt) if !receipt.accepted => {
                return TalkDispatch::Refused(receipt.evidence.tick);
            }
            InteractionDispatch::Settled(receipt) => receipt,
        };
        let click_tick = receipt.evidence.tick;
        let mut deadline = click_tick.saturating_add(u64::from(self.talk_approach_budget_ticks));
        if let Some(arrival_tick) = self.talk_arrival_tick {
            deadline = click_tick
                .saturating_add(1)
                .max(arrival_tick)
                .saturating_add(DIALOGUE_OPEN_TICKS);
        }
        if let Some(message_tick) = self.talk_message_tick {
            deadline = message_tick.saturating_add(DIALOGUE_OPEN_TICKS);
        }
        let content_deadline = self
            .args
            .options
            .first_page_allowance_ticks
            .map(|ticks| click_tick.saturating_add(u64::from(ticks)));
        let deadline_inclusive = content_deadline.is_some_and(|content| content >= deadline);
        self.content_deadline_tick =
            content_deadline.map_or(deadline, |content| deadline.max(content));
        TalkDispatch::Accepted { deadline_inclusive }
    }

    /// The host refused the Talk-to and no page is open; the error names the request, NPC, refusal
    /// tick and last game message since the click.
    fn talk_refused_error(&self, cx: &ActionContext<'_>, tick: u64) -> ActionError {
        let name = match &self.args.target {
            DialogueTarget::Npc { name, .. } => name.as_ref(),
            DialogueTarget::Continuation => "",
        };
        let last = self
            .talk_chat_mark
            .and_then(|since| last_game_message(cx, since))
            .map_or_else(String::new, |text| format!("; last game message: {text}"));
        ActionError::Failed(Arc::from(format!(
            "expected dialogue did not open: {} {name}: the host refused it on observed tick {tick}{last}",
            self.npc_action
        )))
    }

    fn open(&mut self, cx: &mut ActionContext<'_>) -> Result<(), ActionError> {
        let chat = observe(cx);
        let main = observe_main(cx, self.main_ui);
        if let Some(obs) = chat.as_ref() {
            if obs.ready {
                // No Talk-to means this page belongs to an earlier action.
                // Adopt it only with authored answers, never the last-option fallback.
                if self.npc_id().is_some() {
                    self.args.options.strict = true;
                }
                if main.as_ref().is_some_and(MainObs::open) {
                    self.phase = Phase::Failed;
                } else {
                    self.surface = Surface::Chat;
                    self.phase = Phase::Drive;
                }
                return Ok(());
            }
        }
        if main.as_ref().is_some_and(MainObs::open) {
            if matches!(&self.args.target, DialogueTarget::Continuation) {
                self.surface = Surface::Main;
                self.phase = Phase::Drive;
            } else {
                self.phase = Phase::Failed;
            }
            return Ok(());
        }
        let mut talk_approach_budget_ticks = DIALOGUE_APPROACH_SLACK_TICKS;
        let npc_id = self.npc_id();
        if let Some(target) = npc_id.and_then(|id| nearest_talk(cx, id)) {
            let goal = approach_goal(cx, &target, self.args.options.local_approach);
            if !goal.close {
                return self.start_route(cx, goal);
            }
            self.npc_index = target.index;
            self.npc_action = Arc::from(target.action);
            // The engine's local approach uses the live route depth; without
            // a flood, direct dispatch remains limited to two tiles.
            talk_approach_budget_ticks = goal
                .route_steps
                .unwrap_or(0)
                .saturating_add(DIALOGUE_APPROACH_SLACK_TICKS);
        }
        let DialogueTarget::Npc { name, .. } = &self.args.target else {
            self.surface = Surface::Unselected;
            self.phase = Phase::Open;
            self.content_deadline_tick = cx.evidence().tick.saturating_add(DIALOGUE_OPEN_TICKS);
            return Ok(());
        };
        let talk_baseline = chat.as_ref().map(|obs| {
            PageAcknowledgement::capture(obs.modal, obs.r#continue, obs.page_fingerprint())
        });
        let talk_request_id = cx.emit(InteractReq::Npc {
            name: name.to_string(),
            action: self.npc_action.to_string(),
            index: (self.npc_index >= 0).then_some(self.npc_index),
        })?;
        // A successful Talk starts a new wait, including after a guardian
        // reissue. The poll installs its lease before the host dispatches it.
        self.modal_wait = None;
        self.talk_baseline = talk_baseline;
        self.talk_request_id = Some(talk_request_id);
        self.talk_chat_mark = Some(reach::last_chat_seq(cx));
        self.talk_approach_budget_ticks = talk_approach_budget_ticks;
        self.talk_arrival_tick = None;
        self.talk_message_tick = None;
        self.last_send = Some(DialogueSend {
            request_id: talk_request_id,
            evidence: cx.evidence(),
            page: talk_baseline.unwrap_or_default(),
            kind: DialogueSendKind::Talk,
        });
        self.surface = Surface::Chat;
        // No deadline yet: the page budget starts when the host accepts the
        // click (`update_talk_open_deadline`).
        self.phase = Phase::Open;
        Ok(())
    }

    /// The first page opened by this dialogue's accepted Talk request, borrowed from the current
    /// snapshot.
    pub fn owned_chat_page<'a>(&self, cx: &ActionContext<'a>) -> Option<OwnedChatPage<'a>> {
        if self.chat_advanced || !matches!(&self.args.target, DialogueTarget::Npc { .. }) {
            return None;
        }
        let request_id = self.talk_request_id?;
        let baseline = self.talk_baseline?;
        let receipt = cx.interaction_receipt(request_id)?;
        let evidence = cx.evidence();
        if !receipt.accepted
            || receipt.evidence.run != evidence.run
            || evidence.tick <= receipt.evidence.tick
        {
            return None;
        }
        let obs = observe(cx)?;
        if !obs.open
            || !obs.ready
            || !baseline.acknowledged(obs.modal, obs.r#continue, obs.page_fingerprint())
        {
            return None;
        }
        Some(OwnedChatPage {
            root: obs.modal,
            continue_component_id: obs.continue_component_id,
            texts: obs.texts,
            options: obs.options,
            fingerprint: obs.page_fingerprint(),
            tick: obs.tick,
        })
    }

    fn poll_main(
        &mut self,
        cx: &mut ActionContext<'_>,
        obs: &MainObs<'_>,
        now: u64,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        if self.combat_closed(cx, obs.open(), obs.in_combat, obs.attacker_evidence) {
            return Poll::Ready(Err(ActionError::CombatInterrupted));
        }
        match self.phase {
            Phase::Open => {
                if obs.open() {
                    self.drive_main(cx, obs, now)
                } else if now >= self.deadline_ms {
                    Poll::Ready(Ok(DialogueOutcome::Failed))
                } else {
                    Poll::Pending
                }
            }
            Phase::Drive => self.drive_main(cx, obs, now),
            Phase::WaitMainForwardAck => {
                if obs.root != self.ack_page.modal || obs.kind != MainKind::Book {
                    return Poll::Ready(Ok(DialogueOutcome::Failed));
                }
                let Some(forward_visible) = obs.book_forward_visible() else {
                    return Poll::Ready(Ok(DialogueOutcome::Failed));
                };
                if self
                    .ack_page
                    .acknowledged(obs.root, forward_visible, obs.page_fingerprint())
                {
                    self.phase = Phase::WaitMainForwardTick;
                    self.due_tick = obs.tick.saturating_add(PAGE_SETTLE_TICKS);
                    Poll::Pending
                } else if now >= self.deadline_ms {
                    Poll::Ready(Ok(DialogueOutcome::Failed))
                } else {
                    Poll::Pending
                }
            }
            Phase::WaitMainForwardTick => {
                if obs.root != self.ack_page.modal || obs.kind != MainKind::Book {
                    return Poll::Ready(Ok(DialogueOutcome::Failed));
                }
                if obs.tick >= self.due_tick {
                    self.drive_main(cx, obs, now)
                } else {
                    Poll::Pending
                }
            }
            Phase::WaitMainCloseAck => {
                if obs.root == -1
                    && self
                        .ack_page
                        .acknowledged(obs.root, false, obs.page_fingerprint())
                {
                    self.phase = Phase::WaitMainCloseTick;
                    self.due_tick = obs.tick.saturating_add(PAGE_SETTLE_TICKS);
                    Poll::Pending
                } else if obs.root != self.ack_page.modal || now >= self.deadline_ms {
                    Poll::Ready(Ok(DialogueOutcome::Failed))
                } else {
                    Poll::Pending
                }
            }
            Phase::WaitMainCloseTick => {
                if obs.root != -1 {
                    return Poll::Ready(Ok(DialogueOutcome::Failed));
                }
                if obs.tick >= self.due_tick {
                    Poll::Ready(Ok(DialogueOutcome::Completed))
                } else {
                    Poll::Pending
                }
            }
            Phase::Approach
            | Phase::Plan
            | Phase::WaitContinueAck
            | Phase::WaitContinueTick
            | Phase::WaitChoiceAck
            | Phase::WaitChoiceTicks
            | Phase::WaitGap
            | Phase::Failed => Poll::Ready(Ok(DialogueOutcome::Failed)),
        }
    }

    fn drive_main(
        &mut self,
        cx: &mut ActionContext<'_>,
        obs: &MainObs<'_>,
        now: u64,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        if !obs.open() || self.steps >= DRIVE_STEPS {
            return Poll::Ready(Ok(DialogueOutcome::Failed));
        }
        match obs.kind {
            MainKind::Scroll => {
                let ack_page =
                    PageAcknowledgement::capture(obs.root, false, obs.page_fingerprint());
                std::task::ready!(crate::native::defer_budget(
                    cx.emit(InteractReq::CloseModal)
                ))?;
                self.steps += 1;
                self.ack_page = ack_page;
                self.phase = Phase::WaitMainCloseAck;
                self.deadline_ms = now.saturating_add(PAGE_ACK_MS);
                Poll::Pending
            }
            MainKind::Book => {
                let Some(forward_visible) = obs.book_forward_visible() else {
                    return Poll::Ready(Ok(DialogueOutcome::Failed));
                };
                let Some(ids) = obs.ids else {
                    return Poll::Ready(Ok(DialogueOutcome::Failed));
                };
                let (component_id, phase) = if forward_visible {
                    let Some(widget) = obs.server_button(ids.book_forward) else {
                        return Poll::Ready(Ok(DialogueOutcome::Failed));
                    };
                    (widget.component_id, Phase::WaitMainForwardAck)
                } else {
                    let Some(widget) = obs.server_button(ids.book_close) else {
                        return Poll::Ready(Ok(DialogueOutcome::Failed));
                    };
                    (widget.component_id, Phase::WaitMainCloseAck)
                };
                let ack_page =
                    PageAcknowledgement::capture(obs.root, forward_visible, obs.page_fingerprint());
                std::task::ready!(crate::native::defer_budget(
                    cx.emit(InteractReq::IfButton { component_id })
                ))?;
                self.steps += 1;
                self.ack_page = ack_page;
                self.phase = phase;
                self.deadline_ms = now.saturating_add(PAGE_ACK_MS);
                Poll::Pending
            }
            MainKind::Closed | MainKind::Unsupported => Poll::Ready(Ok(DialogueOutcome::Failed)),
        }
    }

    fn drive(
        &mut self,
        cx: &mut ActionContext<'_>,
        obs: &ChatObs,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        if self.steps >= DRIVE_STEPS {
            return Poll::Ready(Ok(if obs.open {
                DialogueOutcome::Failed
            } else {
                DialogueOutcome::Completed
            }));
        }
        if !obs.ready {
            self.phase = Phase::WaitGap;
            self.gap_inventory = inventory_fingerprint(cx);
            self.gap_position = cx.snapshot().here().map(|here| here.value);
            self.gap_chat_mark = reach::last_chat_seq(cx);
            self.due_tick = obs.tick.saturating_add(self.gap_ticks());
            return Poll::Pending;
        }
        if obs.r#continue {
            let ack_page =
                PageAcknowledgement::capture(obs.modal, obs.r#continue, obs.page_fingerprint());
            let request_id = std::task::ready!(crate::native::defer_budget(
                cx.emit(InteractReq::ContinueDialog { component_id: None })
            ))?;
            self.steps += 1;
            self.content_deadline_tick = obs.tick.saturating_add(PAGE_ACK_TICKS);
            self.ack_page = ack_page;
            self.phase = Phase::WaitContinueAck;
            self.chat_advanced = true;
            self.chat_advance_request_id = Some(request_id);
            self.last_send = Some(DialogueSend {
                request_id,
                evidence: cx.evidence(),
                page: ack_page,
                kind: DialogueSendKind::Advance,
            });
            return Poll::Pending;
        }
        if !obs.options.is_empty() {
            let Some(selection) = self.args.options.select(obs, self.answers_used) else {
                if self.args.options.strict
                    && self.args.options.prefer.is_empty()
                    && self.args.options.choose.is_none()
                    && self.args.options.line_rules.is_empty()
                {
                    static REASON: std::sync::LazyLock<Arc<str>> = std::sync::LazyLock::new(|| {
                        Arc::from("dialogue menu requires an explicit answer rule")
                    });
                    return Poll::Ready(Err(ActionError::Failed(Arc::clone(&REASON))));
                }
                return Poll::Ready(Ok(DialogueOutcome::Failed));
            };
            let ack_page =
                PageAcknowledgement::capture(obs.modal, obs.r#continue, obs.page_fingerprint());
            let request_id =
                std::task::ready!(crate::native::defer_budget(cx.emit(InteractReq::Answer {
                    option: selection.option
                })))?;
            self.pending_prefer = selection.prefer.map(|index| (index, request_id));
            self.steps += 1;
            self.ack_page = ack_page;
            self.phase = Phase::WaitChoiceAck;
            self.deadline_ms = cx.active_now().as_millis() as u64 + PAGE_ACK_MS;
            self.content_deadline_tick = obs.tick.saturating_add(PAGE_ACK_TICKS);
            self.chat_advanced = true;
            self.chat_advance_request_id = Some(request_id);
            self.last_send = Some(DialogueSend {
                request_id,
                evidence: cx.evidence(),
                page: ack_page,
                kind: DialogueSendKind::Advance,
            });
            return Poll::Pending;
        }
        self.steps += 1;
        self.phase = Phase::WaitContinueTick;
        self.due_tick = obs.tick.saturating_add(PAGE_SETTLE_TICKS);
        Poll::Pending
    }

    /// Press the same page again because the previous press's receipt matured while the page did
    /// not change. The repeat keeps the first press's bound and is not another `DRIVE_STEPS` page;
    /// nothing changes until the host admits it.
    fn press_repeat(
        &mut self,
        cx: &mut ActionContext<'_>,
        obs: &ChatObs,
    ) -> Poll<Result<DialogueOutcome, ActionError>> {
        let ack_page =
            PageAcknowledgement::capture(obs.modal, obs.r#continue, obs.page_fingerprint());
        let request_id = std::task::ready!(crate::native::defer_budget(
            cx.emit(InteractReq::ContinueDialog { component_id: None })
        ))?;
        self.ack_page = ack_page;
        self.chat_advanced = true;
        self.chat_advance_request_id = Some(request_id);
        Poll::Pending
    }
}

/// What the host's dispatch lifecycle did with the open wait's Talk-to
/// ([`InteractionDispatch`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TalkDispatch {
    /// This dialogue sent no Talk-to (a continuation).
    NotRequested,
    /// The host still holds the click for a pass that may dispatch it.
    Queued,
    /// The host dropped the click without sending it.
    Unsent,
    /// The host took the click and refused it, on this observed tick.
    Refused(u64),
    /// The row allowance permits its last tick; the generic deadline keeps
    /// its existing expiry boundary when no row extends it.
    Accepted { deadline_inclusive: bool },
}

/// The text of the newest server game message newer than chat `since`.
fn last_game_message(cx: &ActionContext<'_>, since: i32) -> Option<String> {
    cx.snapshot().chat_lines(since).and_then(|lines| {
        lines
            .value
            .iter()
            .filter(|line| line.username.is_none() && line.type_ == 0)
            .max_by_key(|line| line.sequence)
            .map(|line| line.text.to_string())
    })
}

fn inventory_fingerprint(cx: &ActionContext<'_>) -> Option<u64> {
    cx.snapshot().inventory().map(|inventory| {
        let mut hash = DefaultHasher::new();
        for item in inventory.value {
            item.def.id.hash(&mut hash);
            item.slot.hash(&mut hash);
            item.count.hash(&mut hash);
        }
        hash.finish()
    })
}

#[derive(Debug, Clone, Copy)]
pub struct OwnedChatPage<'a> {
    pub root: i32,
    pub continue_component_id: i32,
    pub texts: &'a [String],
    pub options: &'a [api::snapshot::ChatOptionView],
    pub fingerprint: u64,
    pub tick: u64,
}

struct ChatObs<'a> {
    open: bool,
    ready: bool,
    r#continue: bool,
    continue_component_id: i32,
    modal: i32,
    tick: u64,
    options: &'a [api::snapshot::ChatOptionView],
    texts: &'a [String],
    in_combat: bool,
    attacker_evidence: bool,
}
// 56 B measured on 0cd550dfa (+8 B headroom): borrowed poll observations.
const _: () = assert!(std::mem::size_of::<ChatObs<'static>>() <= 64);

impl ChatObs<'_> {
    // A newer snapshot is not an acknowledgement; the page must change. Fingerprinting avoids
    // copying each page.
    fn page_fingerprint(&self) -> u64 {
        chat_page_fingerprint(
            self.texts,
            self.options
                .iter()
                .map(|option| (option.component_id, option.text.as_str())),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MainKind {
    Closed,
    Scroll,
    Book,
    Unsupported,
}

struct MainObs<'a> {
    root: i32,
    kind: MainKind,
    ids: Option<api::game_data::DialogueUiIds>,
    widgets: Option<&'a [WidgetView]>,
    texts: &'a [String],
    tick: u64,
    in_combat: bool,
    attacker_evidence: bool,
}
// 80 B measured on 0cd550dfa (+16 B headroom): borrowed Main-surface observations.
const _: () = assert!(std::mem::size_of::<MainObs<'static>>() <= 96);

impl MainObs<'_> {
    fn open(&self) -> bool {
        self.root != -1
    }

    fn component(&self, component_id: i32) -> Option<&WidgetView> {
        let mut matches = self.widgets?.iter().filter(|widget| {
            widget.root == WidgetRoot::Main
                && widget.root_component_id == self.root
                && widget.component_id == component_id
        });
        let component = matches.next()?;
        matches.next().is_none().then_some(component)
    }

    fn server_button(&self, component_id: i32) -> Option<&WidgetView> {
        self.component(component_id)
            .filter(|widget| !widget.hidden && widget.client_code <= 0)
    }

    fn book_forward_visible(&self) -> Option<bool> {
        let marker_id = self.ids?.book_forward_marker;
        self.component(marker_id).map(|marker| !marker.hidden)
    }

    fn page_fingerprint(&self) -> u64 {
        let mut hash = DefaultHasher::new();
        self.root.hash(&mut hash);
        self.texts.hash(&mut hash);
        if let Some(widgets) = self.widgets {
            for widget in widgets.iter().filter(|widget| {
                widget.root == WidgetRoot::Main && widget.root_component_id == self.root
            }) {
                widget.component_id.hash(&mut hash);
                widget.parent_id.hash(&mut hash);
                widget.type_.hash(&mut hash);
                widget.button_type.hash(&mut hash);
                widget.client_code.hash(&mut hash);
                widget.hidden.hash(&mut hash);
                widget.text.hash(&mut hash);
                widget.alternate_text.hash(&mut hash);
                widget.button_text.hash(&mut hash);
                widget.actions.hash(&mut hash);
            }
        }
        hash.finish()
    }
}

fn selected_dialogue_ui(cx: &ActionContext<'_>) -> Option<api::game_data::DialogueUiIds> {
    let data = api::game_data::for_revision(cx.revision()).ok()?;
    data.dialogue_ui().copied()
}

pub(super) fn chat_page_open(root: i32, continue_component_id: i32) -> bool {
    root != -1 || continue_component_id >= 0
}

/// Operation adoption covers dialogue chat and selected documents, not production menus.
pub(crate) fn page_open(cx: &ActionContext<'_>) -> bool {
    let snapshot = cx.snapshot();
    let production_menu = snapshot
        .make_products()
        .is_some_and(|products| !products.value.is_empty());
    (!production_menu
        && snapshot
            .chat_modal()
            .is_some_and(|chat| chat_page_open(chat.value.root, chat.value.continue_component_id)))
        || observe_main(cx, selected_dialogue_ui(cx))
            .is_some_and(|main| matches!(main.kind, MainKind::Scroll | MainKind::Book))
}

/// The attack marks of the local player (`api::snapshot::AttackMarks`).
fn local_attack_marks(cx: &ActionContext<'_>) -> Option<api::snapshot::AttackMarks> {
    cx.snapshot().local_attack_marks().map(|marks| marks.value)
}

/// Whether the local health-bar window is raised.
fn local_in_combat(cx: &ActionContext<'_>) -> bool {
    cx.snapshot()
        .in_combat()
        .is_some_and(|combat| combat.value.in_combat)
}

/// Whether an attack landed after `baseline` (`AttackMarks::attack_landed`), the one rule the
/// compat dialog shares; `fight_going` and `attacker` are its other facts.
pub(super) fn attack_after(
    cx: &ActionContext<'_>,
    baseline: Option<api::snapshot::AttackMarks>,
    fight_going: bool,
    attacker: bool,
) -> bool {
    api::snapshot::AttackMarks::attack_landed(
        baseline,
        local_attack_marks(cx),
        fight_going,
        attacker,
    )
}

/// The local player as the target that an attacker's `target` names.
fn local_target(cx: &ActionContext<'_>) -> Option<api::snapshot::ActorTargetView> {
    cx.snapshot()
        .local_player()
        .map(|player| api::snapshot::ActorTargetView {
            kind: api::snapshot::ActorKind::Player,
            index: player.value.player.index,
        })
}

/// What the attack rule reads from `npc`: `partner` is the index of the NPC
/// that this dialogue talks to, -1 for none.
pub(super) fn npc_actor(
    npc: &api::snapshot::NpcView,
    local: api::snapshot::ActorTargetView,
    partner: i32,
) -> api::snapshot::AttackActor {
    api::snapshot::AttackActor {
        targets_local_player: npc.target == Some(local),
        animation: npc.animation,
        distance: npc.distance,
        size: npc.size,
        partner: i32::try_from(npc.index).is_ok_and(|index| index == partner),
    }
}

/// Whether a visible NPC or other player attacks the local player
/// (`api::snapshot::AttackActor::attacks`). Allocation-free.
pub(super) fn attacker_visible(cx: &ActionContext<'_>, partner: i32) -> bool {
    let Some(local) = local_target(cx) else {
        return false;
    };
    let snapshot = cx.snapshot();
    snapshot.npcs().is_some_and(|npcs| {
        npcs.value
            .iter()
            .any(|npc| npc_actor(npc, local, partner).attacks())
    }) || snapshot.players().is_some_and(|players| {
        players.value.iter().any(|player| {
            player.index != local.index
                && api::snapshot::AttackActor {
                    targets_local_player: player.actor.target == Some(local),
                    animation: player.actor.animation,
                    distance: player.actor.distance,
                    size: 1,
                    partner: false,
                }
                .attacks()
        })
    })
}

/// An observed tick stored as 4 B for equality checks; 2^32 ticks is ~80 years at 600 ms.
fn tick_stamp(tick: u64) -> u32 {
    u32::try_from(tick).unwrap_or(u32::MAX)
}

fn combat_attacker_evidence(cx: &ActionContext<'_>) -> bool {
    let snapshot = cx.snapshot();
    // The slot-owned local target is only a face entity, not a hit source, and can be stale after
    // a teleport; it counts only while the actor it names is in the rebuilt scene.
    let slot_target = snapshot.in_combat().is_some_and(|combat| {
        combat.value.target.is_some_and(|target| match target.kind {
            api::snapshot::ActorKind::Npc => snapshot
                .npcs()
                .is_none_or(|npcs| npcs.value.iter().any(|npc| npc.index == target.index)),
            api::snapshot::ActorKind::Player => snapshot.players().is_none_or(|players| {
                players
                    .value
                    .iter()
                    .any(|player| player.index == target.index)
            }),
        })
    });
    let Some(local_index) = snapshot
        .local_player()
        .map(|player| player.value.player.index)
    else {
        return slot_target;
    };
    let local_target = api::snapshot::ActorTargetView {
        kind: api::snapshot::ActorKind::Player,
        index: local_index,
    };
    slot_target
        || snapshot.npcs().is_some_and(|npcs| {
            npcs.value
                .iter()
                .any(|npc| npc.target == Some(local_target))
        })
        || snapshot.players().is_some_and(|players| {
            players.value.iter().any(|player| {
                player.index != local_index && player.actor.target == Some(local_target)
            })
        })
}

fn observe<'a>(cx: &ActionContext<'a>) -> Option<ChatObs<'a>> {
    let chat = cx.snapshot.chat_modal()?;
    let modal = chat.value.root;
    let continue_component_id = chat.value.continue_component_id;
    let r#continue = continue_component_id >= 0;
    let open = modal != -1;
    Some(ChatObs {
        open,
        ready: chat_page_open(modal, continue_component_id),
        r#continue,
        continue_component_id,
        modal,
        tick: cx.evidence().tick,
        options: chat.value.options,
        texts: chat.value.texts,
        in_combat: cx
            .snapshot()
            .in_combat()
            .is_some_and(|combat| combat.value.in_combat),
        attacker_evidence: combat_attacker_evidence(cx),
    })
}

/// Whether `root` is a main document treated as a scroll in this revision; never guessed from
/// another revision.
pub(super) fn is_scroll_root(root: i32, ids: api::game_data::DialogueUiIds) -> bool {
    root == ids.scroll_root || root == ids.quest_scroll_root || ids.chapter_root == Some(root)
}

fn observe_main<'a>(
    cx: &ActionContext<'a>,
    selected_ui: Option<api::game_data::DialogueUiIds>,
) -> Option<MainObs<'a>> {
    let main = cx.snapshot.main_modal()?;
    let root = main.value.root;
    let ids = (root != -1).then_some(selected_ui).flatten();
    let kind = if root == -1 {
        MainKind::Closed
    } else if let Some(ids) = ids {
        if is_scroll_root(root, ids) {
            MainKind::Scroll
        } else if root == ids.book_root {
            MainKind::Book
        } else {
            MainKind::Unsupported
        }
    } else {
        MainKind::Unsupported
    };
    Some(MainObs {
        root,
        kind,
        ids,
        widgets: cx.snapshot.widgets().map(|widgets| widgets.value),
        texts: cx.snapshot.main_modal_texts()?.value,
        tick: cx.evidence().tick,
        in_combat: cx
            .snapshot()
            .in_combat()
            .is_some_and(|combat| combat.value.in_combat),
        attacker_evidence: combat_attacker_evidence(cx),
    })
}

struct TalkTarget<'a> {
    npc: &'a api::snapshot::NpcView,
    index: i32,
    action: &'a str,
    tile: api::WorldTile,
    distance: i32,
}

/// Number of non-home tiles in an NPC's configured wander square.
pub(crate) fn npc_approach_replan_budget(cx: &ActionContext<'_>, npc_id: i32) -> u16 {
    let Ok(data) = api::game_data::for_revision(cx.revision()) else {
        return 0;
    };
    let Some(npc) = data.npc_name(npc_id) else {
        return 0;
    };
    let range = u64::try_from(npc.wanderrange.max(0)).unwrap_or(u64::MAX);
    let side = range.saturating_mul(2).saturating_add(1);
    u16::try_from(side.saturating_mul(side).saturating_sub(1)).unwrap_or(u16::MAX)
}

/// Why an approach route ended without the bot in reach of the NPC.
#[derive(Debug)]
enum WalkFailure {
    /// The router found no route within its configured bounds.
    NoRoute(Arc<str>),
    /// The walk's own receipt ended the route.
    Ended(Arc<str>),
    /// The route's observed-tick budget ran out.
    Late,
    /// The router did not answer a route assessment in time.
    NoAnswer,
    /// Every replan was spent on a moving NPC.
    NpcKeepsMoving,
}

/// What one approach decision reads from the NPC and the live reach flood.
#[derive(Clone, Copy)]
struct ApproachGoal {
    /// The NPC's tile; a route replans when the NPC leaves it.
    npc: api::WorldTile,
    /// The walk's target and radius ([`Target::walk`]).
    tile: api::WorldTile,
    radius: u16,
    /// Route depth from the live flood, when it reaches the walk's target.
    route_steps: Option<u32>,
    /// Ready under the reach rule, or explicitly delegated to the server.
    close: bool,
}

impl ApproachGoal {
    /// The goal of a walk the reach capability asks for ([`Target::walk`]).
    fn walk(npc: api::WorldTile, approach: Approach) -> Self {
        Self {
            npc,
            tile: approach.request.target,
            radius: approach.request.radius,
            route_steps: approach.steps,
            close: false,
        }
    }
}

/// The approach goal while the NPC is missing: its last seen tile, or that tile at radius one when
/// already beside it.
fn held_goal(cx: &ActionContext<'_>, tile: api::WorldTile) -> ApproachGoal {
    let target = Target::npc_at(tile, 1);
    let serve = Serve::Stand {
        reachable: target.reachable(cx.snapshot()).unwrap_or(true),
    };
    let (walk, radius) = target
        .walk(cx.snapshot(), serve, cx.evidence())
        .map_or((tile, 1), |approach| {
            (approach.request.target, approach.request.radius)
        });
    ApproachGoal {
        npc: tile,
        tile: walk,
        radius,
        route_steps: None,
        close: false,
    }
}

/// The approach mode of the Talk-to operation of this NPC type, from the selected
/// content's `[apnpc…]` scripts.
fn talk_approach_mode(cx: &ActionContext<'_>, target: &TalkTarget<'_>) -> reach::ApproachMode {
    let Some(npc_type) = target.npc.r#type.and_then(|id| i32::try_from(id).ok()) else {
        return reach::ApproachMode::Never;
    };
    let Ok(data) = api::game_data::for_revision(cx.revision()) else {
        return reach::ApproachMode::Never;
    };
    data.npc_name(npc_type)
        .map_or(reach::ApproachMode::Never, |row| {
            row.approach_op(target.action)
        })
}

/// For an NPC whose Talk-to has an approach script (Charlie, Wormbrain), the engine runs it from
/// inside the approach range with line of sight, so the click goes out from there; otherwise the
/// ordinary goal applies.
fn approach_trigger_goal(
    cx: &ActionContext<'_>,
    target: &TalkTarget<'_>,
    reachable: bool,
) -> Option<ApproachGoal> {
    let mode = talk_approach_mode(cx, target);
    let serve = Serve::of(mode, reachable);
    if !matches!(serve, Serve::Range(_)) {
        return None;
    }
    match Target::npc(target.npc).walk(cx.snapshot(), serve, cx.evidence()) {
        None => Some(ApproachGoal {
            npc: target.tile,
            tile: target.tile,
            radius: 0,
            route_steps: Some(0),
            close: true,
        }),
        Some(approach) if approach.request.radius == 0 => {
            Some(ApproachGoal::walk(target.tile, approach))
        }
        Some(_) => None,
    }
}

fn approach_goal(
    cx: &ActionContext<'_>,
    target: &TalkTarget<'_>,
    local_approach: bool,
) -> ApproachGoal {
    let reachable = Target::npc(target.npc)
        .reachable(cx.snapshot())
        .unwrap_or(true);
    if let Some(goal) = approach_trigger_goal(cx, target, reachable) {
        return goal;
    }
    // Operate: click once the NPC is operable from where the player stands, and until then walk
    // to the stand beside it; the engine gives no safe early-click distance.
    let npc = Target::npc(target.npc);
    // Keep the runner's explicit server-owned approach policy; the shared capability decides
    // geometry.
    if local_approach && npc.reachable(cx.snapshot()) == Some(true) {
        return ApproachGoal {
            npc: target.tile,
            tile: target.tile,
            radius: 1,
            route_steps: npc.steps(cx.snapshot()),
            close: true,
        };
    }
    match npc.walk(cx.snapshot(), Serve::Stand { reachable }, cx.evidence()) {
        Some(approach) => ApproachGoal::walk(target.tile, approach),
        None => ApproachGoal {
            npc: target.tile,
            tile: target.tile,
            radius: 1,
            route_steps: npc.steps(cx.snapshot()),
            close: true,
        },
    }
}

const DIALOGUE_REFUSAL: &str = "server refused Talk-to: I can't reach that!";

fn dialogue_refusal_error() -> ActionError {
    static REASON: std::sync::LazyLock<Arc<str>> =
        std::sync::LazyLock::new(|| Arc::from(DIALOGUE_REFUSAL));
    ActionError::Failed(Arc::clone(&REASON))
}

/// The named failure of a Talk-to whose approach ended without the engine
/// operating the NPC ([`crate::native::ApproachEnd`]).
fn approach_end_error(end: crate::native::ApproachEnd) -> ActionError {
    use crate::native::ApproachEnd;
    let text = match end {
        ApproachEnd::Unreachable => {
            "Talk-to approach ended: no route reaches the NPC and no approach script can serve it"
                .to_owned()
        }
        ApproachEnd::Stalled { ticks } => format!(
            "Talk-to approach ended: the player did not move for {ticks} observed server ticks"
        ),
    };
    ActionError::Failed(Arc::from(text))
}

// Talk anchors constrain the player's initial approach only; same-type NPC
// instances remain fungible, as in the subsequent Dialogue target lookup.
pub(super) fn locally_reachable(cx: &ActionContext<'_>, wanted: i32) -> bool {
    nearest_talk(cx, wanted)
        .is_some_and(|target| Target::npc(target.npc).steps(cx.snapshot()).is_some())
}

fn nearest_talk<'a>(cx: &'a ActionContext<'_>, wanted: i32) -> Option<TalkTarget<'a>> {
    let npcs = cx.snapshot().npcs()?.value;
    npcs.iter()
        .filter_map(|npc| {
            if npc.r#type != Some(wanted as usize) {
                return None;
            }
            let action = npc
                .actions
                .iter()
                .flatten()
                .find(|action| action.len() >= 4 && action[..4].eq_ignore_ascii_case("talk"))?;
            Some(TalkTarget {
                npc,
                index: npc.index as i32,
                action,
                tile: npc.network,
                distance: reach::npc_distance(cx, npc),
            })
        })
        .min_by_key(|target| target.distance)
}

fn text_matches(text: &str, fragment: &str) -> bool {
    !text.is_empty()
        && (fragment.is_empty()
            || text
                .as_bytes()
                .windows(fragment.len())
                .any(|part| part.eq_ignore_ascii_case(fragment.as_bytes())))
}

fn matching_option(
    options: &[api::snapshot::ChatOptionView],
    fragment: &str,
    strict: bool,
) -> Result<Option<usize>, ()> {
    let mut matches = options
        .iter()
        .enumerate()
        .filter(|(_, option)| text_matches(&option.text, fragment));
    let first = matches.next().map(|(index, _)| index);
    if strict && matches.next().is_some() {
        Err(())
    } else {
        Ok(first)
    }
}

pub fn poll_dialogue(
    actions: &mut NativeActions,
    handle: &ActionHandle<Dialogue>,
    cx: &mut ActionContext<'_>,
) -> Poll<Result<DialogueOutcome, ActionError>> {
    actions.poll(handle, cx)
}
