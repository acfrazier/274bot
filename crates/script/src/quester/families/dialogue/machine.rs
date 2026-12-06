//! Dialogue machine state and its native machine implementation.

use super::*;

pub struct Dialogue {
    pub(super) args: DialogueArgs,
    pub(super) phase: Phase,
    pub(super) surface: Surface,
    pub(super) main_ui: Option<api::game_data::DialogueUiIds>,
    pub(super) steps: u32,
    /// One bit per `prefer` entry whose answer was accepted; read only when `answer_once` is set.
    pub(super) answers_used: u32,
    /// The `prefer` entry and request id of the answer awaiting acknowledgement; stays unmarked
    /// until the receipt is accepted and the page advances.
    pub(super) pending_prefer: Option<(usize, u64)>,
    pub(super) due_tick: u64,
    pub(super) gap_inventory: Option<u64>,
    pub(super) gap_position: Option<api::WorldTile>,
    pub(super) gap_chat_mark: i32,
    pub(super) gap_rearms_left: u8,
    /// The last close-gap rearm tick, as a [`tick_stamp`].
    pub(super) gap_rearm_tick: Option<u32>,
    /// The first tick the bot was observed beside the NPC after the Talk click.
    pub(super) talk_arrival_tick: Option<u64>,
    /// The tick the NPC's first game message after the Talk click was observed.
    pub(super) talk_message_tick: Option<u64>,
    pub(super) ack_page: PageAcknowledgement,
    pub(super) npc_index: i32,
    pub(super) npc_action: Arc<str>,
    pub(super) deadline_ms: u64,
    /// Deadline for the current approach route, route assessment or first-page
    /// wait.
    pub(super) content_deadline_tick: u64,
    pub(super) walk_request_id: u64,
    /// Shared attempt accounting. `due_tick` holds its later-tick retry.
    pub(super) walk_recovery: crate::native::ReturnStallRecovery,
    /// Remaining routes to replan after the NPC wanders.
    pub(super) approach_replans_left: u16,
    /// Planned walking ticks plus slack from Talk request to adjacent stand.
    pub(super) talk_approach_budget_ticks: u32,
    /// An explicit refusal has started the one recovery approach.
    pub(super) refusal_recovery_active: bool,
    /// NPC tile that the current route was planned for. A route that ends
    /// short replans only when the NPC has since moved.
    pub(super) plan_npc: api::WorldTile,
    /// Target tile of the planned walk (a stand beside the NPC, or the NPC's
    /// tile for the router).
    pub(super) plan_tile: api::WorldTile,
    /// Arrival radius of the planned route.
    pub(super) plan_radius: u16,
    /// NPC tile from the newest snapshot that showed the NPC. While the NPC
    /// is missing from the snapshot, the approach holds this tile.
    pub(super) last_seen_tile: api::WorldTile,
    /// Compute-only route assessment awaited in `Phase::Plan`; 0 when none.
    pub(super) assess_request_id: u64,
    pub(super) talk_request_id: Option<u64>,
    pub(super) talk_baseline: Option<PageAcknowledgement>,
    pub(super) talk_chat_mark: Option<i32>,
    pub(super) chat_advanced: bool,
    pub(super) chat_page_owned: bool,
    pub(super) chat_advance_request_id: Option<u64>,
    /// Attack marks when the dialogue began; a differing mark reached the player afterwards.
    /// `None` keeps the earlier evidence rule.
    pub(super) attack_baseline: Option<api::snapshot::AttackMarks>,
    /// A fight was going on at begin or a poll (`fight_going`); a hit then counts as an attack
    /// without further evidence. A stale raised window with nothing attacking does not count.
    pub(super) fight_going: bool,
    pub(super) last_send: Option<DialogueSend>,
    /// The wait for the page of the current send; see [`Phase::awaits_page`].
    pub(super) modal_wait: Option<ModalWaitLease>,
    /// `(steps, gap_rearms_left)` when `modal_wait` was taken: each new send
    /// and each re-armed end gap takes a new lease, so each wait is short.
    pub(super) modal_wait_epoch: (u32, u8),
    /// The bound the lease reports: the phase's own deadline.
    pub(super) modal_wait_bound: WaitBound,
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
            gap_rearms_left: gap_rearm_budget(cx),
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
                api::snapshot::CombatWitness {
                    in_combat: local_in_combat(cx),
                    attacker: attacker_visible(cx, -1),
                },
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
            Phase::Open => self.resume_talk_after_hold(cx),
            Phase::Approach | Phase::Plan => self.resume_route_after_hold(cx, tick),
            _ => Ok(HoldResume::Kept("no request is in flight")),
        }
    }

    fn cancel(&mut self) {}
}
impl Dialogue {
    /// Re-issues a Talk-to that the hold dropped, unsent, or left unanswered with no page open.
    fn resume_talk_after_hold(
        &mut self,
        cx: &mut ActionContext<'_>,
    ) -> Result<HoldResume, ActionError> {
        let Some(request_id) = self.talk_request_id else {
            return Ok(HoldResume::Kept("no Talk-to is in flight"));
        };
        if observe(cx).is_some_and(|obs| obs.ready) {
            return Ok(HoldResume::Kept("the dialogue page is open"));
        }
        match cx.interaction_dispatch(request_id) {
            InteractionDispatch::Queued => Ok(HoldResume::Kept("the host still holds the Talk-to")),
            InteractionDispatch::Settled(receipt) if !receipt.accepted => {
                Ok(HoldResume::Kept("the host refused the Talk-to"))
            }
            InteractionDispatch::Unsent | InteractionDispatch::Settled(_) => {
                self.open(cx)?;
                Ok(HoldResume::Reissued("Talk-to"))
            }
        }
    }

    /// Re-starts the approach route when the hold lost its walk or ran its budget out.
    fn resume_route_after_hold(
        &mut self,
        cx: &mut ActionContext<'_>,
        tick: u64,
    ) -> Result<HoldResume, ActionError> {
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
                || (self.walk_request_id != 0 && cx.walk_receipt(self.walk_request_id).is_none()));
        if !(walk_lost || out_of_budget) {
            return Ok(HoldResume::Kept("the approach is still followed"));
        }
        self.start_route(cx, goal)?;
        Ok(HoldResume::Reissued("approach walk"))
    }
}

/// The observed-inventory re-arm budget of a gap: one per held unit, four extra for batched
/// rewards or server-driven movement, capped at `GAP_REARMS_MAX`.
fn gap_rearm_budget(cx: &ActionContext<'_>) -> u8 {
    let held = match cx.snapshot().inventory() {
        Some(inventory) => inventory.value.iter().fold(0u64, |count, item| {
            count.saturating_add(item.count.max(0) as u64)
        }),
        None => 0,
    };
    u8::try_from(held.saturating_add(4).min(u64::from(GAP_REARMS_MAX))).unwrap_or(GAP_REARMS_MAX)
}
