//! The Talk-to dialog handle and its one-shot engagement: send Talk-to,
/// hold the handle while the dialog may be open, lift it when the chat
/// closes and the NPC leaves.
use super::*;

/// A Talk-to went out and the dialog may still be open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DialogHandle {
    /// The NPC slot the in-flight dialog targets (the cooldown key). Client
    /// NPC slots are below `u16::MAX`.
    pub(crate) index: u16,
    /// Continues sent for the in-flight dialog (capped in [`Guardian::act`]).
    pub(crate) continues: u8,
}

impl Guardian {
    pub(super) fn dialog(&self) -> Option<DialogHandle> {
        self.active.as_ref().and_then(|active| active.dialog)
    }

    pub(super) fn dialog_mut(&mut self) -> Option<&mut DialogHandle> {
        self.active
            .as_mut()
            .and_then(|active| active.dialog.as_mut())
    }

    /// A Talk-to went out for NPC slot `index`.
    fn begin_dialog(&mut self, index: usize) {
        self.active_mut().dialog = Some(DialogHandle {
            index: u16::try_from(index).unwrap_or(u16::MAX),
            continues: 0,
        });
    }

    pub(super) fn clear_handle(&mut self) {
        if let Some(active) = self.active.as_mut() {
            active.dialog = None;
        }
        self.settle();
    }

    /// The handle lifts when the chat is fully closed and the in-flight
    /// NPC has left the scene. Continue/answer refusal clears via
    /// [`Guardian::act`] when chat is closed.
    pub(super) fn dialog_done(&self, snap: &GameSnapshot) -> bool {
        let Some(handle) = self.dialog() else {
            return !chat_is_open(snap);
        };
        let npc_here = snap
            .npcs()
            .iter()
            .any(|view| view.index == usize::from(handle.index));
        !chat_is_open(snap) && !npc_here
    }

    /// Engage the event NPC: walk within reach, then send Talk-to. The
    /// handle starts only on a sent packet; any refusal ends the solver.
    pub(super) fn step_dialog<D: Driver>(
        &mut self,
        driver: &mut D,
        snap: &GameSnapshot,
        ev: &DetectedRandom,
        now_ms: u64,
    ) {
        let Some(npc) = self.dialog_actor(snap, ev, now_ms) else {
            return;
        };
        let Some(player) = snap.tile().map(|(px, pz, level)| api::snapshot::WorldTile {
            x: px,
            z: pz,
            level,
        }) else {
            return;
        };
        if api::query::chebyshev_to(player, npc.network) > 1 {
            walk(driver, npc.network.x, npc.network.z);
            return;
        }
        let mut ix = Interactions::new(snap, driver);
        match ix.interact(OpTarget::Npc(npc), ActionSpec::Label("Talk-to".to_string())) {
            SendResult::Sent { .. } => {
                self.begin_dialog(ev.npc_index.unwrap_or(usize::MAX));
                self.end_solver();
            }
            SendResult::Refused { .. } => self.end_solver(),
        }
    }

    /// The NPC to engage when the event names an unbinned, present slot;
    /// a missing or binned slot ends the solver.
    fn dialog_actor<'a>(
        &mut self,
        snap: &'a GameSnapshot,
        ev: &DetectedRandom,
        now_ms: u64,
    ) -> Option<&'a api::snapshot::NpcView> {
        let Some(index) = ev.npc_index else {
            self.end_solver();
            return None;
        };
        if binned(index, now_ms, &self.cooldown) {
            self.end_solver();
            return None;
        }
        let Some(npc) = npc_by_index(snap.npcs(), index) else {
            self.end_solver();
            return None;
        };
        Some(npc)
    }
}
