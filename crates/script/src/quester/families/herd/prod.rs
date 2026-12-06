//! One Prod of a herd step: the directional operation on the pinned NPC and the observation of its
//! one-tile push.
use super::super::reach;
use super::geometry::{distance, PushOccupants};
use super::*;
use crate::interact::InteractReq;
use crate::native::{ActionContext, NativeMachine};
use crate::quester::npc_pin::NpcSighting;
use std::task::Poll;

pub(super) struct PushArgs {
    pub(super) plan: Arc<Config>,
    pub(super) pin: NpcSighting,
    pub(super) from: WorldTile,
    pub(super) push_tile: WorldTile,
    pub(super) goal_signal: bool,
    pub(super) moved_on_submit: bool,
}

/// Keep the native owner until the requested one-tile push or the goal signal.
/// The client exposes persistent speech text, not a fresh NPC SAY stamp.
pub(super) struct Push {
    pub(super) request: u64,
    pub(super) pin: NpcSighting,
    pub(super) from: WorldTile,
    pub(super) submitted: u64,
    pub(super) dispatch_tick: Option<u64>,
    pub(super) plan: Arc<Config>,
    pub(super) push_motion_seen: bool,
    pub(super) goal_signal: bool,
    pub(super) push_tile: WorldTile,
    /// Chat sequence at submit. A later refusal belongs to this Prod.
    pub(super) chat_since: i32,
    /// Last chat sequence already logged while this Prod is outstanding.
    pub(super) chat_seen: i32,
}

pub(super) enum PushOutcome {
    Moved,
    Still { push_tile: WorldTile, refused: bool },
}

impl NativeMachine for Push {
    type Args = PushArgs;
    type Output = PushOutcome;

    fn begin(args: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        let chat_since = reach::last_chat_seq(cx);
        let request = cx.emit(InteractReq::Npc {
            name: args.plan.name.to_string(),
            action: args.plan.op.to_string(),
            index: Some(args.pin.index() as i32),
        })?;
        let submitted = cx.evidence().tick;
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "herd-prod-submit tick={submitted} request={request} npc={} from={:?} player={:?} moved_on_submit={} script_tick={} goal_signal={}",
            args.pin.index(),
            args.from,
            cx.snapshot().local_player().map(|player| player.value.player.network),
            args.moved_on_submit,
            submitted + prod_script_lag(args.moved_on_submit),
            args.goal_signal,
        );
        cx.set_quester_npc_pin(args.pin.index());
        Ok(Self {
            request,
            pin: args.pin,
            from: args.from,
            submitted,
            dispatch_tick: None,
            plan: args.plan,
            push_motion_seen: false,
            goal_signal: args.goal_signal,
            push_tile: args.push_tile,
            chat_since,
            chat_seen: chat_since,
        })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<PushOutcome, ActionError>> {
        let now = cx.evidence().tick;
        if let Some(lines) = cx.snapshot().chat_lines(self.chat_seen) {
            for line in lines.value.iter() {
                api::host_log!(
                    api::hostlog::Category::NavTrace,
                    api::hostlog::Level::Debug,
                    "herd-prod-chat tick={now} request={} sequence={} type={} username={:?} text={:?}",
                    self.request,
                    line.sequence,
                    line.type_,
                    line.username,
                    line.text,
                );
                self.chat_seen = self.chat_seen.max(line.sequence);
            }
        }
        let Some(npcs) = cx.snapshot().npcs() else {
            return Poll::Pending;
        };
        let Some(npc) = npcs
            .value
            .iter()
            .find(|npc| npc.index == self.pin.index() && self.pin.admits(npc))
        else {
            return self.lost_pin(now);
        };
        self.pin.follow(npc);
        let tile = npc.network;
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "herd-prod-observe tick={now} request={} npc={} tile={tile:?} player={:?} overhead={:?} push={:?} occupants={:?}",
            self.request,
            self.pin.index(),
            cx.snapshot().local_player().map(|player| player.value.player.network),
            npc.overhead_text.as_deref(),
            self.push_tile,
            PushOccupants { snapshot: cx.snapshot(), tile: self.push_tile },
        );
        let dispatch_tick = std::task::ready!(self.dispatch_tick(cx))?;
        if let Some(outcome) = self.settled_outcome(cx, now, npc, dispatch_tick) {
            return outcome;
        }
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "herd-prod-complete tick={now} request={} dispatch_latency_ticks={} from={:?} to={:?}",
            self.request,
            dispatch_tick.saturating_sub(self.submitted),
            self.from,
            tile,
        );
        Poll::Ready(Ok(PushOutcome::Moved))
    }
}

impl Push {
    /// The pinned NPC is not observed: a goal Prod waits for its delayed content signal, and any
    /// other Prod reports the lost pin.
    fn lost_pin(&self, now: u64) -> Poll<Result<PushOutcome, ActionError>> {
        if self.goal_signal && now.saturating_sub(self.submitted) < GOAL_SIGNAL_TICKS {
            return Poll::Pending;
        }
        Poll::Ready(Err(ActionError::Failed(
            "herd pinned NPC was lost or changed".into(),
        )))
    }

    /// The tick the host dispatched this Prod, once its receipt is observed.
    fn dispatch_tick(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<u64, ActionError>> {
        if let Some(dispatch_tick) = self.dispatch_tick {
            return Poll::Ready(Ok(dispatch_tick));
        }
        let Some(receipt) = cx.interaction_receipt(self.request) else {
            return Poll::Pending;
        };
        if !receipt.accepted {
            return Poll::Ready(Err(ActionError::Failed(
                "herd operation dispatch rejected".into(),
            )));
        }
        let dispatch_tick = receipt.evidence.tick;
        self.dispatch_tick = Some(dispatch_tick);
        Poll::Ready(Ok(dispatch_tick))
    }

    /// The end of this Prod as the observed NPC shows it: a refusal, a timer return, or a bound on
    /// the motion. `None` when the Prod moved the NPC and completes.
    fn settled_outcome(
        &mut self,
        cx: &mut ActionContext<'_>,
        now: u64,
        npc: &api::snapshot::NpcView,
        dispatch_tick: u64,
    ) -> Option<Poll<Result<PushOutcome, ActionError>>> {
        let tile = npc.network;
        // The engine ended this interaction: the target was out of reach and
        // the player could not step (Player.ts:1290-1296). No script will run.
        if reach::saw_cant_reach(cx, self.chat_since) {
            api::host_log!(
                api::hostlog::Category::NavTrace,
                api::hostlog::Level::Debug,
                "herd-prod-refused tick={now} request={} npc={tile:?} player={:?}",
                self.request,
                cx.snapshot()
                    .local_player()
                    .map(|player| player.value.player.network),
            );
            return Some(Poll::Ready(Ok(PushOutcome::Still {
                push_tile: self.push_tile,
                refused: true,
            })));
        }
        if now > dispatch_tick {
            // Exact goalward motion, not persistent overhead text, proves a push.
            self.push_motion_seen |= tile == self.push_tile;
            let timer_return = !self.push_motion_seen
                && npc.overhead_text.as_deref() == Some(TIMER_SAY)
                && distance(&self.plan.boxes, tile)
                    .zip(distance(&self.plan.boxes, self.from))
                    .is_some_and(|(current, before)| current > before);
            if timer_return {
                api::host_log!(
                    api::hostlog::Category::NavTrace,
                    api::hostlog::Level::Debug,
                    "herd-prod-timer-return tick={now} request={} from={:?} to={tile:?}",
                    self.request,
                    self.from,
                );
                return Some(Poll::Ready(Ok(PushOutcome::Still {
                    push_tile: self.push_tile,
                    refused: false,
                })));
            }
        }
        if self.goal_signal || !self.push_motion_seen {
            let bound = if self.goal_signal {
                GOAL_SIGNAL_TICKS
            } else {
                PROD_MOTION_TICKS
            };
            if now.saturating_sub(self.submitted) >= bound {
                return Some(Poll::Ready(Ok(PushOutcome::Still {
                    push_tile: self.push_tile,
                    refused: false,
                })));
            }
            return Some(Poll::Pending);
        }
        None
    }
}
