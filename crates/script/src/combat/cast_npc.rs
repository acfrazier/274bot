//! One selected content spell cast on one snapshot-identified NPC.
use std::sync::Arc;
use std::task::Poll;

use api::game_data::{SelectedGameData, SpellFact};
use api::snapshot::{NpcView, SnapshotView};

use crate::combat::CastNpcRequest;
use crate::combat::{frame::Frame, style::magic};
use crate::interact::InteractReq;
use crate::native::{ActionContext, ActionError, NativeMachine};

#[derive(Debug, Clone, Copy)]
struct AwaitingCast {
    request_id: u64,
    sent_tick: u64,
    sent_sequence: u64,
    chat_since: i32,
    rune_baseline: Option<(i32, i32)>,
    spot_animation_stamp: i32,
}

#[derive(Debug, Clone, Copy)]
enum Phase {
    Dispatch,
    Await(AwaitingCast),
}

/// Cast one selected spell on the NPC index provided by the compatibility API.
pub struct CastNpc {
    selected: Arc<SelectedGameData>,
    spell_index: usize,
    component_id: i32,
    npc_index: i32,
    npc_type: i32,
    npc_name: Option<String>,
    phase: Phase,
}

impl CastNpc {
    fn spell(&self) -> &SpellFact {
        &self.selected.spells()[self.spell_index]
    }

    fn target<'a>(&self, frame: &'a Frame<'_>) -> Option<&'a NpcView> {
        let index = usize::try_from(self.npc_index).ok()?;
        frame
            .npcs
            .iter()
            .find(|npc| npc.index == index && self.is_identity(npc))
    }

    /// Whether `npc` is the NPC this cast began on: the same type and name.
    fn is_identity(&self, npc: &NpcView) -> bool {
        npc.r#type.and_then(|id| i32::try_from(id).ok()) == Some(self.npc_type)
            && npc.name == self.npc_name
    }

    fn timed_out(sent_tick: u64, cx: &ActionContext<'_>) -> bool {
        cx.evidence().tick.saturating_sub(sent_tick) >= u64::from(magic::CAST_TICKS)
    }

    fn dispatch(
        &mut self,
        cx: &mut ActionContext<'_>,
        snapshot: SnapshotView<'_>,
        frame: &Frame<'_>,
        npc: Option<&NpcView>,
    ) -> Poll<Result<bool, ActionError>> {
        let Some(npc) = npc else {
            return Poll::Ready(Ok(false));
        };
        let spell = self.spell();
        if !magic::castable_npc(spell, frame, &self.selected, self.npc_type) {
            return Poll::Ready(Ok(false));
        }
        let rune_baseline = magic::rune_count_npc(spell, frame, &self.selected);
        let chat_since = latest_chat_sequence(snapshot).unwrap_or(-1);
        let request = InteractReq::UseWidgetOn {
            component_id: self.component_id,
            kind: "npc".into(),
            target_name: npc.name.clone(),
            x: npc.network.x,
            z: npc.network.z,
            level: npc.network.level,
            index: Some(self.npc_index),
            target_id: Some(self.npc_type),
            target_item_id: None,
            target_item_slot: None,
        };
        match cx.emit(request) {
            Ok(request_id) => {
                self.phase = Phase::Await(AwaitingCast {
                    request_id,
                    sent_tick: cx.evidence().tick,
                    sent_sequence: cx.evidence().sequence,
                    chat_since,
                    rune_baseline,
                    spot_animation_stamp: npc.spot_animation_stamp,
                });
                Poll::Pending
            }
            Err(ActionError::BudgetExhausted) => Poll::Pending,
            Err(_) => Poll::Ready(Ok(false)),
        }
    }

    fn await_cast(
        &mut self,
        cx: &mut ActionContext<'_>,
        snapshot: SnapshotView<'_>,
        frame: &Frame<'_>,
        npc: Option<&NpcView>,
        mut awaiting: AwaitingCast,
    ) -> Poll<Result<bool, ActionError>> {
        let receipt_chat = match Self::receipt_gate(cx, &awaiting) {
            Ok(chat_since) => chat_since,
            Err(poll) => return poll,
        };
        awaiting.chat_since = awaiting.chat_since.max(receipt_chat);
        match self.settle(cx, snapshot, frame, npc, &mut awaiting) {
            Some(result) => Poll::Ready(Ok(result)),
            None => {
                self.phase = Phase::Await(awaiting);
                Poll::Pending
            }
        }
    }

    /// The receipt that must settle before the cast's effects are read: the
    /// chat sequence it reports, or the poll to return while it is not yet ready.
    fn receipt_gate(
        cx: &ActionContext<'_>,
        awaiting: &AwaitingCast,
    ) -> Result<i32, Poll<Result<bool, ActionError>>> {
        let Some(receipt) = cx.interaction_receipt(awaiting.request_id) else {
            return Err(if Self::timed_out(awaiting.sent_tick, cx) {
                Poll::Ready(Ok(false))
            } else {
                Poll::Pending
            });
        };
        if !receipt.accepted {
            return Err(Poll::Ready(Ok(false)));
        }
        if receipt.evidence.sequence < awaiting.sent_sequence
            || cx.evidence().sequence <= receipt.evidence.sequence
        {
            return Err(Poll::Pending);
        }
        Ok(receipt.chat_since)
    }

    /// The cast's terminal verdict, or `None` while it is still in flight.
    fn settle(
        &self,
        cx: &ActionContext<'_>,
        snapshot: SnapshotView<'_>,
        frame: &Frame<'_>,
        npc: Option<&NpcView>,
        awaiting: &mut AwaitingCast,
    ) -> Option<bool> {
        if self.chat_refused(snapshot, awaiting) {
            return Some(false);
        }
        if let Some(npc) = npc {
            if self.spot_animation_landed(npc, awaiting.spot_animation_stamp) {
                return Some(true);
            }
        }
        if rune_spent(awaiting.rune_baseline, self.spell(), frame, &self.selected) {
            return Some(true);
        }
        if Self::timed_out(awaiting.sent_tick, cx) {
            return Some(false);
        }
        None
    }

    /// Advance the chat cursor past the lines seen so far; a refusal line ends
    /// the cast as a failure.
    fn chat_refused(&self, snapshot: SnapshotView<'_>, awaiting: &mut AwaitingCast) -> bool {
        let spell = self.spell();
        let Some(chat) = snapshot.chat_lines(awaiting.chat_since) else {
            return false;
        };
        if chat
            .value
            .iter()
            .any(|line| magic::refusal(&line.text, spell).is_some())
        {
            return true;
        }
        if let Some(sequence) = chat.value.iter().map(|line| line.sequence).max() {
            awaiting.chat_since = sequence;
        }
        false
    }

    fn spot_animation_landed(&self, npc: &NpcView, stamp: i32) -> bool {
        // `Game.castOnNpc` reports that the cast was sent
        // (`Game.ts:177-185` returns `Input.castOnNpc`). A splash
        // (the shared failed-spell impact) is a cast that missed:
        // the runes are spent, so it is `true` like a hit.
        let spell = self.spell();
        let new_spot_animation = npc.spot_animation_stamp != stamp;
        let landed = (spell.impact_spotanim >= 0 && npc.spot_animation == spell.impact_spotanim)
            || self
                .selected
                .failed_spell_impact()
                .is_some_and(|failed| npc.spot_animation == failed);
        new_spot_animation && landed
    }
}

/// The newest chat line sequence the snapshot shows, if any chat is visible.
fn latest_chat_sequence(snapshot: SnapshotView<'_>) -> Option<i32> {
    let chat = snapshot.chat_lines(-1)?;
    chat.value.iter().map(|line| line.sequence).max()
}

/// Whether the runes the cast was baselined against have been consumed.
fn rune_spent(
    baseline: Option<(i32, i32)>,
    spell: &SpellFact,
    frame: &Frame<'_>,
    selected: &Arc<SelectedGameData>,
) -> bool {
    let Some((before, required)) = baseline else {
        return false;
    };
    magic::rune_count_npc(spell, frame, selected)
        .is_some_and(|(after, _)| before.saturating_sub(after) >= required)
}

/// The index of the one selected spell whose interface component is `component_id`.
fn spell_index_for(selected: &SelectedGameData, component_id: i32) -> Result<usize, ActionError> {
    let mut spell_index = None;
    for (index, spell) in selected.spells().iter().enumerate() {
        if spell.component_id == component_id {
            if spell_index.is_some() {
                return Err(unavailable("ambiguous selected spell component"));
            }
            spell_index = Some(index);
        }
    }
    spell_index.ok_or_else(|| unavailable("selected spell component is unknown"))
}

/// The type and name of the NPC at `npc_index` in the frame.
fn npc_identity(frame: &Frame<'_>, npc_index: usize) -> Result<(i32, Option<String>), ActionError> {
    let Some(npc) = frame.npcs.iter().find(|npc| npc.index == npc_index) else {
        return Err(unavailable("NPC is absent"));
    };
    let Some(npc_type) = npc.r#type else {
        return Err(unavailable("NPC type is unavailable"));
    };
    let npc_type = i32::try_from(npc_type)
        .map_err(|_| unavailable("NPC type is outside the selected range"))?;
    Ok((npc_type, npc.name.clone()))
}

impl NativeMachine for CastNpc {
    type Args = (CastNpcRequest, Arc<SelectedGameData>);
    type Output = bool;

    fn begin(
        (request, selected): Self::Args,
        cx: &mut ActionContext<'_>,
    ) -> Result<Self, ActionError> {
        if request.component_id < 0 || request.index < 0 {
            return Err(unavailable("invalid spell or NPC identity"));
        }
        let spell_index = spell_index_for(&selected, request.component_id)?;
        let npc_index =
            usize::try_from(request.index).map_err(|_| unavailable("invalid NPC identity"))?;
        let snapshot = cx.snapshot();
        let Some(frame) = Frame::borrow(snapshot) else {
            return Err(unavailable("combat snapshot is incomplete"));
        };
        let (npc_type, npc_name) = npc_identity(&frame, npc_index)?;
        let spell = &selected.spells()[spell_index];
        if !magic::castable_npc(spell, &frame, &selected, npc_type) {
            return Err(unavailable("spell is not castable on this NPC"));
        }
        Ok(Self {
            selected,
            spell_index,
            component_id: request.component_id,
            npc_index: request.index,
            npc_type,
            npc_name,
            phase: Phase::Dispatch,
        })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<bool, ActionError>> {
        let snapshot = cx.snapshot();
        let Some(frame) = Frame::borrow(snapshot) else {
            return Poll::Pending;
        };
        let npc = self.target(&frame);
        match self.phase {
            Phase::Dispatch => self.dispatch(cx, snapshot, &frame, npc),
            Phase::Await(awaiting) => self.await_cast(cx, snapshot, &frame, npc, awaiting),
        }
    }
}

fn unavailable(reason: &'static str) -> ActionError {
    ActionError::Unavailable(reason.into())
}
