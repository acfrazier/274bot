use client::client::MiniMenuAction;

use super::driver::{answer_count, login, walk, walk_nearest};
use super::opcodes::{aim_at_opcode, button_opcode, opcode_for, use_on_opcode};
use super::ops_core::Interactions;
use super::wire::{OpTarget, SendReason, SendResult, WireCommand};
use crate::prot::Send;
use crate::snapshot::{GameSnapshot, ItemView, MakeProductView, NpcView, WidgetView, WorldTile};

/// A `Refused` result at the snapshot's tick (the m8aq `refuse`).
pub(crate) fn refuse<'t>(snapshot: &GameSnapshot, reason: SendReason) -> SendResult<'t> {
    SendResult::Refused {
        tick: snapshot.tick() as u64,
        reason,
    }
}

/// Packet-class user events (OPNPC/walk/button/close/count/etc). Local tab
/// flips, login handshakes, cheats, keepalives, and refused sends are not.
pub(crate) fn counts_as_input_activity(command: &WireCommand<'_>) -> bool {
    match command {
        WireCommand::Op { .. }
        | WireCommand::UseItem { .. }
        | WireCommand::UseWidget { .. }
        | WireCommand::Button { .. }
        | WireCommand::Continue { .. }
        | WireCommand::Close
        | WireCommand::ClearLocalModal { .. }
        | WireCommand::Count { .. }
        | WireCommand::Walk { .. }
        | WireCommand::WalkNearest { .. }
        | WireCommand::DoorStep { .. }
        | WireCommand::PublicMessage { .. }
        | WireCommand::Drag { .. }
        | WireCommand::WoodcutBatch(_) => true,
        WireCommand::SideTab { .. } | WireCommand::Login { .. } => false,
    }
}

/// Whether the npc view's first menu label is `Talk-to`.
pub(crate) fn npc_first_action_is_talk_to(npc: &NpcView) -> bool {
    npc.actions
        .first()
        .and_then(Option::as_deref)
        .is_some_and(|action| action.eq_ignore_ascii_case("Talk-to"))
}

/// Whether any live npc at this index currently leads with `Talk-to`.
pub(crate) fn live_npc_talks_to(snapshot: &GameSnapshot, npc: &NpcView) -> bool {
    snapshot
        .npcs()
        .iter()
        .any(|live| live.index == npc.index && npc_first_action_is_talk_to(live))
}

/// Whether a posted chat option covers this component id.
fn chat_option_covers(snapshot: &GameSnapshot, component_id: i32) -> bool {
    snapshot
        .chat_options()
        .iter()
        .any(|option| option.component_id == component_id)
}

/// Whether one make product lists a button for this component id.
fn product_has_button(product: &MakeProductView, component_id: i32) -> bool {
    product
        .buttons
        .iter()
        .any(|button| button.component_id == component_id)
}

/// Whether any make product covers this component id.
fn make_product_covers(snapshot: &GameSnapshot, component_id: i32) -> bool {
    snapshot
        .make_products()
        .iter()
        .any(|product| product_has_button(product, component_id))
}

/// Whether a widget button is a legacy (non-native) target: it is the exact
/// component, covered by a chat option, and not a Make-X control. Chat
/// options also contain Make-X controls, so those stay on the legacy path.
pub(crate) fn button_is_legacy_target(
    snapshot: &GameSnapshot,
    widget: &WidgetView,
    component_id: i32,
) -> bool {
    widget.component_id == component_id
        && chat_option_covers(snapshot, component_id)
        && !make_product_covers(snapshot, component_id)
}

impl<'a> Interactions<'a> {
    /// Translate one `WireCommand` into `Driver` calls (the m8aq
    /// `LiveInteractionDriver.dispatch`): op/use/button arms through
    /// `set_menu`/`do_action`, walk through `try_move`, close/side-tab
    /// through the client-local `doAction`/`click_side_tab` arms, count/
    /// login through the `Send`/`Driver` primitives.
    pub(crate) fn send_command(&mut self, command: &WireCommand<'_>) -> bool {
        match command {
            WireCommand::Op { target, operation } => self.send_op(target, *operation),
            WireCommand::UseItem { select, target } => self.send_use_item(select, target),
            WireCommand::UseWidget {
                component_id,
                target,
            } => self.send_use_widget(*component_id, target),
            WireCommand::Button {
                component_id,
                button_type,
            } => self.send_button(*component_id, *button_type),
            WireCommand::Continue { .. } => false,
            WireCommand::Close | WireCommand::ClearLocalModal { .. } => {
                self.menu_action(MiniMenuAction::CLOSE_BUTTON, 0, 0, 0)
            }
            _ => self.send_auxiliary(command),
        }
    }

    /// The op arm: resolve the operation opcode and fire it.
    fn send_op(&mut self, target: &OpTarget<'_>, operation: i32) -> bool {
        let Some(opcode) = opcode_for(target, operation) else {
            return false;
        };
        self.fire(target, opcode)
    }

    /// The use-item arm: start the held-on-target menu, fire, cancel on miss.
    fn send_use_item(&mut self, select: &ItemView, target: &OpTarget<'_>) -> bool {
        if !self.menu_action(
            MiniMenuAction::USEHELD_START,
            select.def.id,
            select.slot,
            select.component_id,
        ) {
            return false;
        }
        self.fire_or_cancel(target, use_on_opcode(target))
    }

    /// The use-widget arm: aim the widget, fire, cancel on miss.
    fn send_use_widget(&mut self, component_id: i32, target: &OpTarget<'_>) -> bool {
        if !self.menu_action(MiniMenuAction::TGT_BUTTON, 0, 0, component_id) {
            return false;
        }
        self.fire_or_cancel(target, aim_at_opcode(target))
    }

    /// Fire `opcode`, sending CANCEL when the fire did not take.
    fn fire_or_cancel(&mut self, target: &OpTarget<'_>, opcode: i32) -> bool {
        if self.fire(target, opcode) {
            return true;
        }
        self.menu_action(MiniMenuAction::CANCEL, 0, 0, 0);
        false
    }

    /// The button arm: resolve the button-type opcode and press it.
    fn send_button(&mut self, component_id: i32, button_type: i32) -> bool {
        let Some(opcode) = button_opcode(button_type) else {
            return false;
        };
        self.menu_action(opcode, 0, 0, component_id)
    }

    /// The driver-primitive arms: count, walk, message, door step, drag,
    /// side tab and login go straight to the `Driver`/`Send` primitives.
    fn send_auxiliary(&mut self, command: &WireCommand<'_>) -> bool {
        match command {
            WireCommand::Count { value } => answer_count(&mut *self.driver, *value),
            WireCommand::Walk { tile } => walk(&mut *self.driver, tile.x, tile.z),
            WireCommand::WalkNearest { tile } => walk_nearest(&mut *self.driver, tile.x, tile.z),
            WireCommand::PublicMessage { text } => self.driver.send_public_message(text),
            WireCommand::DoorStep { tile } => self.driver.send_pending_door_step(tile.x, tile.z),
            WireCommand::Drag {
                component_id,
                slot,
                target_slot,
                insert,
            } => Send::inv_buttond(*component_id, *slot, *target_slot, *insert)
                .and_then(|send| self.driver.send_packet(&send))
                .is_ok(),
            WireCommand::SideTab { tab } => self.driver.click_side_tab(*tab),
            WireCommand::WoodcutBatch(batch) => self.send_woodcut_batch(*batch),
            _ => self.send_login(command),
        }
    }

    /// Build, revision-validate, emit, and flush the 4-packet woodcutting batch
    /// (`OPHELDU`, `IF_BUTTON`, `CLOSE_MODAL`, `OPLOC1..5`) all-or-nothing.
    fn send_woodcut_batch(&mut self, batch: super::wire::WoodcutBatch) -> bool {
        let Ok(opheldu) = Send::opheldu(
            batch.carrier_id,
            batch.carrier_slot,
            batch.carrier_com_id,
            batch.knife_id,
            batch.knife_slot,
            batch.knife_com_id,
        ) else {
            return false;
        };
        let Ok(make) = Send::if_button(batch.make_one) else {
            return false;
        };
        let close = Send::close_modal();
        let oploc = match batch.loc_op {
            1 => Send::oploc1(batch.loc_x, batch.loc_z, batch.loc_id),
            2 => Send::oploc2(batch.loc_x, batch.loc_z, batch.loc_id),
            3 => Send::oploc3(batch.loc_x, batch.loc_z, batch.loc_id),
            4 => Send::oploc4(batch.loc_x, batch.loc_z, batch.loc_id),
            5 => Send::oploc5(batch.loc_x, batch.loc_z, batch.loc_id),
            _ => return false,
        };
        let Ok(oploc) = oploc else {
            return false;
        };
        let packets = [opheldu, make, close, oploc];
        let revision = self.driver.revision();
        if packets
            .iter()
            .any(|packet| packet.validate_for_revision(revision).is_err())
        {
            return false;
        }
        for packet in &packets {
            if self.driver.send_packet(packet).is_err() {
                return false;
            }
        }
        let _ = self.driver.flush_out();
        true
    }

    /// The login arm of [`Self::send_auxiliary`].
    fn send_login(&mut self, command: &WireCommand<'_>) -> bool {
        match command {
            WireCommand::Login { username, password } => {
                login(&mut *self.driver, username, password, false)
            }
            _ => false,
        }
    }

    /// `set_menu(0, ...)` + `do_action(0)` (the m8aq `menuAction`).
    fn menu_action(&mut self, action: i32, a: i32, b: i32, c: i32) -> bool {
        self.driver.set_menu(0, action, a, b, c);
        self.driver.do_action(0)
    }

    /// Dispatch `opcode` at a target. The menu params match the client's
    /// `doAction` arms (npc/player slot, item id/slot/component, loc/
    /// ground-item scene coords with the packed typecode or obj id),
    /// mirroring the m8aq `LiveInteractionDriver.fire`.
    fn fire(&mut self, target: &OpTarget<'_>, opcode: i32) -> bool {
        match target {
            OpTarget::Npc(npc) => self.menu_action(opcode, npc.index as i32, 0, 0),
            OpTarget::Player(player) => self.menu_action(opcode, player.index as i32, 0, 0),
            OpTarget::Item(item) => {
                self.menu_action(opcode, item.def.id, item.slot, item.component_id)
            }
            OpTarget::Loc(loc) => {
                let (lx, lz) = self.scene_coords(loc.tile);
                if !self.in_scene(loc.tile.level, lx, lz) {
                    return false;
                }
                self.menu_action(opcode, loc.typecode, lx, lz)
            }
            OpTarget::GroundItem(ground) => {
                let (lx, lz) = self.scene_coords(ground.tile);
                if !self.in_scene(ground.tile.level, lx, lz) {
                    return false;
                }
                self.menu_action(opcode, ground.def.id, lx, lz)
            }
        }
    }

    /// The absolute tile translated through the driver's build base into
    /// scene coordinates.
    fn scene_coords(&self, tile: WorldTile) -> (i32, i32) {
        let (bx, bz) = self.driver.build_base();
        (tile.x - bx, tile.z - bz)
    }

    /// The driver-side scene guard for tile-addressed dispatches (the
    /// m8aq `fire` re-check): level + bounds against the snapshot scene.
    fn in_scene(&self, level: i32, lx: i32, lz: i32) -> bool {
        let scene = self.snapshot.scene();
        if !scene.available || level != scene.level {
            return false;
        }
        lx >= 0 && lz >= 0 && lx < scene.width && lz < scene.height
    }
}
