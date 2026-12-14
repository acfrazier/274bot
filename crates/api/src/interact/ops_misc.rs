use client::client::MiniMenuAction;

use super::dispatch::{
    button_is_legacy_target, counts_as_input_activity, live_npc_talks_to,
    npc_first_action_is_talk_to, refuse,
};
use super::identity::{still_present, tile_scene_gate};
use super::native_menu::NativeMenuTarget;
use super::opcodes::{button_opcode, SCENE_READY};
use super::ops_core::Interactions;
use super::wire::{OpTarget, SendReason, SendResult, WireCommand};
use crate::snapshot::{GameSnapshot, ItemActionFamily, ReadContext, ToggleControlsView, WorldTile};

/// The tile-addressed target of `target`, if any (`Loc` or `GroundItem`).
fn target_tile(target: &OpTarget<'_>) -> Option<WorldTile> {
    match target {
        OpTarget::Loc(loc) => Some(loc.tile),
        OpTarget::GroundItem(ground) => Some(ground.tile),
        _ => None,
    }
}

impl<'a> Interactions<'a> {
    /// Queue only an adjacent cardinal step after a door Open. This bypasses
    /// stale client collision, never server collision. General navigation uses
    /// `walk`; callers must have just opened the door on this crossing.
    pub fn pending_door_step<'t>(&mut self, tile: WorldTile) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return refuse(snapshot, reason);
        }
        if let Some(reason) = tile_scene_gate(snapshot, tile) {
            return refuse(snapshot, reason);
        }
        let Some((x, z, level)) = snapshot.tile() else {
            return refuse(snapshot, SendReason::Unreachable);
        };
        if level != tile.level || x.abs_diff(tile.x) + z.abs_diff(tile.z) != 1 {
            return refuse(snapshot, SendReason::Unreachable);
        }
        self.dispatch(WireCommand::DoorStep { tile }, snapshot.tick() as u64)
    }

    pub fn click_side_tab<'t>(&mut self, tab: i32) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if !snapshot.attached() {
            return refuse(snapshot, SendReason::NotAttached);
        }
        if !snapshot.ingame() {
            return refuse(snapshot, SendReason::NotIngame);
        }
        let available = snapshot
            .side_tabs()
            .iter()
            .any(|t| t.index == tab && t.available);
        if !available {
            return refuse(snapshot, SendReason::InvalidTab);
        }
        self.dispatch(WireCommand::SideTab { tab }, snapshot.tick() as u64)
    }

    pub fn login<'t>(&mut self, username: &str, password: &str) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if !snapshot.attached() {
            return refuse(snapshot, SendReason::NotAttached);
        }
        if snapshot.ingame() {
            return refuse(snapshot, SendReason::AlreadyIngame);
        }
        self.dispatch(
            WireCommand::Login {
                username: username.to_string(),
                password: password.to_string(),
            },
            snapshot.tick() as u64,
        )
    }

    pub fn clear_local_modal<'t>(&mut self, component_id: i32) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if !snapshot.attached() {
            return refuse(snapshot, SendReason::NotAttached);
        }
        let modals = snapshot.modals();
        if modals.main != component_id
            && modals.side != component_id
            && modals.chat != component_id
            && modals.tutorial != component_id
        {
            return refuse(snapshot, SendReason::NoModalOpen);
        }
        self.dispatch(
            WireCommand::ClearLocalModal { component_id },
            snapshot.tick() as u64,
        )
    }

    pub fn set_run<'t>(&mut self, on: bool) -> SendResult<'t> {
        self.set_toggle(self.snapshot.run_controls().copied(), on)
    }

    pub fn set_retaliate<'t>(&mut self, on: bool) -> SendResult<'t> {
        self.set_toggle(self.snapshot.retaliate_controls().copied(), on)
    }

    /// Press the bank Note (on) / Item (off) toggle on the open main
    /// modal. Refuses when the bank is shut or the toggle pair is absent.
    pub fn set_note_mode<'t>(&mut self, on: bool) -> SendResult<'t> {
        self.set_toggle(self.snapshot.bank_note_controls().copied(), on)
    }

    /// The shared `set_run`/`set_retaliate` arm: precondition, the
    /// toggle pair, the on/off component, then the button press.
    fn set_toggle<'t>(&mut self, controls: Option<ToggleControlsView>, on: bool) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return refuse(snapshot, reason);
        }
        let Some(controls) = controls else {
            return refuse(snapshot, SendReason::ComponentNotVisible);
        };
        let component_id = if on {
            controls.on_component_id
        } else {
            controls.off_component_id
        };
        let ctx = ReadContext::new(snapshot);
        let Some(live) = ctx.component(component_id) else {
            return refuse(snapshot, SendReason::ComponentNotVisible);
        };
        self.dispatch(
            WireCommand::Button {
                component_id,
                button_type: live.button_type,
            },
            snapshot.tick() as u64,
        )
    }

    /// The m8aq `precondition`: attached, ingame, no open count dialog
    /// (unless `allow_count_dialog`), scene available + ready.
    pub(crate) fn precondition(
        &self,
        snapshot: &GameSnapshot,
        allow_count_dialog: bool,
    ) -> Option<SendReason> {
        if !snapshot.attached() {
            return Some(SendReason::NotAttached);
        }
        if !snapshot.ingame() {
            return Some(SendReason::NotIngame);
        }
        if snapshot.count_dialog_open() && !allow_count_dialog {
            return Some(SendReason::CountDialogOpen);
        }
        if !snapshot.scene().available || snapshot.scene_state() != SCENE_READY {
            return Some(SendReason::SceneUnavailable);
        }
        None
    }

    /// The m8aq `checkTarget`: unsupported item families, tile legality
    /// for tile-addressed targets, then the identity re-check.
    pub(crate) fn check_target(
        &self,
        target: &OpTarget<'_>,
        snapshot: &GameSnapshot,
    ) -> Option<SendReason> {
        if let OpTarget::Item(item) = target {
            if item.action_family == ItemActionFamily::None {
                return Some(SendReason::UnsupportedTarget);
            }
        }
        if let Some(tile) = target_tile(target) {
            if let Some(reason) = tile_scene_gate(snapshot, tile) {
                return Some(reason);
            }
        }
        if !still_present(target, snapshot) {
            return Some(SendReason::StaleTarget);
        }
        None
    }

    pub(crate) fn dispatch<'t>(&mut self, command: WireCommand<'t>, tick: u64) -> SendResult<'t> {
        self.dispatch_with(command, tick, SendReason::DriverRejected)
    }

    pub(crate) fn dispatch_with<'t>(
        &mut self,
        command: WireCommand<'t>,
        tick: u64,
        rejected_reason: SendReason,
    ) -> SendResult<'t> {
        let native_target = match &command {
            WireCommand::Op {
                target: OpTarget::Npc(npc),
                operation: 1,
            } if npc_first_action_is_talk_to(npc) || live_npc_talks_to(self.snapshot, npc) => {
                Some(NativeMenuTarget::NpcTalk(npc))
            }
            WireCommand::Button {
                component_id,
                button_type,
            } => {
                let found =
                    self.snapshot.widgets().iter().find(|widget| {
                        button_is_legacy_target(self.snapshot, widget, *component_id)
                    });
                match found {
                    Some(widget) => button_opcode(*button_type)
                        .map(|action| NativeMenuTarget::Component { widget, action }),
                    None => None,
                }
            }
            WireCommand::Continue { component_id } => {
                let Some(widget) = self
                    .snapshot
                    .widgets()
                    .iter()
                    .find(|widget| widget.component_id == *component_id)
                else {
                    return SendResult::Refused {
                        tick,
                        reason: SendReason::StaleTarget,
                    };
                };
                Some(NativeMenuTarget::Component {
                    widget,
                    action: MiniMenuAction::PAUSE_BUTTON,
                })
            }
            _ => None,
        };
        match native_target {
            Some(target) => self.dispatch_native(target, tick, command),
            None => self.send_legacy(command, tick, rejected_reason),
        }
    }

    /// The native-menu path of [`Self::dispatch_with`]: dispatch the
    /// client-built row, noting input activity on success.
    fn dispatch_native<'t>(
        &mut self,
        target: NativeMenuTarget<'_>,
        tick: u64,
        command: WireCommand<'t>,
    ) -> SendResult<'t> {
        match self.driver.dispatch_native_menu(self.snapshot, target) {
            Ok(()) => {
                self.driver.note_input_activity();
                SendResult::Sent { tick, command }
            }
            Err(reason) => SendResult::Refused { tick, reason },
        }
    }

    /// Flush any pending outbound packets to the stream as one write.
    pub fn flush_out(&mut self) -> bool {
        self.snapshot.attached() && self.snapshot.ingame() && self.driver.flush_out()
    }

    /// Validate, emit, and flush one 3-tick woodcutting packet batch
    /// (`OPHELDU`, `IF_BUTTON`, `CLOSE_MODAL`, `OPLOC1..5`) in one outbound write.
    pub fn woodcut_batch<'t>(&mut self, batch: super::wire::WoodcutBatch) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if !snapshot.attached() {
            return refuse(snapshot, SendReason::NotAttached);
        }
        if !snapshot.ingame() {
            return refuse(snapshot, SendReason::NotIngame);
        }
        if !(1..=5).contains(&batch.loc_op) {
            return refuse(snapshot, SendReason::InvalidAction);
        }
        self.dispatch(WireCommand::WoodcutBatch(batch), snapshot.tick() as u64)
    }

    /// The legacy path of [`Self::dispatch_with`]: translate through
    /// [`Self::send_command`], noting input activity only for packet-class
    /// events the driver accepted.
    fn send_legacy<'t>(
        &mut self,
        command: WireCommand<'t>,
        tick: u64,
        rejected_reason: SendReason,
    ) -> SendResult<'t> {
        if self.send_command(&command) {
            if counts_as_input_activity(&command) {
                self.driver.note_input_activity();
            }
            SendResult::Sent { tick, command }
        } else {
            SendResult::Refused {
                tick,
                reason: rejected_reason,
            }
        }
    }
}
