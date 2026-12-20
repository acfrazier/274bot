//! Packet context and preflight validation for revision 377: `contains`,
//! inventory capacity, visible counts, pre-apply validation, packet
//! dispatch, and interface layer unloading.
use super::*;
use crate::client::packet_377::{
    interface_packet_377::InterfaceOperation377 as I, npc_info_377::NpcInfo377,
    player_info_377::PlayerInfo377, Operation377 as O, PacketContext377, ReferenceKind377 as R,
};

/// Apply-time actor lookups: `preflight_377` checked the local player and
/// every old visible actor, and additions are inserted before they move or
/// receive update blocks.
pub(super) const VISIBLE_ACTOR_377: &str = "377 actor frame addresses only visible actors";

impl Client {
    /// Check whether a cache-array reference kind/index exists.
    fn cache_ref_exists(&self, kind: R, index: usize) -> Option<bool> {
        if let Some(result) = self.cache_entity_ref_exists(kind, index) {
            return Some(result);
        }
        if let Some(result) = self.cache_array_ref_exists(kind, index) {
            return Some(result);
        }
        if matches!(kind, R::Model | R::Midi) {
            return None;
        }
        Some(self.cache_scalar_ref_exists(kind, index))
    }

    /// Check entity-slot reference kinds: component, npc slot, player.
    fn cache_entity_ref_exists(&self, kind: R, index: usize) -> Option<bool> {
        match kind {
            R::Component => Some(self.ifaces.get(index).is_some_and(Option::is_some)),
            R::NpcSlot => Some(index < crate::client::client::MAX_NPC_COUNT),
            R::Player => Some(index < crate::client::client::MAX_PLAYER_COUNT),
            _ => None,
        }
    }

    /// Check cache-array length reference kinds.
    fn cache_array_ref_exists(&self, kind: R, index: usize) -> Option<bool> {
        match kind {
            R::Object => Some(index < self.cache.objs.len()),
            R::Npc => Some(index < self.cache.npcs.len()),
            R::Sequence => Some(index < self.cache.seqs.len()),
            R::IdentityKit => Some(index < self.cache.idks.len()),
            R::Spotanim => Some(index < self.cache.spots.len()),
            R::Location => Some(index < self.cache.locs.len()),
            // Java's fixed wave-delay table exists even in low-memory mode.
            R::Sound => Some(index < self.jagfx.delays.len()),
            R::Varp => Some(index < self.cache.varps.len()),
            _ => None,
        }
    }

    /// Check cache-array references that are simple length comparisons.
    fn cache_scalar_ref_exists(&self, kind: R, index: usize) -> bool {
        match kind {
            R::Stat => index < self.stat_xp.len(),
            _ => false,
        }
    }

    /// Check whether an on-demand reference kind/index exists.
    fn ondemand_ref_exists(&self, kind: R, id: i32) -> Option<bool> {
        match kind {
            R::Model => Some(
                self.on_demand
                    .as_ref()
                    .and_then(|od| od.version_crc(0, id))
                    .is_some_and(|(v, _)| v != 0),
            ),
            R::Midi => Some(
                self.on_demand
                    .as_ref()
                    .and_then(|od| od.version_crc(2, id))
                    .is_some_and(|(v, _)| v != 0),
            ),
            _ => None,
        }
    }

    /// Check whether a reference kind/index exists in this client's state.
    fn ref_exists(&self, kind: R, index: usize, id: i32) -> bool {
        if let Some(result) = self.cache_ref_exists(kind, index) {
            return result;
        }
        self.ondemand_ref_exists(kind, id).unwrap_or(false)
    }
}

impl PacketContext377 for Client {
    fn contains(&self, kind: R, id: i32) -> bool {
        let Ok(index) = usize::try_from(id) else {
            return false;
        };
        self.ref_exists(kind, index, id)
    }

    fn inventory_capacity(&self, component: i32) -> Option<usize> {
        self.ifaces_mut
            .get(usize::try_from(component).ok()?)?
            .as_ref()?
            .link_obj_type
            .as_ref()
            .map(Vec::len)
    }

    fn visible_player_count(&self) -> Option<usize> {
        usize::try_from(self.player_count).ok()
    }

    fn visible_npc_count(&self) -> Option<usize> {
        usize::try_from(self.npc_count).ok()
    }
}

impl Client {
    pub(in crate::client::client) fn dispatch_packet_377(
        &mut self,
        opcode: i32,
        payload: &mut Packet,
    ) -> Result<(), String> {
        let opcode = u8::try_from(opcode).map_err(|_| "377 opcode outside byte range")?;
        let end = payload.frame_end().unwrap_or(payload.length());
        if end > payload.length() {
            return Err("377 frame exceeds payload storage".into());
        }
        let operation = decode_packet_377(opcode, &payload.data()[..end])
            .map_err(|e| e.to_string())?
            .validate(self)
            .map_err(|e| e.to_string())?
            .into_operation();
        self.preflight_377(&operation)?;
        let publication = self.apply_operation_377(operation);
        payload.pos = end;
        self.ptype = -1;
        if let Some(publication) = publication {
            publication.publish(&mut self.gens);
        }
        Ok(())
    }

    /// Validate a player-info frame: local player present, every old visible
    /// player exists, and the visible list has no duplicates.
    fn preflight_player_info(&self, info: &PlayerInfo377<'_>) -> Result<(), String> {
        if self.local_player.is_none() {
            return Err("377 player frame without local player".into());
        }
        let Some(ids) = self.player_ids.get(..info.old_visible_count) else {
            return Err("377 player frame exceeds visible list".into());
        };
        for &id in ids {
            if self.players.get(id as usize).is_none_or(Option::is_none) {
                return Err(format!("377 missing visible player {id}"));
            }
        }
        unique_visible_377::<32>(
            self.player_ids
                .iter()
                .copied()
                .zip(&info.old_visible)
                .filter(|(_, update)| !update.removed)
                .map(|(id, _)| id)
                .chain(info.additions.iter().map(|actor| actor.index)),
            crate::client::client::MAX_PLAYER_COUNT,
        )
    }

    /// Validate an NPC-info frame: local player present, every old visible
    /// NPC exists, and the visible list has no duplicates.
    fn preflight_npc_info(&self, info: &NpcInfo377<'_>) -> Result<(), String> {
        if self.local_player.is_none() {
            return Err("377 NPC frame without local player".into());
        }
        let Some(ids) = self.npc_ids.get(..info.old_visible_count) else {
            return Err("377 npc frame exceeds visible list".into());
        };
        for &id in ids {
            if self.npc.get(id as usize).is_none_or(Option::is_none) {
                return Err(format!("377 missing visible NPC {id}"));
            }
        }
        unique_visible_377::<256>(
            self.npc_ids
                .iter()
                .copied()
                .zip(&info.old_visible)
                .filter(|(_, update)| !update.removed)
                .map(|(id, _)| id)
                .chain(info.additions.iter().map(|actor| actor.index)),
            crate::client::client::MAX_NPC_COUNT,
        )
    }

    /// Validate an inventory frame: the component's object and count arrays
    /// exist and have matching capacities.
    fn preflight_inventory(&self, component: i32) -> Result<(), String> {
        let valid = self.if_(component as usize).is_some_and(|com| {
            matches!(
                (&com.link_obj_type, &com.link_obj_number),
                (Some(types), Some(numbers)) if types.len() == numbers.len()
            )
        });
        if !valid {
            return Err("377 inventory arrays have different capacities".into());
        }
        Ok(())
    }

    /// Validate an inventory-stop frame: the component has an object array.
    fn preflight_inventory_stop(&self, component: i32) -> Result<(), String> {
        if self
            .if_(component as usize)
            .is_none_or(|com| com.link_obj_type.is_none())
        {
            return Err("377 stopped inventory has no object array".into());
        }
        Ok(())
    }

    pub(super) fn preflight_377(&self, operation: &O<'_>) -> Result<(), String> {
        match operation {
            O::PlayerInfo(info) => self.preflight_player_info(info),
            O::NpcInfo(info) => self.preflight_npc_info(info),
            O::Interface(I::SetTab { tab, .. })
                if *tab < 0 || *tab as usize >= self.side_icon.len() =>
            {
                Err("377 tab exceeds runtime capacity".into())
            }
            O::Zone(_) if !(0..4).contains(&self.minusedlevel) => {
                Err("377 zone plane outside runtime capacity".into())
            }
            O::Interface(I::SetPlayerHead { .. }) if self.local_player.is_none() => {
                Err("377 player dialogue head without local player".into())
            }
            O::InventoryStopTransmit { component } => self.preflight_inventory_stop(*component),
            O::InventoryFull { component, .. } | O::InventoryPartial { component, .. } => {
                self.preflight_inventory(*component)
            }
            _ => Ok(()),
        }
    }

    /// Java Component.unloadCom resets non-inventory children of a layer.
    /// The immutable decoded table stays shared; only this client's overlay
    /// returns to its decode template. No model or inventory table is copied.
    pub(super) fn unload_interface_377(&mut self, layer: i32) {
        if layer == -1 {
            return;
        }
        let Some(revision) = self.cache.revision_377.as_ref() else {
            return;
        };
        let slots = Arc::make_mut(&mut self.ifaces_mut);
        for (id, component) in self.ifaces.iter().enumerate() {
            if component
                .as_ref()
                .is_some_and(|com| com.layer_id == layer && com.r#type != ComponentType::TYPE_INV)
            {
                if let (Some(slot), Some(initial)) = (
                    slots.get_mut(id),
                    revision.interfaces.initial_overlays.get(id),
                ) {
                    slot.clone_from(initial);
                }
            }
        }
    }

    /// Java 377 Client.java:4583-4591 restores the ordinary game frame.
    pub(in crate::client::client) fn clear_fullscreen_interfaces_377(&mut self) {
        if self.fullscreen_interface_id_0 != -1 {
            self.unload_interface_377(self.fullscreen_interface_id_0);
            self.fullscreen_interface_id_0 = -1;
            self.redraw_frame = true;
        }
        self.unload_interface_377(self.fullscreen_interface_id_1);
        self.fullscreen_interface_id_1 = -1;
    }

    /// Java 377 Client.closeInterfaces (4567-4596), for a local Close button.
    /// Unlike IF_CLOSE, only a side or chat layer resets Continue debounce.
    pub(in crate::client::client) fn close_interfaces_377(&mut self) {
        crate::client::outbound_377::close_modal_377(&mut self.out);
        if self.side_modal_id != -1 {
            self.unload_interface_377(self.side_modal_id);
            self.side_modal_id = -1;
            self.redraw_side = true;
            self.redraw_icons = true;
            self.resumed_pause_button = false;
        }
        if self.chat_modal_id != -1 {
            self.unload_interface_377(self.chat_modal_id);
            self.chat_modal_id = -1;
            self.redraw_chat = true;
            self.resumed_pause_button = false;
        }
        self.clear_fullscreen_interfaces_377();
        self.unload_interface_377(self.main_modal_id);
        self.main_modal_id = -1;
    }
}

/// Check that every id in the visible list is unique and within capacity.
pub(super) fn unique_visible_377<const WORDS: usize>(
    ids: impl Iterator<Item = i32>,
    capacity: usize,
) -> Result<(), String> {
    let mut seen = [0u64; WORDS];
    for (count, id) in ids.enumerate() {
        let id = usize::try_from(id).map_err(|_| "negative 377 visible actor")?;
        if count >= capacity || id / 64 >= WORDS || seen[id / 64] & (1 << (id % 64)) != 0 {
            return Err("377 duplicate actor or visible-list capacity exceeded".into());
        }
        seen[id / 64] |= 1 << (id % 64);
    }
    Ok(())
}
