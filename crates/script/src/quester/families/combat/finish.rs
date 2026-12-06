//! The configured post-kill transformation dialogue: pins the transformed NPC and drives its
//! continuation.
use super::super::super::compile::{StepContext, StepOutcome, StepRun};
use super::super::dialogue::{chat_page_open, DialogueArgs, DialogueTarget};
use super::super::resolve_npc;
use super::super::{compile_dialogue_options, DialogueOptionsDocument};
use super::args::FinishArgs;
use super::*;
use crate::combat::Target;
use crate::dialogue_outcome::DialogueOutcome;
use std::task::Poll;

pub(super) fn compile_finish(
    args: FinishArgs,
    target: &Target,
    cx: &CompileContext<'_>,
) -> Result<FinishConfig, CompileError> {
    if args.max_ticks == 0 {
        return Err(CompileError::code("invalid-combat-finish-budget"));
    }
    let Target::Npc { types, .. } = target else {
        return Err(CompileError::code("invalid-combat-finish-target"));
    };
    let npc_type = resolve_npc(cx, &args.npc)?;
    if types.contains(&npc_type) {
        return Err(CompileError::code("invalid-combat-finish-target"));
    }
    let npc_name = cx
        .selected
        .npc_by_config(&args.npc)
        .and_then(|row| row.display.as_deref())
        .ok_or_else(|| CompileError::code("unresolved-npc"))?;
    let options = compile_dialogue_options(DialogueOptionsDocument {
        prefer: args.prefer,
        choose: args.choose,
        line_rules: args.line_rules,
        strict: args.strict,
        answer_once: args.answer_once,
        gap_ticks: None,
    })?;
    Ok(FinishConfig {
        npc_type,
        npc_name: Arc::from(npc_name),
        original_npc_types: Arc::clone(types),
        options,
        max_ticks: args.max_ticks,
    })
}

/// Whether `npc_type` is one of the target's pre-transform NPC types.
fn is_original_npc(finish: &FinishConfig, npc_type: Option<usize>) -> bool {
    npc_type
        .and_then(|npc_type| i32::try_from(npc_type).ok())
        .is_some_and(|npc_type| finish.original_npc_types.contains(&npc_type))
}

/// Pins or clears the finish's NPC slot from the current combat target. Returns the slot the
/// finish follows, or `None` when this observation cannot start the dialogue.
fn pin_finish_target(
    pinned: &mut Option<usize>,
    finish: &FinishConfig,
    combat: api::snapshot::CombatView,
    npcs: &[api::snapshot::NpcView],
) -> Option<usize> {
    let Some(target) = combat.target else {
        return *pinned;
    };
    if target.kind != api::snapshot::ActorKind::Npc {
        *pinned = None;
        return None;
    }
    let original = is_original_npc(
        finish,
        npcs.iter()
            .find(|npc| npc.index == target.index)
            .and_then(|npc| npc.r#type),
    );
    if combat.in_combat && original {
        *pinned = Some(target.index);
        return None;
    }
    if *pinned != Some(target.index) {
        *pinned = None;
        return None;
    }
    *pinned
}

impl CombatRun {
    /// Pin only the current local combat target, then follow that NPC slot
    /// through its transform. An unrelated NPC with the finish type cannot
    /// start the dialogue.
    pub(super) fn observe_finish_transform(&mut self, cx: &StepContext<'_, '_>) -> bool {
        let Some(finish) = self.finish.as_ref() else {
            return false;
        };
        let snapshot = cx.tick.cx.snapshot();
        let (Some(npcs), Some(combat)) = (snapshot.npcs(), snapshot.in_combat()) else {
            return false;
        };
        let Some(index) = pin_finish_target(
            &mut self.finish_target_index,
            finish,
            combat.value,
            npcs.value,
        ) else {
            return false;
        };
        let finish_type = usize::try_from(finish.npc_type).ok();
        npcs.value
            .iter()
            .any(|npc| npc.index == index && npc.r#type == finish_type)
    }

    pub(super) fn enter_finish_wait(&mut self, tick: u64) {
        self.phase = Phase::FinishWait;
        self.finish_ticks_elapsed = 0;
        self.finish_last_tick = Some(tick);
        self.last_report = None;
        self.last_outcome = None;
    }

    pub(super) fn spend_finish_tick_budget(&mut self, tick: u64) -> bool {
        let elapsed = match self.finish_last_tick {
            Some(last_tick) => {
                self.finish_last_tick = Some(last_tick.max(tick));
                tick.saturating_sub(last_tick)
            }
            None => {
                self.finish_last_tick = Some(tick);
                0
            }
        };
        self.finish_ticks_elapsed = self.finish_ticks_elapsed.saturating_add(elapsed);
        self.finish
            .as_ref()
            .is_some_and(|finish| self.finish_ticks_elapsed <= u64::from(finish.max_ticks))
    }

    pub(super) fn wait_for_finish_dialogue(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        let ready_and_quiet = {
            let snapshot = cx.tick.cx.snapshot();
            let chat_ready = snapshot.chat_modal().is_some_and(|chat| {
                chat_page_open(chat.value.root, chat.value.continue_component_id)
            });
            let combat_ended = snapshot
                .in_combat()
                .is_some_and(|combat| !combat.value.in_combat);
            chat_ready && combat_ended
        };
        if !ready_and_quiet {
            return Poll::Pending;
        }
        let Some(finish) = self.finish.as_ref() else {
            return Poll::Ready(Err(ActionError::Blocked(Arc::clone(&COMBAT_FINISH_FAILED))));
        };
        let handle = cx.tick.actions.begin::<Dialogue>(
            DialogueArgs {
                target: DialogueTarget::Continuation,
                options: finish.options.clone(),
            },
            &mut cx.tick.cx,
        );
        match handle {
            Ok(handle) => {
                self.phase = Phase::FinishDialogue;
                self.action = Some(Action::Dialogue(handle));
                // The finish page is already up: drive it now (TICK-FIX #14,
                // C-DIALOGUE-ADOPT). The reentry is in FinishDialogue, so it
                // polls the Dialogue and cannot begin another.
                if cx.tick.cx.may_continue_this_tick() {
                    return self.poll(cx);
                }
                Poll::Pending
            }
            Err(error) => Poll::Ready(Err(error)),
        }
    }

    pub(super) fn finish_completed(
        &mut self,
        cx: &StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        self.action = None;
        let (Some(finish), Some(npc_index)) = (self.finish.as_ref(), self.finish_target_index)
        else {
            return Poll::Ready(Err(ActionError::Blocked(Arc::clone(&COMBAT_FINISH_FAILED))));
        };
        Poll::Ready(Ok(StepOutcome {
            progress: None,
            evidence: cx.tick.cx.evidence(),
            receipt: Some(Arc::new(FinishReceipt {
                npc_type: finish.npc_type,
                npc_name: Arc::clone(&finish.npc_name),
                npc_index,
            })),
        }))
    }

    /// Completes the finish step from a dialogue that ended in a failure or a success.
    pub(super) fn settle_dialogue(
        &mut self,
        outcome: DialogueOutcome,
        cx: &StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        match outcome {
            DialogueOutcome::Completed => self.finish_completed(cx),
            DialogueOutcome::Failed => {
                self.action = None;
                Poll::Ready(Err(ActionError::Blocked(Arc::clone(&COMBAT_FINISH_FAILED))))
            }
        }
    }
}
