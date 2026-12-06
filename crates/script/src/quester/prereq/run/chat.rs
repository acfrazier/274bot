//! One dialogue conversation a prerequisite drives: its owner, its pending page, and its reach retries.
use super::wait::{wait_log, TickWait};
use super::{NPC_STEP_TICKS, OP_TICKS, PAGE_TICKS, SEND_SLACK_TICKS, TALK_REACH_RETRIES};
use crate::native::{
    ActionContext, ActionError, ActionHandle, NativeActions, PrereqFailure, PrereqWaitName,
    TalkReachCause,
};
use crate::quester::families::dialogue::{
    Dialogue, DialogueArgs, DialogueOptions, DialogueSend, DialogueSendKind, DialogueTarget,
    LineRule,
};
use crate::quester::families::reach;
use api::prereq_steps::PrereqStep;
use api::WorldTile;
use std::sync::Arc;
use std::task::Poll;

/// A sent dialogue page whose acknowledgement the conversation still waits for.
pub(super) struct PendingPage {
    pub(super) send: DialogueSend,
    pub(super) wait: TickWait,
    pub(super) name: PrereqWaitName,
    pub(super) effect: bool,
    pub(super) terminal: bool,
    pub(super) effect_written: bool,
}

/// The two independent flags [`PendingPage::new`] branches on, bundled to keep
/// its parameter list within the positional-argument budget.
pub(super) struct PageFlags {
    pub(super) effect: bool,
    pub(super) terminal: bool,
}
impl PageFlags {
    pub(super) fn none() -> Self {
        Self {
            effect: false,
            terminal: false,
        }
    }
}
impl PendingPage {
    pub(super) fn new(
        send: DialogueSend,
        cx: &ActionContext<'_>,
        row: &PrereqStep,
        flags: PageFlags,
    ) -> Self {
        let name = if send.kind == DialogueSendKind::Talk {
            PrereqWaitName::W5
        } else if flags.terminal {
            PrereqWaitName::W4
        } else {
            PrereqWaitName::W3
        };
        let bound = if send.kind == DialogueSendKind::Talk {
            talk_allowance_ticks(row)
        } else {
            PAGE_TICKS + SEND_SLACK_TICKS
        };
        if send.kind == DialogueSendKind::Talk {
            talk_log(cx, row, "send", send.evidence.tick);
        }
        Self {
            send,
            wait: TickWait {
                since: send.evidence.tick,
                page: send.page,
                ..TickWait::new(cx, bound)
            }
            .started(name),
            name,
            effect: flags.effect,
            terminal: flags.terminal,
            effect_written: false,
        }
    }
}

/// The nearest NPC by server-tile distance, with its rendered tile, legacy
/// mixed distance scalar, and server path-head tile retained for diagnostics.
fn nearest_npc(cx: &ActionContext<'_>, id: i32) -> Option<(WorldTile, i32, WorldTile)> {
    let wanted = usize::try_from(id).ok()?;
    cx.snapshot()
        .npcs()?
        .value
        .iter()
        .filter(|npc| npc.r#type == Some(wanted))
        .min_by_key(|npc| reach::npc_distance(cx, npc))
        .map(|npc| (npc.tile, npc.distance, npc.network))
}

pub(super) fn talk_log(cx: &ActionContext<'_>, row: &PrereqStep, what: &str, tick: u64) {
    api::host_log!(
        api::hostlog::Category::NavEvent,
        api::hostlog::Level::Info,
        "prereq talk {what} npc_type={} tick={tick} from={:?} from_network={:?} npc(tile,distance,network)={:?}",
        row.target.npc,
        cx.snapshot()
            .local_player()
            .map(|player| player.value.player.actor.tile),
        cx.snapshot()
            .local_player()
            .map(|player| player.value.player.network),
        nearest_npc(cx, row.target.npc)
    );
}

fn talk_allowance_ticks(row: &PrereqStep) -> u16 {
    row.target
        .leash
        .saturating_add(NPC_STEP_TICKS)
        .saturating_add(OP_TICKS)
        .saturating_add(SEND_SLACK_TICKS)
}

pub(super) struct ChatDrive {
    pub(super) handle: Option<ActionHandle<Dialogue>>,
    pub(super) probe: bool,
    pub(super) branch: Option<usize>,
    pub(super) refusal: Option<usize>,
    pub(super) pending: Option<PendingPage>,
    pub(super) last_send: u64,
    pub(super) effect_seen: bool,
    pub(super) terminal_seen: bool,
    /// Failed reach attempts of this conversation: Talks the engine cancelled
    /// with "I can't reach that!", and failed re-approaches after a cancel.
    pub(super) reach_failures: u8,
    /// A failed attempt is retried only on a later observed tick.
    pub(super) retry_after: Option<u64>,
    /// Observed tick on which the current dialogue began.
    pub(super) attempt_since: u64,
}
pub(super) enum ChatDone {
    Close {
        missing: Option<u16>,
        witnessed: bool,
    },
    Drained {
        branch: Option<usize>,
        refusal: Option<usize>,
    },
}
impl ChatDrive {
    pub(super) fn unstarted(probe: bool) -> Self {
        Self {
            handle: None,
            probe,
            branch: None,
            refusal: None,
            pending: None,
            last_send: 0,
            effect_seen: false,
            terminal_seen: false,
            reach_failures: 0,
            retry_after: None,
            attempt_since: 0,
        }
    }
    pub(super) fn begin(
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        row: &PrereqStep,
        probe: bool,
    ) -> Result<Self, ActionError> {
        let mut drive = Self::unstarted(probe);
        drive.start(actions, cx, row)?;
        Ok(drive)
    }
    pub(super) fn start(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        row: &PrereqStep,
    ) -> Result<(), ActionError> {
        if !cx.may_begin_this_tick() {
            return Err(ActionError::BudgetExhausted);
        }
        let options = self.options(row);
        let target = self.target(cx, row)?;
        let handle = actions.begin::<Dialogue>(DialogueArgs { target, options }, cx)?;
        self.attempt_since = cx.evidence().tick;
        if let Some(send) = handle.inspect(Dialogue::last_send).flatten() {
            self.last_send = send.request_id;
            self.pending = Some(PendingPage::new(send, cx, row, PageFlags::none()));
        }
        self.handle = Some(handle);
        Ok(())
    }
    fn options(&self, row: &PrereqStep) -> DialogueOptions {
        if self.probe {
            return DialogueOptions::continue_only();
        }
        DialogueOptions {
            strict: true,
            first_page_allowance_ticks: Some(talk_allowance_ticks(row)),
            prefer: Arc::clone(&row.talk.prefer),
            line_rules: if row.talk.line_rules.is_empty() {
                DialogueOptions::default().line_rules
            } else {
                row.talk
                    .line_rules
                    .iter()
                    .map(|rule| LineRule {
                        when_line: Arc::clone(&rule.page),
                        choose: Arc::clone(&rule.choice),
                    })
                    .collect()
            },
            ..DialogueOptions::default()
        }
    }
    fn target(
        &self,
        cx: &ActionContext<'_>,
        row: &PrereqStep,
    ) -> Result<DialogueTarget, ActionError> {
        if self.probe {
            return Ok(DialogueTarget::Continuation);
        }
        let data = api::game_data::for_revision(cx.revision())
            .map_err(|_| ActionError::Unavailable("selected NPC facts are unavailable".into()))?;
        let name = data
            .npc_name(row.target.npc)
            .and_then(|npc| npc.display.as_deref())
            .ok_or_else(|| {
                ActionError::Unavailable("prerequisite NPC name is unavailable".into())
            })?;
        Ok(DialogueTarget::Npc {
            id: row.target.npc,
            name: Arc::from(name),
        })
    }
    /// The engine sent "I can't reach that!" and cleared the Talk
    /// (`Player.ts:1292-1295`). The wait ends at once as a reach failure: a
    /// cleared interaction never opens a page, so waiting longer cannot help.
    pub(super) fn talk_cancelled(
        &mut self,
        cx: &ActionContext<'_>,
        row: &PrereqStep,
    ) -> Poll<Result<ChatDone, PrereqFailure>> {
        let pending = self.pending.take().expect("a pending Talk was cancelled");
        let tick = cx.evidence().tick;
        wait_log(pending.name, pending.wait, tick, "unreachable");
        talk_log(cx, row, "cancelled", tick);
        self.reach_failed(cx, row, TalkReachCause::Cancelled, pending.wait.since)
    }
    /// One reach attempt failed: a cancelled Talk, or a re-approach that ended
    /// while the NPC was not ready to talk. A failed walk is not terminal
    /// until its bounded retries are spent (AGENTS.md): a new dialogue reads
    /// both tiles again on a later observed tick, within
    /// [`TALK_REACH_RETRIES`]. The last failure's detail is kept.
    pub(super) fn reach_failed(
        &mut self,
        cx: &ActionContext<'_>,
        row: &PrereqStep,
        cause: TalkReachCause,
        since: u64,
    ) -> Poll<Result<ChatDone, PrereqFailure>> {
        let tick = cx.evidence().tick;
        self.reach_failures += 1;
        if self.reach_failures > TALK_REACH_RETRIES {
            return Poll::Ready(Err(PrereqFailure::TalkUnreachable {
                attempts: self.reach_failures,
                since,
                at: tick,
                from: cx.snapshot().here().map(|here| here.value),
                npc: nearest_npc(cx, row.target.npc).map(|(_, _, network)| network),
                cause,
            }));
        }
        // Dropping the owner revokes the finished attempt's dialogue; the next
        // `start` approaches from the tiles observed on a later tick.
        self.handle = None;
        self.pending = None;
        self.retry_after = Some(tick);
        Poll::Pending
    }
}
