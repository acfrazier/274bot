//! Revision-377 runtime for every decoded Java inbound operation.
//! Decode and resource validation finish before application. Unknown packets
//! fail closed; none can enter a 274/289 wire handler.
use super::*;
use crate::client::packet_377::{
    decode_packet_377,
    entity_377::*,
    interface_packet_377::InterfaceOperation377 as I,
    npc_info_377::{NpcInfo377, NpcUpdateBlock377 as N},
    player_info_377::{PlayerAppearance377, PlayerInfo377, PlayerUpdateBlock377 as P},
    rebuild_377::{MapRegionTileTemplate377, Rebuild377},
    zone_377::ZoneOperation377 as Z,
    HintArrow377, Operation377 as O, PacketContext377, ReferenceKind377 as R,
};
use crate::core::build::{LocScene, RegionChunk};
use crate::dash3d::client_player::recol1d;

/// Apply-time actor lookups: `preflight_377` checked the local player and
/// every old visible actor, and additions are inserted before they move or
/// receive update blocks.
const VISIBLE_ACTOR_377: &str = "377 actor frame addresses only visible actors";

impl PacketContext377 for Client {
    fn contains(&self, kind: R, id: i32) -> bool {
        let Ok(index) = usize::try_from(id) else {
            return false;
        };
        match kind {
            R::Component => self.ifaces.get(index).is_some_and(Option::is_some),
            R::Object => index < self.cache.objs.len(),
            R::Npc => index < self.cache.npcs.len(),
            R::Sequence => index < self.cache.seqs.len(),
            R::IdentityKit => index < self.cache.idks.len(),
            R::NpcSlot => index < self.npc.len(),
            R::Model => self
                .on_demand
                .as_ref()
                .and_then(|od| od.version_crc(0, id))
                .is_some_and(|(v, _)| v != 0),
            R::Spotanim => index < self.cache.spots.len(),
            R::Location => index < self.cache.locs.len(),
            // Java's fixed wave-delay table exists even in low-memory mode.
            R::Sound => index < self.jagfx.delays.len(),
            R::Midi => self
                .on_demand
                .as_ref()
                .and_then(|od| od.version_crc(2, id))
                .is_some_and(|(v, _)| v != 0),
            R::Varp => index < self.cache.varps.len(),
            R::Stat => index < self.stat_xp.len(),
            R::Player => index < self.players.len(),
        }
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
    pub(super) fn dispatch_packet_377(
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

    fn preflight_377(&self, operation: &O<'_>) -> Result<(), String> {
        match operation {
            O::PlayerInfo(info) => {
                if self.local_player.is_none() {
                    return Err("377 player frame without local player".into());
                }
                for &id in &self.player_ids[..info.old_visible_count] {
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
                    self.player_ids.len(),
                )?;
            }
            O::NpcInfo(info) => {
                if self.local_player.is_none() {
                    return Err("377 NPC frame without local player".into());
                }
                for &id in &self.npc_ids[..info.old_visible_count] {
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
                    self.npc_ids.len(),
                )?;
            }
            O::Interface(I::SetTab { tab, .. })
                if *tab < 0 || *tab as usize >= self.side_icon.len() =>
            {
                return Err("377 tab exceeds runtime capacity".into())
            }
            O::Zone(_) if !(0..4).contains(&self.minusedlevel) => {
                return Err("377 zone plane outside runtime capacity".into())
            }
            O::Interface(I::SetPlayerHead { .. }) if self.local_player.is_none() => {
                return Err("377 player dialogue head without local player".into())
            }
            O::InventoryStopTransmit { component } => {
                if self
                    .if_(*component as usize)
                    .is_none_or(|com| com.link_obj_type.is_none())
                {
                    return Err("377 stopped inventory has no object array".into());
                }
            }
            O::InventoryFull { component, .. } | O::InventoryPartial { component, .. } => {
                let valid = self.if_(*component as usize).is_some_and(|com| {
                    matches!(
                        (&com.link_obj_type, &com.link_obj_number),
                        (Some(types), Some(numbers)) if types.len() == numbers.len()
                    )
                });
                if !valid {
                    return Err("377 inventory arrays have different capacities".into());
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Java Component.unloadCom resets non-inventory children of a layer.
    /// The immutable decoded table stays shared; only this client's overlay
    /// returns to its decode template. No model or inventory table is copied.
    fn unload_interface_377(&mut self, layer: i32) {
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
    pub(super) fn clear_fullscreen_interfaces_377(&mut self) {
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
    pub(super) fn close_interfaces_377(&mut self) {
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

    fn apply_operation_377(&mut self, operation: O<'_>) -> Option<R289Publication> {
        let mut p = R289Publication::default();
        match operation {
            O::Rebuild(rebuild) => {
                self.apply_rebuild_377(rebuild);
                R289Publication::ALL.publish(&mut self.gens);
                return None;
            }
            O::PlayerInfo(info) => return Some(self.apply_players_377(info)),
            O::NpcInfo(info) => return Some(self.apply_npcs_377(info)),
            O::Zone(frame) => {
                if let Some((x, z)) = frame.origin() {
                    self.zone_update_x = x;
                    self.zone_update_z = z;
                    if frame.clear() {
                        for tx in x..x + 8 {
                            for tz in z..z + 8 {
                                if (0..104).contains(&tx)
                                    && (0..104).contains(&tz)
                                    && self.ground_obj.take(self.minusedlevel, tx, tz).is_some()
                                {
                                    self.show_object(tx, tz);
                                }
                            }
                        }
                        let mut node = self.loc_changes.head();
                        while let Some(loc) = node {
                            if loc.level == self.minusedlevel
                                && (x..x + 8).contains(&loc.x)
                                && (z..z + 8).contains(&loc.z)
                            {
                                loc.end_time = 0;
                            }
                            node = self.loc_changes.next_node();
                        }
                    }
                }
                for operation in frame.operations() {
                    let tile = match operation {
                        Z::LocAddChange { tile, .. }
                        | Z::LocDel { tile, .. }
                        | Z::ObjAdd { tile, .. }
                        | Z::ObjDel { tile, .. }
                        | Z::ObjCount { tile, .. }
                        | Z::ObjectReveal { tile, .. }
                        | Z::LocAnim { tile, .. }
                        | Z::MapProjAnim { tile, .. }
                        | Z::MapAnim { tile, .. }
                        | Z::SoundArea { tile, .. }
                        | Z::LocMerge { tile, .. } => tile,
                    };
                    let x = self.zone_update_x + tile.x;
                    let z = self.zone_update_z + tile.z;
                    if !(0..104).contains(&x) || !(0..104).contains(&z) {
                        continue;
                    }
                    match operation {
                        // Java 8658: the receiver already has the private object.
                        Z::ObjectReveal { receiver_id, .. } if *receiver_id == self.self_slot => {}
                        Z::ObjAdd { object, count, .. } | Z::ObjectReveal { object, count, .. } => {
                            // Java 8659-8666 and 8717-8733: append and sort.
                            self.ground_obj
                                .get_or_insert(self.minusedlevel, x, z)
                                .push(ClientObj::new(*object, *count));
                            self.show_object(x, z);
                        }
                        Z::ObjCount {
                            object,
                            old_count,
                            new_count,
                            ..
                        } => {
                            // Java Client.java:8734-8753 matches the masked ID
                            // and old count, updates only the first match, sorts.
                            if let Some(objects) = self.ground_obj.get_mut(self.minusedlevel, x, z)
                            {
                                let mut node = objects.head();
                                while let Some(obj) = node {
                                    if obj.id == *object && obj.count == *old_count {
                                        obj.count = *new_count;
                                        break;
                                    }
                                    node = objects.next_node();
                                }
                                self.show_object(x, z);
                            }
                        }
                        Z::ObjDel { object, .. } => {
                            // Java Client.java:8822-8842 removes only the first
                            // matching ID, then clears an empty stack and sorts.
                            if let Some(objects) = self.ground_obj.get_mut(self.minusedlevel, x, z)
                            {
                                let mut node = objects.head();
                                while let Some(obj) = node {
                                    if obj.id == *object {
                                        objects.unlink_last();
                                        break;
                                    }
                                    node = objects.next_node();
                                }
                                if objects.head().is_none() {
                                    self.ground_obj.set(self.minusedlevel, x, z, None);
                                }
                                self.show_object(x, z);
                            }
                        }
                        Z::LocAnim {
                            shape,
                            angle,
                            sequence,
                            ..
                        } => {
                            self.animate_location_377(x, z, *shape, *angle, *sequence);
                        }
                        Z::MapProjAnim {
                            destination_x_offset,
                            destination_z_offset,
                            target,
                            spotanim,
                            source_height,
                            destination_height,
                            start_delay,
                            end_delay,
                            peak,
                            arc,
                            ..
                        } => {
                            // Java Client.java:8754-8777 consumes the 65535
                            // sentinel and requires both endpoints in the scene.
                            let (dx, dz) = (x + destination_x_offset, z + destination_z_offset);
                            if let Some(spotanim) = spotanim
                                .filter(|_| (0..104).contains(&dx) && (0..104).contains(&dz))
                            {
                                let (sx, sz, dx, dz) =
                                    (x * 128 + 64, z * 128 + 64, dx * 128 + 64, dz * 128 + 64);
                                let start = self.loop_cycle + start_delay;
                                let mut projectile = ClientProj::new(
                                    spotanim,
                                    self.minusedlevel,
                                    ProjLaunch {
                                        src_x: sx,
                                        h1: get_av_h(
                                            &self.groundh,
                                            &self.mapl,
                                            sx,
                                            sz,
                                            self.minusedlevel,
                                        ) - source_height,
                                        src_z: sz,
                                        t1: start,
                                        t2: self.loop_cycle + end_delay,
                                        angle: *peak,
                                        startpos: *arc,
                                        target: *target,
                                        h2: *destination_height,
                                    },
                                );
                                projectile.set_target(
                                    f64::from(dx),
                                    f64::from(
                                        get_av_h(
                                            &self.groundh,
                                            &self.mapl,
                                            dx,
                                            dz,
                                            self.minusedlevel,
                                        ) - destination_height,
                                    ),
                                    f64::from(dz),
                                    start,
                                );
                                projectile.bind_seq(&self.cache);
                                self.projectiles.push(projectile);
                            }
                        }
                        Z::MapAnim {
                            spotanim,
                            height,
                            delay,
                            ..
                        } => {
                            // Java Client.java:8795-8808: tile center, plain
                            // byte height (not projectile height * 4), and
                            // constructor start cycle = loop cycle + delay.
                            let (x, z) = (x * 128 + 64, z * 128 + 64);
                            self.spotanims.push(MapSpotAnim::new(
                                *spotanim,
                                self.minusedlevel,
                                x,
                                z,
                                get_av_h(&self.groundh, &self.mapl, x, z, self.minusedlevel)
                                    - height,
                                self.loop_cycle,
                                *delay,
                            ));
                        }
                        Z::LocAddChange {
                            shape,
                            angle,
                            location,
                            ..
                        } => {
                            let slot = LocSlot {
                                level: self.minusedlevel,
                                layer: LOC_SHAPE_TO_LAYER[*shape as usize],
                                x,
                                z,
                            };
                            self.loc_change_create(slot, *location, *shape, *angle, 0, -1);
                        }
                        Z::LocDel { shape, angle, .. } => {
                            let slot = LocSlot {
                                level: self.minusedlevel,
                                layer: LOC_SHAPE_TO_LAYER[*shape as usize],
                                x,
                                z,
                            };
                            self.loc_change_create(slot, -1, *shape, *angle, 0, -1);
                        }
                        Z::SoundArea {
                            sound,
                            radius,
                            loops,
                            ..
                        } => {
                            // Java Client.java:8779-8793, inclusive square radius.
                            if self.wave_enabled
                                && !self.config.lowmem
                                && self.wave_count < 50
                                && self.local_player.as_ref().is_some_and(|player| {
                                    (x - radius..=x + radius).contains(&player.route_x[0])
                                        && (z - radius..=z + radius).contains(&player.route_z[0])
                                })
                            {
                                let slot = self.wave_count as usize;
                                self.wave_ids[slot] = *sound;
                                self.wave_loops[slot] = *loops;
                                self.wave_delay[slot] = self.jagfx.delays[*sound as usize];
                                self.wave_count += 1;
                            }
                        }
                        Z::LocMerge {
                            shape,
                            angle,
                            location,
                            player_slot,
                            start_cycle,
                            end_cycle,
                            min_x_offset,
                            max_x_offset,
                            min_z_offset,
                            max_z_offset,
                            ..
                        } => {
                            // Java Client.java:8606-8646: no model, no merge.
                            let present = if *player_slot == self.self_slot {
                                self.local_player.is_some()
                            } else {
                                self.players
                                    .get(*player_slot as usize)
                                    .is_some_and(Option::is_some)
                            };
                            if !present {
                                continue;
                            }
                            let level = self.minusedlevel as usize;
                            let loc = self.cache.loc(*location as usize);
                            let Some(model) = loc.get_model(
                                &self.cache,
                                *shape,
                                *angle,
                                CornerHeights {
                                    sw: self.groundh[level][x as usize][z as usize],
                                    se: self.groundh[level][x as usize + 1][z as usize],
                                    ne: self.groundh[level][x as usize + 1][z as usize + 1],
                                    nw: self.groundh[level][x as usize][z as usize + 1],
                                },
                                -1,
                            ) else {
                                continue;
                            };
                            let (width, length) = if *angle == 1 || *angle == 3 {
                                (loc.length, loc.width)
                            } else {
                                (loc.width, loc.length)
                            };
                            let slot = LocSlot {
                                level: self.minusedlevel,
                                layer: LOC_SHAPE_TO_LAYER[*shape as usize],
                                x,
                                z,
                            };
                            self.loc_change_create(slot, -1, 0, 0, start_cycle + 1, end_cycle + 1);
                            let offset_x = x * 128 + width * 64;
                            let offset_z = z * 128 + length * 64;
                            let offset_y = get_av_h(
                                &self.groundh,
                                &self.mapl,
                                offset_x,
                                offset_z,
                                self.minusedlevel,
                            );
                            let player = if *player_slot == self.self_slot {
                                self.local_player.as_mut()
                            } else {
                                self.players
                                    .get_mut(*player_slot as usize)
                                    .and_then(Option::as_deref_mut)
                            }
                            .expect("merge target was resolved before building its model");
                            player.loc_start_cycle = self.loop_cycle.wrapping_add(*start_cycle);
                            player.loc_stop_cycle = self.loop_cycle.wrapping_add(*end_cycle);
                            player.loc_model = Some(Box::new(model.into()));
                            player.loc_offset_x = offset_x;
                            player.loc_offset_z = offset_z;
                            player.loc_offset_y = offset_y;
                            player.min_tile_x = x + min_x_offset;
                            player.max_tile_x = x + max_x_offset;
                            player.min_tile_z = z + min_z_offset;
                            player.max_tile_z = z + max_z_offset;
                            p.player = true;
                        }
                    }
                }
                p.scene = true;
            }
            O::Interface(operation) => {
                match operation {
                    I::OpenChat { component } => {
                        self.if_anim_reset(component);
                        self.clear_fullscreen_interfaces_377();
                        self.observe_main_modal_close();
                        if self.side_modal_id != -1 {
                            self.unload_interface_377(self.side_modal_id);
                            self.side_modal_id = -1;
                            self.redraw_side = true;
                            self.redraw_icons = true;
                        }
                        self.unload_interface_377(self.main_modal_id);
                        if self.chat_modal_id != component {
                            self.unload_interface_377(self.chat_modal_id);
                        }
                        self.chat_modal_id = component;
                        self.main_modal_id = -1;
                        self.redraw_chat = true;
                        self.resumed_pause_button = false;
                    }
                    I::SetPosition { component, x, y } => {
                        let com = self
                            .iface_mut(component as usize)
                            .expect("validated component");
                        com.x = x;
                        com.y = y;
                    }
                    I::SetModel { component, model } => {
                        // Java Client.java:7293-7300.
                        let com = self
                            .iface_mut(component as usize)
                            .expect("validated component");
                        com.model1_type = 1;
                        com.model1_id = model;
                    }
                    I::SetNpcHead { component, npc } => {
                        if let Some(com) = self.iface_mut(component as usize) {
                            com.model1_type = 2;
                            com.model1_id = npc;
                        }
                    }
                    I::SetPlayerHead { component } => {
                        // Java Client.java:7905-7915 uses Java int arithmetic
                        // for the appearance-based component model-cache key.
                        let player = self
                            .local_player
                            .as_ref()
                            .expect("preflight checked the local player");
                        let head = if let Some(npc) = player.transmog {
                            (npc as i32).wrapping_add(305419896)
                        } else {
                            (i32::from(player.appearance[11]) << 5)
                                .wrapping_add(i32::from(player.appearance[8]) << 10)
                                .wrapping_add(i32::from(player.appearance[0]) << 15)
                                .wrapping_add(i32::from(player.colour[0]) << 25)
                                .wrapping_add(i32::from(player.colour[4]) << 20)
                                .wrapping_add(i32::from(player.appearance[1]))
                        };
                        let com = self
                            .iface_mut(component as usize)
                            .expect("validated component");
                        com.model1_type = 3;
                        com.model1_id = head;
                    }
                    I::SetColour { component, rgb555 } => {
                        // Java Client.java:7450-7458 expands five bits per channel.
                        self.iface_mut(component as usize)
                            .expect("validated component")
                            .colour = ((rgb555 & 31) << 3)
                            + (((rgb555 >> 10) & 31) << 19)
                            + (((rgb555 >> 5) & 31) << 11);
                    }
                    I::SetObject {
                        component,
                        object,
                        divisor,
                    } => {
                        if object == 65535 {
                            self.iface_mut(component as usize)
                                .expect("validated component")
                                .model1_type = 0;
                        } else {
                            let obj = &self.cache.objs[object as usize];
                            let (xan, yan, zoom) =
                                (obj.xan2d, obj.yan2d, obj.zoom2d.wrapping_mul(100) / divisor);
                            let com = self
                                .iface_mut(component as usize)
                                .expect("validated component");
                            com.model1_type = 4;
                            com.model1_id = object;
                            com.model_xan = xan;
                            com.model_yan = yan;
                            com.model_zoom = zoom;
                        }
                    }
                    I::SetAngle {
                        component,
                        xan,
                        yan,
                        zoom,
                    } => {
                        let com = self
                            .iface_mut(component as usize)
                            .expect("validated component");
                        com.model_xan = xan;
                        com.model_yan = yan;
                        com.model_zoom = zoom;
                    }
                    I::SetRotation { component, packed } => {
                        self.iface_mut(component as usize)
                            .expect("validated component")
                            .model_rotation = packed;
                    }
                    I::SetAnim {
                        component,
                        sequence,
                    } => {
                        if let Some(com) = self.iface_mut(component as usize) {
                            if com.model_anim != sequence || sequence == -1 {
                                com.model_anim = sequence;
                                com.anim_frame = 0;
                                com.anim_cycle = 0;
                            }
                        }
                    }
                    I::SetHide { component, hidden } => {
                        if let Some(com) = self.iface_mut(component as usize) {
                            com.hide = hidden;
                        }
                    }
                    I::NameDialog => self.open_name_dialog_377(),
                    I::CountDialog => self.open_count_dialog_377(),
                    I::Close => {
                        self.unload_interface_377(self.side_modal_id);
                        self.unload_interface_377(self.chat_modal_id);
                        self.unload_interface_377(self.main_modal_id);
                        self.clear_fullscreen_interfaces_377();
                        self.apply_if_close();
                    }
                    I::SetTab { tab, component } => {
                        if self.side_icon[tab as usize] != component {
                            self.unload_interface_377(self.side_icon[tab as usize]);
                        }
                        self.side_icon[tab as usize] = component;
                        self.redraw_side = true;
                        self.redraw_icons = true;
                    }
                    I::TutFlash { tab } => self.apply_tut_flash(tab),
                    I::OpenOverlay { component } => {
                        if component != -1 {
                            self.if_anim_reset(component);
                        }
                        if self.main_overlay_id != component {
                            self.unload_interface_377(self.main_overlay_id);
                        }
                        self.main_overlay_id = component;
                    }
                    I::TutOpen { component } => {
                        if self.tut_com_id != component {
                            self.unload_interface_377(self.tut_com_id);
                        }
                        self.tut_com_id = component;
                        self.redraw_chat = true;
                    }
                    I::OpenMain { component } => {
                        self.if_anim_reset(component);
                        self.clear_fullscreen_interfaces_377();
                        self.observe_main_modal_open();
                        self.unload_interface_377(self.side_modal_id);
                        self.unload_interface_377(self.chat_modal_id);
                        if self.main_modal_id != component {
                            self.unload_interface_377(self.main_modal_id);
                        }
                        self.main_modal_id = component;
                        self.side_modal_id = -1;
                        self.chat_modal_id = -1;
                        self.clear_name_dialog_mode_377();
                        self.dialog_input_open = false;
                        self.redraw_chat = true;
                        self.redraw_side = true;
                        self.redraw_icons = true;
                        self.resumed_pause_button = false;
                    }
                    I::OpenMainSide { main, side } => {
                        // Java Client.java:7741-7775 keeps unchanged layers.
                        self.observe_main_modal_open();
                        self.clear_fullscreen_interfaces_377();
                        self.unload_interface_377(self.chat_modal_id);
                        if self.chat_modal_id != -1 || self.dialog_input_open {
                            self.redraw_chat = true;
                        }
                        self.chat_modal_id = -1;
                        if self.main_modal_id != main {
                            self.unload_interface_377(self.main_modal_id);
                        }
                        if self.side_modal_id != side {
                            self.unload_interface_377(self.side_modal_id);
                        }
                        self.main_modal_id = main;
                        self.side_modal_id = side;
                        self.clear_name_dialog_mode_377();
                        self.dialog_input_open = false;
                        self.redraw_side = true;
                        self.redraw_icons = true;
                        self.resumed_pause_button = false;
                    }
                    I::SetScrollPos {
                        component,
                        position,
                    } => {
                        // Preserve Java's clamp order, including short layers.
                        let view = self.if_(component as usize).expect("validated component");
                        if view.r#type == ComponentType::TYPE_LAYER {
                            let position = position.max(0).min(view.scroll_height - view.height);
                            self.iface_mut(component as usize)
                                .expect("validated component")
                                .scroll_pos = position;
                        }
                    }
                    I::SetText { component, text } => {
                        let layer = self
                            .if_(component as usize)
                            .expect("validated component")
                            .layer_id;
                        self.iface_mut(component as usize)
                            .expect("validated component")
                            .text = text_377(text);
                        if layer == self.side_icon[self.active_icon as usize] {
                            self.redraw_side = true;
                        }
                        // Java 8540-8549 mutates the visible component. Rust
                        // caches chat pixels across packet-pump boundaries, so
                        // a later text packet must invalidate its visible layer.
                        if layer == self.chat_modal_id || layer == self.tut_com_id {
                            self.redraw_chat = true;
                        }
                    }
                    I::OpenSide { component } => {
                        // Java Client.java:8010-8044.
                        self.if_anim_reset(component);
                        self.observe_main_modal_close();
                        self.unload_interface_377(self.chat_modal_id);
                        if self.chat_modal_id != -1
                            || self.dialog_input_open
                            || self.name_dialog_open_377()
                        {
                            self.redraw_chat = true;
                        }
                        self.chat_modal_id = -1;
                        self.clear_fullscreen_interfaces_377();
                        self.unload_interface_377(self.main_modal_id);
                        self.main_modal_id = -1;
                        if self.side_modal_id != component {
                            self.unload_interface_377(self.side_modal_id);
                        }
                        self.side_modal_id = component;
                        self.clear_name_dialog_mode_377();
                        self.dialog_input_open = false;
                        self.redraw_side = true;
                        self.redraw_icons = true;
                        self.resumed_pause_button = false;
                    }
                    I::SetTabActive { tab } => {
                        self.active_icon = tab;
                        self.redraw_side = true;
                        self.redraw_icons = true;
                    }
                    I::OpenFull { overlay, main } => {
                        // Java Client.java:8467-8498, var177=overlay, var178=main.
                        self.if_anim_reset(main);
                        if overlay != -1 {
                            self.if_anim_reset(overlay);
                        }
                        self.observe_main_modal_close();
                        self.unload_interface_377(self.main_modal_id);
                        self.main_modal_id = -1;
                        self.unload_interface_377(self.side_modal_id);
                        self.side_modal_id = -1;
                        self.unload_interface_377(self.chat_modal_id);
                        self.chat_modal_id = -1;
                        if self.fullscreen_interface_id_0 != main {
                            self.unload_interface_377(self.fullscreen_interface_id_0);
                            self.fullscreen_interface_id_0 = main;
                        }
                        // Preserve Java's comparison against main, not overlay.
                        if self.fullscreen_interface_id_1 != main {
                            self.unload_interface_377(self.fullscreen_interface_id_1);
                            self.fullscreen_interface_id_1 = overlay;
                        }
                        self.welcome_interface_id = if self
                            .ifaces
                            .iter()
                            .flatten()
                            .any(|com| com.layer_id == main && com.client_code == 660)
                        {
                            main
                        } else {
                            -1
                        };
                        self.clear_name_dialog_mode_377();
                        self.dialog_input_open = false;
                        self.resumed_pause_button = false;
                    }
                }
                p.iface = true;
            }
            O::InventoryFull { component, entries } => {
                let inv = self
                    .iface_mut(component as usize)
                    .expect("validated component");
                let types = inv
                    .link_obj_type
                    .as_mut()
                    .expect("preflight checked the object array");
                let numbers = inv
                    .link_obj_number
                    .as_mut()
                    .expect("preflight checked the count array");
                let count = entries.len();
                for (slot, entry) in entries.into_iter().enumerate() {
                    types[slot] = entry.object_plus_one;
                    numbers[slot] = entry.count;
                }
                types[count..].fill(0);
                numbers[count..].fill(0);
                self.redraw_side = true;
                self.observe_inventory_full(component);
                p.inv = true;
            }
            O::InventoryPartial { component, entries } => {
                let inv = self
                    .iface_mut(component as usize)
                    .expect("validated component");
                let types = inv
                    .link_obj_type
                    .as_mut()
                    .expect("preflight checked the object array");
                let numbers = inv
                    .link_obj_number
                    .as_mut()
                    .expect("preflight checked the count array");
                for entry in &entries {
                    let slot = entry.slot as usize;
                    if slot < types.len() {
                        types[slot] = entry.entry.object_plus_one;
                        numbers[slot] = entry.entry.count;
                    }
                }
                self.redraw_side = true;
                self.observe_inventory_partial(component);
                #[cfg(feature = "scenario-observe")]
                self.observe_decoded_inventory_partial(
                    component,
                    entries
                        .iter()
                        .map(|entry| (entry.slot, entry.entry.object_plus_one, entry.entry.count)),
                );
                p.inv = true;
            }
            O::InventoryStopTransmit { component } => {
                // Java Client.java:8414-8424 clears IDs, not quantities.
                self.iface_mut(component as usize)
                    .expect("validated component")
                    .link_obj_type
                    .as_mut()
                    .expect("preflight checked the object array")
                    .fill(0);
                #[cfg(feature = "scenario-observe")]
                self.observe_decoded_inventory_stop(component);
                p.inv = true;
            }
            #[cfg(feature = "scenario-observe")]
            O::Varp { id, value, form } => return Some(self.apply_varp_289(id, value, form)),
            #[cfg(not(feature = "scenario-observe"))]
            O::Varp { id, value } => return Some(self.apply_varp_289(id, value)),
            O::VarpSync => return Some(self.apply_varp_sync_289()),
            O::UpdateStat {
                stat,
                level,
                experience,
            } => {
                self.apply_update_stat_289(stat, experience, level);
                p.stat = true;
            }
            O::RunEnergy(value) => {
                if self.active_icon == 12 {
                    self.redraw_side = true;
                }
                self.runenergy = value;
                p.stat = true;
            }
            O::RunWeight(value) => {
                if self.active_icon == 12 {
                    self.redraw_side = true;
                }
                self.runweight = value;
                p.stat = true;
            }
            O::UpdatePid { members, slot } => {
                self.members_account = members;
                self.self_slot = slot;
            }
            O::ResetAnims => {
                for player in self.players.iter_mut().flatten() {
                    player.primary_anim = -1;
                }
                if let Some(local) = &mut self.local_player {
                    local.primary_anim = -1;
                }
                for npc in self.npc.iter_mut().flatten() {
                    npc.primary_anim = -1;
                }
                p.player = true;
                p.npc = true;
            }
            O::Logout => {
                self.server_logout();
                return None;
            }
            O::MessageGame(bytes) => {
                let before = self.chat_seq;
                self.apply_message_game_text_289(&text_377(bytes));
                p.chat = self.chat_seq != before;
            }
            O::LastLogin(info) => {
                // Java Client.java:7626-7642 stores metadata, never opens a modal.
                self.last_login_ip = info.last_address;
                self.days_since_login = info.current_day - info.previous_login_day;
                self.days_since_recovery_change = info.current_day - info.recovery_change_day;
                self.last_login_message_count = info.unread_messages;
                self.members_warning = info.members_days;
                self.last_login_dns_display = None;
                self.last_login_377 = Some(info);
                p.iface = true;
            }
            O::Friend { name, world } => {
                let before = self.chat_seq;
                self.update_friend_377_289(name, world);
                p.iface = true;
                p.chat = self.chat_seq != before;
            }
            O::PrivateMessage {
                from,
                message_id,
                staff_level,
                packed_body,
            } => {
                // Java Client.java:7918-7959, staff 3 bypasses WordFilter.
                let duplicate = self.private_message_ids.contains(&message_id);
                let ignored = staff_level <= 1
                    && self.ignore_userhash[..self.ignore_count as usize].contains(&from);
                if !duplicate && !ignored && self.chat_disabled == 0 {
                    self.private_message_ids[self.private_message_count as usize] = message_id;
                    self.private_message_count = (self.private_message_count + 1) % 100;
                    let text = WordPack::unpack_bytes(packed_body);
                    let text = if staff_level == 3 {
                        text
                    } else {
                        WordFilter::filter(&text)
                    };
                    let sender = JString::to_screen_name(&JString::to_raw_username(from));
                    match staff_level {
                        2 | 3 => self.add_chat(7, &text, &format!("@cr2@{sender}")),
                        1 => self.add_chat(7, &text, &format!("@cr1@{sender}")),
                        _ => self.add_chat(3, &text, &sender),
                    }
                    p.chat = true;
                }
            }
            O::RebootTimer { ticks } => self.reboot_timer = ticks * 30,
            O::IgnoreList(names) => {
                self.ignore_count = names.iter().len() as i32;
                for (slot, hash) in self.ignore_userhash.iter_mut().zip(names.iter()) {
                    *slot = hash;
                }
            }
            O::FriendListLoaded(value) => {
                self.friend_server_status = value;
                self.redraw_side = true;
            }
            O::ChatFilter {
                public,
                private,
                trade,
            } => {
                self.chat_public_mode = public;
                self.chat_private_mode = private;
                self.chat_trade_mode = trade;
                self.redraw_chat = true;
                self.redraw_chat_mode = true;
            }
            O::PlayerOption {
                index,
                text,
                priority,
            } => {
                if (1..=5).contains(&index) {
                    let text = text_377(text);
                    self.player_op[(index - 1) as usize] =
                        (!text.eq_ignore_ascii_case("null")).then_some(text);
                    self.player_op_priority[(index - 1) as usize] = priority == 0;
                }
            }
            O::SynthSound {
                sound,
                loops,
                delay,
            } => {
                // Java Client.java:7303-7323. 65535 bypasses lowmem/mute.
                if self.wave_count < 50
                    && (delay == 65535 || self.wave_enabled && !self.config.lowmem)
                {
                    let slot = self.wave_count as usize;
                    self.wave_ids[slot] = if delay == 65535 {
                        i32::from(sound as i16)
                    } else {
                        sound
                    };
                    self.wave_loops[slot] = loops;
                    self.wave_delay[slot] = if delay == 65535 {
                        0
                    } else {
                        delay + self.jagfx.delays[sound as usize]
                    };
                    self.wave_count += 1;
                }
            }
            O::MidiSong(song) => {
                if self.next_midi_song != song
                    && self.midi_active
                    && !self.config.lowmem
                    && self.next_music_delay == 0
                {
                    self.midi_song = song;
                    self.midi_fading = true;
                    if let Some(od) = &mut self.on_demand {
                        od.request(2, song);
                    }
                }
                self.next_midi_song = song;
            }
            O::MidiJingle { song, delay } => {
                // Java Client.java:7424-7435 leaves the background song intact.
                if self.midi_active && !self.config.lowmem {
                    self.midi_song = song;
                    self.midi_fading = false;
                    if let Some(od) = &mut self.on_demand {
                        od.request(2, song);
                    }
                    self.next_music_delay = delay;
                }
            }
            O::MinimapToggle(value) => self.minimap_state = value,
            // Java 377 Client.java:7727-7732, SET_MULTIWAY is an unsigned byte.
            O::Multiway(value) => self.in_multizone = value,
            O::UnsetMapFlag => {
                self.minimap_flag_x = 0;
                self.try_move_path.clear();
                p.map_flag = true;
            }
            O::CameraMoveTo(target) => {
                // Java Client.java:8349-8364. The existing logic-cycle camera
                // pass (4701-4792) interpolates when acceleration is below 100.
                self.cinema_cam = true;
                self.cam_move_to_lx = target.x;
                self.cam_move_to_lz = target.z;
                self.cam_move_to_hei = target.height;
                self.cam_move_to_rate = target.rate;
                self.cam_move_to_rate2 = target.acceleration;
                if target.acceleration >= 100 {
                    self.cam_x = target.x * 128 + 64;
                    self.cam_z = target.z * 128 + 64;
                    self.cam_y = get_av_h(
                        &self.groundh,
                        &self.mapl,
                        self.cam_x,
                        self.cam_z,
                        self.minusedlevel,
                    ) - target.height;
                }
                p.camera = true;
            }
            O::CameraLookAt(target) => {
                // Java Client.java:7538-7565: integer distance, angle truncation,
                // 11-bit masking, then the pitch clamp, in that order.
                self.cinema_cam = true;
                self.cam_look_at_lx = target.x;
                self.cam_look_at_lz = target.z;
                self.cam_look_at_hei = target.height;
                self.cam_look_at_rate = target.rate;
                self.cam_look_at_rate2 = target.acceleration;
                if target.acceleration >= 100 {
                    let x = target.x * 128 + 64;
                    let z = target.z * 128 + 64;
                    let y = get_av_h(&self.groundh, &self.mapl, x, z, self.minusedlevel)
                        - target.height;
                    let dx = x - self.cam_x;
                    let dy = y - self.cam_y;
                    let dz = z - self.cam_z;
                    let distance = f64::sqrt((dx * dx + dz * dz) as f64) as i32;
                    self.cam_pitch = (((dy as f64).atan2(distance as f64) * 325.949) as i32
                        & 0x7ff)
                        .clamp(128, 383);
                    self.cam_yaw = ((dx as f64).atan2(dz as f64) * -325.949) as i32 & 0x7ff;
                }
                p.camera = true;
            }
            O::CameraShake {
                axis,
                jitter,
                amplitude,
                rate,
            } => {
                // Java Client.java:7778-7791. Decode checks the five-slot axis
                // before application; drawScene applies jitter to the eye only.
                let axis = axis as usize;
                self.cam_shake[axis] = true;
                self.cam_shake_axis[axis] = jitter;
                self.cam_shake_ran[axis] = amplitude;
                self.cam_shake_amp[axis] = rate;
                self.cam_shake_cycle[axis] = 0;
                p.camera = true;
            }
            O::CameraReset => {
                self.cinema_cam = false;
                self.cam_shake.fill(false);
                p.camera = true;
            }
            O::Hint(hint) => {
                match hint {
                    HintArrow377::Npc { slot, .. } => {
                        self.hint_type = 1;
                        self.hint_npc = slot;
                    }
                    HintArrow377::Player { slot, .. } => {
                        self.hint_type = 10;
                        self.hint_player = slot;
                    }
                    HintArrow377::Tile { kind, x, z, height } => {
                        (self.hint_offset_x, self.hint_offset_z) = match kind {
                            2 => (64, 64),
                            3 => (0, 64),
                            4 => (128, 64),
                            5 => (64, 0),
                            6 => (64, 128),
                            _ => unreachable!(),
                        };
                        self.hint_type = 2;
                        self.hint_tile_x = x;
                        self.hint_tile_z = z;
                        self.hint_height = height;
                    }
                    HintArrow377::Other { kind, .. } => self.hint_type = kind,
                }
                p.world = true;
            }
        }
        Some(p)
    }

    fn apply_rebuild_377(&mut self, rebuild: Rebuild377) {
        let (zone_x, zone_z) = rebuild.zone_center();
        match rebuild {
            Rebuild377::Normal { .. } => {
                // Java Client.java:8095 changes mode even on the same-center
                // early return; no instance grid may leak into a normal build.
                self.map_build_region_377 = None;
                self.apply_rebuild_zones(zone_x, zone_z);
            }
            instance @ Rebuild377::Instance { .. } => {
                // Client.java:8096-8124 stores the grid before the early return.
                // Move the decoder's box: no second grid allocation or copy.
                self.map_build_region_377 = Some(instance);
                if !self.begin_rebuild_zones(zone_x, zone_z) {
                    return;
                }
                let region = self
                    .map_build_region_377
                    .as_ref()
                    .expect("instance grid stored above");
                self.map_build_index.clear();
                // Java's bounded scratch is one entry per destination slot.
                // Reuse its capacity across instance rebuilds.
                self.map_build_index.reserve(
                    region
                        .template_slots()
                        .expect("an instance rebuild carries its template grid")
                        .len(),
                );
                self.map_build_index.extend(region.unique_map_squares());
                let count = self.map_build_index.len();
                self.map_build_ground_data.clear();
                self.map_build_ground_data.resize_with(count, || None);
                self.map_build_location_data.clear();
                self.map_build_location_data.resize_with(count, || None);
                self.map_build_ground_file.clear();
                self.map_build_ground_file.resize(count, -1);
                self.map_build_location_file.clear();
                self.map_build_location_file.resize(count, -1);
                self.reset_released_squares();

                // Client.java:8182-8233: unique source squares, first appearance
                // order, land request before locations, without tutorial skips.
                if let Some(od) = &mut self.on_demand {
                    for (index, &square) in self.map_build_index.iter().enumerate() {
                        let x = square >> 8;
                        let z = square & 0xff;
                        let land = od.get_map_file(x, z, 0);
                        self.map_build_ground_file[index] = land;
                        if land != -1 {
                            od.request(3, land);
                        }
                        let loc = od.get_map_file(x, z, 1);
                        self.map_build_location_file[index] = loc;
                        if loc != -1 {
                            od.request(3, loc);
                        }
                    }
                }
                self.finish_rebuild_zones();
            }
        }
    }

    pub(super) fn load_region_ground_377(
        &self,
        build: &mut ClientBuild,
        ground: &[Option<Vec<u8>>],
        groundh: &mut LevelHeightmaps,
        mapl: &mut MapFlags,
        collisions: &mut [Arc<CollisionMap>; 4],
    ) {
        // Java Client.java:3556-3620. Keep missing-slot clearing interleaved
        // with loaded chunks: its left/bottom seams read preceding chunks.
        let region = self
            .map_build_region_377
            .as_ref()
            .expect("region ground loads only for an instance rebuild");
        let mut tiles = region.region_tiles().peekable();
        for (plane, collision) in collisions.iter_mut().enumerate() {
            for x in 0..13 {
                for z in 0..13 {
                    let destination_x = x * 8;
                    let destination_z = z * 8;
                    let tile = tiles.next_if(|tile| {
                        tile.plane == plane
                            && tile.destination_tile_x - self.map_build_base_x == destination_x
                            && tile.destination_tile_z - self.map_build_base_z == destination_z
                    });
                    let mut loaded = false;
                    if let Some(tile) = tile {
                        let square = ((tile.source_zone_x / 8) << 8) + tile.source_zone_z / 8;
                        if let Some(index) =
                            self.map_build_index.iter().position(|&id| id == square)
                        {
                            if let Some(data) = &ground[index] {
                                build.load_ground_region(
                                    groundh,
                                    mapl,
                                    Arc::make_mut(collision),
                                    data,
                                    region_chunk_377(&tile, destination_x, destination_z),
                                );
                                loaded = true;
                            }
                        }
                    }
                    if !loaded {
                        ClientBuild::clear_ground_region(
                            groundh,
                            plane,
                            destination_x,
                            destination_z,
                        );
                    }
                }
            }
        }
        let slots = region
            .template_slots()
            .expect("an instance rebuild carries its template grid");
        for x in 0..13 {
            for z in 0..13 {
                if slots[x * 13 + z] == -1 {
                    build.fade_adjacent(groundh, z as i32 * 8, x as i32 * 8, 8, 8);
                }
            }
        }
    }

    pub(super) fn load_region_locations_377(
        &self,
        build: &mut ClientBuild,
        location: &[Option<Vec<u8>>],
        world: &mut World,
        collision: &mut [Arc<CollisionMap>; 4],
        groundh: &LevelHeightmaps,
        mapl: &MapFlags,
    ) {
        // Java Client.java:3571-3596 selects only the source chunk/plane.
        let region = self
            .map_build_region_377
            .as_ref()
            .expect("region locations load only for an instance rebuild");
        let mut scene = LocScene {
            cache: &self.cache,
            world,
            groundh,
            mapl,
        };
        for tile in region.region_tiles() {
            let square = ((tile.source_zone_x / 8) << 8) + tile.source_zone_z / 8;
            if let Some(index) = self.map_build_index.iter().position(|&id| id == square) {
                if let Some(data) = &location[index] {
                    let chunk = region_chunk_377(
                        &tile,
                        tile.destination_tile_x - self.map_build_base_x,
                        tile.destination_tile_z - self.map_build_base_z,
                    );
                    build.load_locations_region(&mut scene, collision, data, chunk);
                }
            }
        }
    }

    fn animate_location_377(&mut self, x: i32, z: i32, shape: i32, angle: i32, sequence: i32) {
        // Java Client.java:8668-8716 needs all four corners strictly inside 104.
        if !(0..103).contains(&x) || !(0..103).contains(&z) {
            return;
        }
        let heights = &self.groundh[self.minusedlevel as usize];
        let (x_index, z_index) = (x as usize, z as usize);
        let (sw, se, ne, nw) = (
            heights[x_index][z_index],
            heights[x_index + 1][z_index],
            heights[x_index + 1][z_index + 1],
            heights[x_index][z_index + 1],
        );
        let layer = LOC_SHAPE_TO_LAYER[shape as usize];
        // The shared renderer materialises each existing scene slot after its
        // stamp changes. Record only decoded animation state, never legacy bytes.
        match layer {
            LocLayer::WALL => {
                self.animate_wall(x, z, shape, angle, sequence, (sw, se, ne, nw));
            }
            LocLayer::WALL_DECOR => {
                if let Some(decor) = self
                    .world
                    .as_deref_mut()
                    .and_then(|w| w.get_decor_mut(self.minusedlevel, x, z))
                {
                    decor.anim_seq = sequence;
                    decor.anim_shape = 4;
                    decor.anim_angle = 0;
                    decor.h_sw = sw;
                    decor.h_se = se;
                    decor.h_ne = ne;
                    decor.h_nw = nw;
                    if let Some(w) = self.world.as_deref_mut() {
                        w.bump_loc_stamp(self.minusedlevel, x, z, layer);
                    }
                }
            }
            LocLayer::GROUND => {
                if let Some(scene) = self
                    .world
                    .as_deref_mut()
                    .and_then(|w| w.get_scene_mut(self.minusedlevel, x, z))
                {
                    scene.anim_seq = sequence;
                    scene.anim_shape = shape;
                    scene.anim_angle = angle;
                    scene.h_sw = sw;
                    scene.h_se = se;
                    scene.h_ne = ne;
                    scene.h_nw = nw;
                    scene.model_stamp = scene.model_stamp.wrapping_add(1);
                }
            }
            LocLayer::GROUND_DECOR => {
                if let Some(decor) = self
                    .world
                    .as_deref_mut()
                    .and_then(|w| w.get_gd_mut(self.minusedlevel, x, z))
                {
                    decor.anim_seq = sequence;
                    decor.anim_shape = 22;
                    decor.anim_angle = angle;
                    decor.h_sw = sw;
                    decor.h_se = se;
                    decor.h_ne = ne;
                    decor.h_nw = nw;
                    if let Some(w) = self.world.as_deref_mut() {
                        w.bump_loc_stamp(self.minusedlevel, x, z, layer);
                    }
                }
            }
            _ => unreachable!("validated location shape"),
        }
    }
    pub(super) fn animate_wall(
        &mut self,
        x: i32,
        z: i32,
        shape: i32,
        angle: i32,
        sequence: i32,
        heights: (i32, i32, i32, i32),
    ) {
        let level = self.minusedlevel;
        let loop_cycle = self.loop_cycle;
        let (sw, se, ne, nw) = heights;
        let Some(wall) = self
            .world
            .as_deref_mut()
            .and_then(|w| w.get_wall_mut(level, x, z))
        else {
            return;
        };

        if shape == crate::dash3d::LocShape::WALL_L {
            wall.wall_model2_state = Some(crate::dash3d::wall::WallModel2State {
                sequence: Some(sequence),
                angle: (angle + 1) & 0x3,
                h_sw: sw,
                h_se: se,
                h_ne: ne,
                h_nw: nw,
                start_cycle: loop_cycle,
            });
        } else if wall.anim_seq == -1
            && wall.wall_model2_state.is_none()
            && (wall.typecode2 & 0x1f) == crate::dash3d::LocShape::WALL_L
        {
            // Preserve the original model2, including placement-time heights.
            let info = wall.typecode2 & 0xff;
            wall.wall_model2_state = Some(crate::dash3d::wall::WallModel2State {
                sequence: None,
                angle: (((info >> 6) + 1) & 0x3),
                h_sw: wall.h_sw,
                h_se: wall.h_se,
                h_ne: wall.h_ne,
                h_nw: wall.h_nw,
                start_cycle: 0,
            });
        }
        wall.anim_seq = sequence;
        wall.anim_shape = shape;
        wall.anim_angle = angle;
        wall.h_sw = sw;
        wall.h_se = se;
        wall.h_ne = ne;
        wall.h_nw = nw;
        if let Some(w) = self.world.as_deref_mut() {
            w.bump_loc_stamp(level, x, z, LocLayer::WALL);
        }
    }

    fn apply_players_377(&mut self, mut info: PlayerInfo377<'_>) -> R289Publication {
        // Resolve ordinals before compacting the existing list, without copying actors or IDs.
        for update in &mut info.updates {
            if let ActorReference377::OldVisible(ordinal) = update.actor {
                update.actor = ActorReference377::New(self.player_ids[ordinal]);
            }
        }
        self.entity_removal_count = 0;
        for ordinal in 0..self.player_count as usize {
            if ordinal >= info.old_visible_count || info.old_visible[ordinal].removed {
                self.entity_removal_ids[self.entity_removal_count as usize] =
                    self.player_ids[ordinal];
                self.entity_removal_count += 1;
            }
        }
        let cycle = self.loop_cycle;
        if let Some(movement) = &info.local_movement {
            self.move_actor_377(false, LOCAL_PLAYER_INDEX as usize, movement);
        }
        let mut count = 0;
        for (ordinal, update) in info.old_visible.iter().enumerate() {
            let id = self.player_ids[ordinal] as usize;
            if update.removed {
                continue;
            }
            self.player_ids[count] = id as i32;
            count += 1;
            self.players[id]
                .as_mut()
                .expect("preflight checked every old visible player")
                .cycle = cycle;
            if let Some(movement) = &update.movement {
                self.move_actor_377(false, id, movement);
            }
        }
        for addition in &info.additions {
            let id = addition.index as usize;
            let player = self.players[id].get_or_insert_with(|| {
                let mut player = Box::<ClientPlayer>::default();
                if let Some(raw) = &self.player_appearance_buffer[id] {
                    let appearance =
                        crate::client::packet_377::player_info_377::decode_cached_appearance_377(
                            raw.data(),
                        )
                        .expect("previously validated 377 appearance");
                    apply_appearance_377(&mut player, &appearance, &self.cache);
                }
                player
            });
            player.cycle = cycle;
            self.player_ids[count] = id as i32;
            count += 1;
            self.move_actor_377(false, id, &addition.movement);
        }
        let mut p = R289Publication {
            player: true,
            player_info: true,
            ..Default::default()
        };
        for update in &info.updates {
            let id = resolve_actor_377(update.actor);
            for block in &info.blocks[update.blocks.clone()] {
                p.chat |= self.player_block_377(id, block);
            }
        }
        for ordinal in 0..self.entity_removal_count as usize {
            let id = self.entity_removal_ids[ordinal] as usize;
            if self.players[id]
                .as_ref()
                .is_some_and(|player| player.cycle != cycle)
            {
                self.players[id] = None;
            }
        }
        self.player_count = count as i32;
        self.awaiting_player_info = false;
        p
    }

    fn apply_npcs_377(&mut self, mut info: NpcInfo377<'_>) -> R289Publication {
        for update in &mut info.updates {
            if let ActorReference377::OldVisible(ordinal) = update.actor {
                update.actor = ActorReference377::New(self.npc_ids[ordinal]);
            }
        }
        self.entity_removal_count = 0;
        for ordinal in 0..self.npc_count as usize {
            if ordinal >= info.old_visible_count || info.old_visible[ordinal].removed {
                self.entity_removal_ids[self.entity_removal_count as usize] = self.npc_ids[ordinal];
                self.entity_removal_count += 1;
            }
        }
        let cycle = self.loop_cycle;
        let mut count = 0;
        for (ordinal, update) in info.old_visible.iter().enumerate() {
            let id = self.npc_ids[ordinal] as usize;
            if update.removed {
                continue;
            }
            self.npc_ids[count] = id as i32;
            count += 1;
            self.npc[id]
                .as_mut()
                .expect("preflight checked every old visible NPC")
                .cycle = cycle;
            if let Some(movement) = &update.movement {
                self.move_actor_377(true, id, movement);
            }
        }
        for addition in &info.additions {
            let id = addition.index as usize;
            let npc = self.npc[id].get_or_insert_with(Box::<ClientNpc>::default);
            bind_npc_377(npc, addition.definition_id as usize, &self.cache);
            npc.cycle = cycle;
            self.npc_ids[count] = id as i32;
            count += 1;
            self.move_actor_377(true, id, &addition.movement);
        }
        for update in &info.updates {
            let id = resolve_actor_377(update.actor);
            for block in &info.blocks[update.blocks.clone()] {
                self.npc_block_377(id, block);
            }
        }
        for ordinal in 0..self.entity_removal_count as usize {
            let id = self.entity_removal_ids[ordinal] as usize;
            if self.npc[id].as_ref().is_some_and(|npc| npc.cycle != cycle) {
                self.npc[id] = None;
            }
        }
        self.npc_count = count as i32;
        R289Publication {
            npc: true,
            npc_info: true,
            ..Default::default()
        }
    }

    fn move_actor_377(&mut self, npc: bool, id: usize, movement: &ActorMovement377) {
        let local_player_teleport = !npc
            && id == LOCAL_PLAYER_INDEX as usize
            && matches!(movement, ActorMovement377::Teleport { plane: Some(_), .. });
        if let ActorMovement377::Teleport {
            plane: Some(plane), ..
        } = movement
        {
            self.minusedlevel = *plane;
        }
        let (local_x, local_z) = self
            .local_player
            .as_ref()
            .map(|p| (p.route_x[0], p.route_z[0]))
            .expect("preflight checked the local player");
        let cache = &self.cache;
        let entity = if npc {
            &mut self.npc[id].as_mut().expect(VISIBLE_ACTOR_377).entity
        } else if id == LOCAL_PLAYER_INDEX as usize {
            &mut self.local_player.as_mut().expect(VISIBLE_ACTOR_377).entity
        } else {
            &mut self.players[id].as_mut().expect(VISIBLE_ACTOR_377).entity
        };
        match *movement {
            ActorMovement377::Step {
                first_direction,
                second_direction,
            } => {
                entity.move_code(cache, second_direction.is_some(), first_direction);
                if let Some(second) = second_direction {
                    entity.move_code(cache, true, second);
                }
            }
            ActorMovement377::Teleport { x, z, jump, .. } => entity.teleport(cache, jump, x, z),
            ActorMovement377::Offset { dx, dz, jump } => {
                entity.teleport(cache, jump, local_x + dx, local_z + dz)
            }
        }
        if local_player_teleport {
            self.local_player_teleport_watermark =
                self.local_player_teleport_watermark.saturating_add(1);
        }
    }

    fn player_377(&mut self, id: usize) -> &mut ClientPlayer {
        if id == LOCAL_PLAYER_INDEX as usize {
            self.local_player.as_mut().expect(VISIBLE_ACTOR_377)
        } else {
            self.players[id].as_deref_mut().expect(VISIBLE_ACTOR_377)
        }
    }

    fn player_block_377(&mut self, id: usize, block: &P<'_>) -> bool {
        let cycle = self.loop_cycle;
        match block {
            P::Appearance(appearance) => {
                let cache = self.cache.clone();
                apply_appearance_377(self.player_377(id), appearance, &cache);
                self.player_appearance_buffer[id] =
                    Some(Box::new(Packet::new(appearance.raw.wire.to_vec())));
            }
            P::Animation { sequence, delay } => {
                let cache = self.cache.clone();
                animate_377(
                    &mut self.player_377(id).entity,
                    sequence.unwrap_or(-1),
                    *delay,
                    &cache,
                );
                if id == LOCAL_PLAYER_INDEX as usize {
                    self.local_animation_update = Some(LocalAnimationUpdate::next(
                        self.local_animation_update,
                        sequence.unwrap_or(-1),
                    ));
                }
            }
            P::FaceEntity(target) => {
                self.player_377(id).face_entity = if target.target.is_none() {
                    -1
                } else {
                    target.wire_value
                }
            }
            P::FaceCoordinate { x, z } => {
                let p = self.player_377(id);
                p.face_square_x = *x;
                p.face_square_z = *z;
            }
            P::SpotAnimation {
                animation,
                height,
                delay,
            } => spot_377(
                &mut self.player_377(id).entity,
                animation.unwrap_or(-1),
                *height,
                *delay,
                cycle,
            ),
            P::Damage {
                amount,
                kind,
                current_hitpoints,
                base_hitpoints,
            }
            | P::Damage2 {
                amount,
                kind,
                current_hitpoints,
                base_hitpoints,
            } => hit_377(
                &mut self.player_377(id).entity,
                *amount,
                *kind,
                *current_hitpoints,
                *base_hitpoints,
                cycle,
            ),
            P::ExactMove {
                start_x,
                start_z,
                end_x,
                end_z,
                start_delay,
                end_delay,
                direction,
            } => {
                let p = self.player_377(id);
                p.exact_start_x = *start_x;
                p.exact_start_z = *start_z;
                p.exact_end_x = *end_x;
                p.exact_end_z = *end_z;
                p.exact_move_end = cycle + start_delay;
                p.exact_move_start = cycle + end_delay;
                p.exact_move_facing = *direction;
                p.abort_route();
            }
            P::Say { text } => {
                let text = text_377(text);
                let log = text.starts_with('~') || id == LOCAL_PLAYER_INDEX as usize;
                let text = text.strip_prefix('~').unwrap_or(&text).to_owned();
                let player = self.player_377(id);
                player.chat_message = Some(text.clone());
                player.chat_colour = 0;
                player.chat_effect = 0;
                player.chat_timer = 150;
                if log {
                    let name = player.name.clone().unwrap_or_default();
                    self.add_chat(2, &text, &name);
                    return true;
                }
            }
            P::Chat {
                colour,
                effect,
                rights,
                packed,
            } => {
                let player = self.player_377(id);
                if let (Some(name), true) = (player.name.clone(), player.ready) {
                    let hash = JString::to_userhash(&name) as i64;
                    if self.chat_disabled == 0
                        && (*rights > 1
                            || !self.ignore_userhash[..self.ignore_count as usize].contains(&hash))
                    {
                        let mut packed = Packet::new(packed.decoded_iter().collect());
                        let length = packed.length();
                        let text = WordFilter::filter(&WordPack::unpack(&mut packed, length));
                        let player = self.player_377(id);
                        player.chat_message = Some(text.clone());
                        player.chat_colour = *colour;
                        player.chat_effect = *effect;
                        player.chat_timer = 150;
                        let (kind, name) = match rights {
                            2 | 3 => (1, format!("@cr2@{name}")),
                            1 => (1, format!("@cr1@{name}")),
                            _ => (2, name),
                        };
                        self.add_chat(kind, &text, &name);
                        return true;
                    }
                }
            }
        }
        false
    }

    fn npc_block_377(&mut self, id: usize, block: &N<'_>) {
        let cycle = self.loop_cycle;
        let npc = self.npc[id].as_mut().expect(VISIBLE_ACTOR_377);
        match block {
            N::ChangeType { definition_id } => {
                bind_npc_377(npc, *definition_id as usize, &self.cache)
            }
            N::Animation { sequence, delay } => {
                animate_377(&mut npc.entity, sequence.unwrap_or(-1), *delay, &self.cache)
            }
            N::FaceEntity(target) => {
                npc.face_entity = if target.target.is_none() {
                    -1
                } else {
                    target.wire_value
                }
            }
            N::FaceCoordinate { x, z } => {
                npc.face_square_x = *x;
                npc.face_square_z = *z;
            }
            N::SpotAnimation {
                animation,
                height,
                delay,
            } => spot_377(
                &mut npc.entity,
                animation.unwrap_or(-1),
                *height,
                *delay,
                cycle,
            ),
            N::Damage {
                amount,
                kind,
                current_hitpoints,
                base_hitpoints,
            }
            | N::Damage2 {
                amount,
                kind,
                current_hitpoints,
                base_hitpoints,
            } => hit_377(
                &mut npc.entity,
                *amount,
                *kind,
                *current_hitpoints,
                *base_hitpoints,
                cycle,
            ),
            N::Say { text } => {
                npc.chat_message = Some(text_377(text));
                npc.chat_timer = 100;
            }
        }
    }
}

fn unique_visible_377<const WORDS: usize>(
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

/// The chunk copy one instance template tile describes, landing on the
/// given build-area destination tile.
fn region_chunk_377(
    tile: &MapRegionTileTemplate377,
    destination_x: i32,
    destination_z: i32,
) -> RegionChunk {
    RegionChunk {
        level: tile.plane,
        destination_x,
        destination_z,
        source_level: tile.source_level,
        source_x: (tile.source_zone_x & 7) * 8,
        source_z: (tile.source_zone_z & 7) * 8,
        rotation: tile.rotation,
    }
}

fn resolve_actor_377(actor: ActorReference377) -> usize {
    match actor {
        ActorReference377::LocalPlayer => LOCAL_PLAYER_INDEX as usize,
        ActorReference377::New(slot) => slot as usize,
        ActorReference377::OldVisible(_) => unreachable!("resolved before visible-list compaction"),
    }
}
fn text_377(bytes: &[u8]) -> String {
    bytes.iter().map(|&byte| char::from(byte)).collect()
}
fn bind_npc_377(npc: &mut ClientNpc, id: usize, cache: &Cache) {
    let kind = cache.npc(id);
    npc.r#type = Some(id);
    npc.size = kind.size;
    npc.turnspeed = kind.turnspeed;
    npc.walkanim = kind.walkanim;
    npc.walkanim_b = kind.walkanim_b;
    npc.walkanim_l = kind.walkanim_l;
    npc.walkanim_r = kind.walkanim_r;
    npc.readyanim = kind.readyanim;
}
fn apply_appearance_377(
    player: &mut ClientPlayer,
    appearance: &PlayerAppearance377<'_>,
    cache: &Cache,
) {
    player.gender = appearance.gender;
    // Java 377 keeps independent signed PK/prayer indexes, not a legacy bitset.
    player.headicons = 0;
    // The appearance cursor reads g1b; ObjType.team is decoded with g1.
    player.pk_icon_377 = appearance.head_icon as i8;
    player.prayer_icon_377 = appearance.skull_icon as i8;
    player.team = 0;
    for item in appearance.equipment.iter().flatten().copied() {
        let Some(item_id) = item
            .checked_sub(512)
            .and_then(|item_id| usize::try_from(item_id).ok())
        else {
            continue;
        };
        if let Some(obj) = cache.objs.get(item_id) {
            if obj.team != 0 {
                player.team = obj.team as u8;
            }
        }
    }
    for (slot, value) in player.appearance.iter_mut().zip(appearance.equipment) {
        if let Some(value) = value {
            *slot = value as u16;
        }
    }
    player.transmog = appearance.npc_transform.map(|id| id as usize);
    for (i, &colour) in appearance.body_colours.iter().enumerate() {
        player.colour[i] = if colour >= 0 && (colour as usize) < recol1d()[i].len() {
            colour as u16
        } else {
            0
        };
    }
    [
        player.readyanim,
        player.turnanim,
        player.walkanim,
        player.walkanim_b,
        player.walkanim_r,
        player.walkanim_l,
        player.runanim,
    ] = appearance.sequences.map(|id| id.unwrap_or(-1));
    player.name = Some(JString::to_screen_name(&JString::to_raw_username(
        appearance.username_base37,
    )));
    player.combat_level = appearance.combat_level;
    player.skill_level = appearance.skill_level;
    player.ready = true;
    let mut base = 0i64;
    for slot in 0..12 {
        let part = player.appearance[match slot {
            5 => 9,
            9 => 5,
            _ => slot,
        }];
        base = base.wrapping_shl(4);
        if part >= 256 {
            base = base.wrapping_add(part as i64 - 256);
        }
    }
    if player.appearance[0] >= 256 {
        base = base.wrapping_add((player.appearance[0] as i64 - 256) >> 4);
    }
    if player.appearance[1] >= 256 {
        base = base.wrapping_add((player.appearance[1] as i64 - 256) >> 8);
    }
    for colour in player.colour {
        base = base.wrapping_shl(3).wrapping_add(colour as i64);
    }
    player.base_id = base.wrapping_shl(1).wrapping_add(player.gender as i64);
}
fn animate_377(
    entity: &mut crate::dash3d::client_entity::ClientEntity,
    id: i32,
    delay: i32,
    cache: &Cache,
) {
    if entity.primary_anim == id && id != -1 {
        match cache.seq(id as usize).duplicatebehaviour {
            1 => {
                entity.primary_anim_frame = 0;
                entity.primary_anim_cycle = 0;
                entity.primary_anim_delay = delay;
                entity.primary_anim_loop = 0;
            }
            2 => entity.primary_anim_loop = 0,
            _ => {}
        }
    } else if id == -1
        || entity.primary_anim == -1
        || cache.seq(id as usize).priority >= cache.seq(entity.primary_anim as usize).priority
    {
        entity.primary_anim = id;
        entity.primary_anim_frame = 0;
        entity.primary_anim_cycle = 0;
        entity.primary_anim_delay = delay;
        entity.primary_anim_loop = 0;
        entity.preanim_route_length = entity.route_length;
    }
}
fn spot_377(
    entity: &mut crate::dash3d::client_entity::ClientEntity,
    id: i32,
    height: i32,
    delay: i32,
    cycle: i32,
) {
    entity.spotanim_id = id;
    entity.spotanim_height = height;
    entity.spotanim_last_cycle = cycle + delay;
    entity.spotanim_frame = if delay > 0 { -1 } else { 0 };
    entity.spotanim_cycle = 0;
}
fn hit_377(
    entity: &mut crate::dash3d::client_entity::ClientEntity,
    amount: i32,
    kind: i32,
    health: i32,
    max: i32,
    cycle: i32,
) {
    entity.add_hitmark(cycle, kind, amount);
    entity.combat_cycle = cycle + 300;
    entity.health = health;
    entity.total_health = max;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::build::{DecorGeometry, Placement, SceneryFootprint};

    fn client_with_revision(cache: Cache, revision: ClientRevision) -> Client {
        let mut client = Client::from_shared_with_revision(
            ClientConfig {
                host: "127.0.0.1".into(),
                port: 43595,
                cache_dir: "/nonexistent/t2a-377-cache".into(),
                members: true,
                lowmem: true,
            },
            Arc::new(cache),
            Arc::new(Vec::new()),
            Arc::new(Vec::new()),
            revision,
        );
        client.ingame = true;
        client.local_player = Some(ClientPlayer::default());
        client
    }

    fn client_with_cache(cache: Cache) -> Client {
        client_with_revision(cache, ClientRevision::R377)
    }

    fn client() -> Client {
        client_with_cache(Cache::default())
    }

    #[test]
    fn fullscreen_open_and_all_modal_replacements_preserve_java_layer_lifecycle() {
        let mut client = client();
        for id in 0..5 {
            client.set_iface(id, IfType::default());
        }
        client.set_iface(
            5,
            IfType {
                layer_id: 1,
                client_code: 660,
                ..Default::default()
            },
        );
        for opcode in [29, 109, 159, 128, 246] {
            client.main_modal_id = 2;
            client.side_modal_id = 3;
            client.chat_modal_id = 4;
            client.dialog_input_open = true;
            client.resumed_pause_button = true;
            let generation = client.gens.iface;
            client
                .dispatch_packet_377(253, &mut Packet::new(vec![0, 0, 0, 129]))
                .unwrap();
            assert_eq!(
                (
                    client.fullscreen_interface_id_0,
                    client.fullscreen_interface_id_1
                ),
                (1, 0)
            );
            assert_eq!(client.welcome_interface_id, 1);
            assert_eq!(
                (
                    client.main_modal_id,
                    client.side_modal_id,
                    client.chat_modal_id
                ),
                (-1, -1, -1)
            );
            assert!(!client.dialog_input_open && !client.resumed_pause_button);
            assert_eq!(client.gens.iface, generation + 1);
            let bytes = match opcode {
                29 => vec![],
                109 => vec![0, 2],
                128 => vec![0, 130, 131, 0],
                _ => vec![130, 0],
            };
            client
                .dispatch_packet_377(opcode, &mut Packet::new(bytes))
                .unwrap();
            assert_eq!(
                (
                    client.fullscreen_interface_id_0,
                    client.fullscreen_interface_id_1
                ),
                (-1, -1)
            );
            assert!(client.redraw_frame);
            match opcode {
                109 => assert_eq!(client.chat_modal_id, 2),
                159 | 128 => assert_eq!(client.main_modal_id, 2),
                246 => assert_eq!(client.side_modal_id, 2),
                _ => {}
            }
        }
        client
            .dispatch_packet_377(253, &mut Packet::new(vec![0, 0, 0, 129]))
            .unwrap();
        client.out.pos = 0;
        client.close_interfaces_377();
        assert_eq!(client.fullscreen_interface_id(), -1);
        assert_eq!(client.out.data()[0], 110);
    }

    #[test]
    fn login_metadata_does_not_open_a_modal_and_reboot_timer_uses_java_cycles() {
        let mut client = client();
        let bytes = vec![
            2, 0, 131, 0, 0, 9, 0, 4, 232, 3, 0, 133, 3, 103, 0, 30, 4, 3, 2, 1, 132, 0, 127,
        ];
        client
            .dispatch_packet_377(76, &mut Packet::new(bytes))
            .unwrap();
        let info = client.last_login_377.as_ref().unwrap();
        assert_eq!(
            (
                info.days_since_password_change,
                info.field371,
                info.field504
            ),
            (2, 3, 4)
        );
        assert_eq!(
            (
                info.current_day,
                info.previous_login_day,
                info.recovery_change_day
            ),
            (1000, 999, 4)
        );
        assert_eq!(
            (info.unread_messages, info.members_days, info.last_address),
            (5, 30, 0x01020304)
        );
        assert_eq!(
            (
                client.last_login_ip,
                client.days_since_login,
                client.last_login_message_count
            ),
            (0x01020304, 1, 5)
        );
        assert_eq!(
            (client.main_modal_id, client.fullscreen_interface_id()),
            (-1, -1)
        );
        assert!(client.last_login_dns_display.is_none());
        assert_eq!(client.out.pos, 0);
        client
            .dispatch_packet_377(190, &mut Packet::new(vec![10, 0]))
            .unwrap();
        assert_eq!(client.reboot_timer, 300);
    }

    #[test]
    fn friend_and_private_message_packets_update_social_state_and_filter_duplicates() {
        let mut client = client();
        let alice = JString::to_userhash("alice") as i64;
        for world in [0, 2] {
            let mut bytes = alice.to_be_bytes().to_vec();
            bytes.push(world);
            client
                .dispatch_packet_377(78, &mut Packet::new(bytes))
                .unwrap();
        }
        assert_eq!(client.friend_count, 1);
        assert_eq!(client.friend_node_id[0], 2);
        assert_eq!(client.chat_text[0], "Alice has logged in.");
        assert!(client.redraw_side);
        let mut packed = Packet::new(vec![0; 100]);
        WordPack::pack(&mut packed, "hello alice");
        let body = packed.data()[..packed.pos].to_vec();
        let send = |client: &mut Client, id: i32, staff: u8| {
            let mut bytes = alice.to_be_bytes().to_vec();
            bytes.extend(id.to_be_bytes());
            bytes.push(staff);
            bytes.extend(&body);
            client
                .dispatch_packet_377(135, &mut Packet::new(bytes))
                .unwrap();
        };
        send(&mut client, 1, 0);
        assert_eq!(client.chat_type[0], 3);
        assert_eq!(client.chat_username[0], "Alice");
        assert_eq!(client.chat_text[0].trim(), "Hello alice");
        let generation = client.gens.chat;
        send(&mut client, 1, 0);
        assert_eq!(client.gens.chat, generation);
        client.ignore_count = 1;
        client.ignore_userhash[0] = alice;
        send(&mut client, 2, 1);
        assert_eq!(client.gens.chat, generation);
        send(&mut client, 3, 3);
        assert_eq!(client.chat_username[0], "@cr2@Alice");
        assert_eq!(client.chat_type[0], 7);
        client.chat_disabled = 1;
        send(&mut client, 4, 2);
        assert_eq!(client.private_message_count, 2);
    }

    #[test]
    fn active_tab_and_model_apply_to_the_component() {
        let mut client = client();
        client.set_iface(1, IfType::default());
        client.on_demand = Some(stopped_ondemand());
        let mut packet = Packet::new(vec![128, 0, 129, 0]);
        client.dispatch_packet_377(216, &mut packet).unwrap();
        let com = client.if_(1).unwrap();
        assert_eq!((com.model1_type, com.model1_id), (1, 0));
        client.redraw_side = false;
        client.redraw_icons = false;
        client
            .dispatch_packet_377(252, &mut Packet::new(vec![253]))
            .unwrap();
        assert_eq!(client.active_icon, 3);
        assert!(client.redraw_side && client.redraw_icons);
    }

    #[test]
    fn area_sound_respects_radius_mute_lowmem_and_capacity() {
        let mut client = client();
        client.zone_update_x = 8;
        client.zone_update_z = 16;
        client.local_player = Some(ClientPlayer::at(10, 19));
        Arc::make_mut(&mut client.jagfx.delays)[0] = 7;
        for (muted, lowmem, x, count, expected) in [
            (false, false, 11, 0, 1),
            (false, false, 12, 0, 0),
            (true, false, 10, 0, 0),
            (false, true, 10, 0, 0),
            (false, false, 10, 50, 50),
        ] {
            client.wave_enabled = !muted;
            client.config.lowmem = lowmem;
            client.wave_count = count;
            client.local_player.as_mut().unwrap().route_x[0] = x;
            client
                .dispatch_packet_377(41, &mut Packet::new(vec![0x23, 0, 0, 0x12]))
                .unwrap();
            assert_eq!(client.wave_count, expected);
            if expected == 1 {
                assert_eq!(
                    (
                        client.wave_ids[0],
                        client.wave_loops[0],
                        client.wave_delay[0]
                    ),
                    (0, 2, 7)
                );
            }
        }
    }

    #[test]
    fn loc_merge_attaches_to_target_and_schedules_java_start_and_stop_cycles() {
        crate::dash3d::Model::unpack(4094, Some(&[0; 18]));
        let mut cache = Cache::default();
        cache.locs.push(crate::config::LocType {
            id: 0,
            model: Some(vec![4094]),
            width: 2,
            length: 3,
            ..Default::default()
        });
        let mut client = client_with_cache(cache);
        client.self_slot = 5;
        client.players[6] = Some(Box::new(ClientPlayer::at(10, 19)));
        client.zone_update_x = 8;
        client.zone_update_z = 16;
        client.loop_cycle = 50;
        for slot in [5, 6] {
            let bytes = vec![0, 0, 41, 253, 163, 127, 0, 136, slot, 0, 2, 126, 0, 2];
            let generation = client.gens.player;
            client
                .dispatch_packet_377(203, &mut Packet::new(bytes))
                .unwrap();
            let player = if slot == 5 {
                client.local_player.as_ref().unwrap()
            } else {
                client.players[6].as_ref().unwrap()
            };
            assert!(player.loc_model.is_some());
            assert_eq!((player.loc_start_cycle, player.loc_stop_cycle), (52, 58));
            assert_eq!((player.loc_offset_x, player.loc_offset_z), (1472, 2560));
            assert_eq!(
                (
                    player.min_tile_x,
                    player.max_tile_x,
                    player.min_tile_z,
                    player.max_tile_z
                ),
                (9, 13, 17, 21)
            );
            assert_eq!(client.gens.player, generation + 1);
            let change = client.loc_changes.head().unwrap();
            assert_eq!((change.start_time, change.end_time), (3, 9));
        }
        client.zone_update_x = 104;
        client
            .dispatch_packet_377(
                203,
                &mut Packet::new(vec![0, 0, 41, 253, 163, 127, 0, 136, 5, 0, 2, 126, 0, 2]),
            )
            .unwrap();
        assert_eq!(client.local_player.as_ref().unwrap().loc_start_cycle, 52);
    }

    #[test]
    fn local_player_teleport_watermark_tracks_only_local_teleport_events() {
        let mut client = client();
        let local = LOCAL_PLAYER_INDEX as usize;

        client.move_actor_377(
            false,
            local,
            &ActorMovement377::Step {
                first_direction: 0,
                second_direction: None,
            },
        );
        assert_eq!(client.local_player_teleport_watermark, 0);

        client.move_actor_377(
            false,
            local,
            &ActorMovement377::Offset {
                dx: 1,
                dz: 0,
                jump: true,
            },
        );
        assert_eq!(client.local_player_teleport_watermark, 0);

        client.move_actor_377(
            false,
            local,
            &ActorMovement377::Teleport {
                plane: Some(0),
                x: 1,
                z: 0,
                jump: true,
            },
        );
        assert_eq!(client.local_player_teleport_watermark, 1);

        client.players[0] = Some(Box::new(ClientPlayer::default()));
        client.move_actor_377(
            false,
            0,
            &ActorMovement377::Teleport {
                plane: Some(1),
                x: 2,
                z: 0,
                jump: true,
            },
        );
        assert_eq!(client.local_player_teleport_watermark, 1);
    }

    #[test]
    fn appearance_keeps_signed_377_icons_and_last_nonzero_team() {
        use crate::client::packet_377::entity_377::{DataTransform377, TransformedBytes377};
        use crate::config::ObjType;

        let cache = Cache {
            objs: vec![
                ObjType {
                    team: 2,
                    ..ObjType::default()
                },
                ObjType::default(),
                ObjType {
                    team: 9,
                    ..ObjType::default()
                },
            ],
            ..Cache::default()
        };

        let mut equipment = [None; 12];
        equipment[0] = Some(512);
        equipment[1] = Some(513);
        equipment[2] = Some(514);
        equipment[3] = Some(65_535);
        let appearance = PlayerAppearance377 {
            raw: TransformedBytes377 {
                wire: &[],
                transform: DataTransform377::Reverse,
            },
            gender: 0,
            head_icon: -1,
            skull_icon: 8,
            equipment,
            npc_transform: None,
            body_colours: [0; 5],
            sequences: [None; 7],
            username_base37: 1,
            combat_level: 1,
            skill_level: 0,
        };
        let mut player = ClientPlayer {
            headicons: u8::MAX,
            team: 77,
            ..ClientPlayer::default()
        };

        apply_appearance_377(&mut player, &appearance, &cache);

        assert_eq!(player.headicons, 0);
        assert_eq!(player.pk_icon_377, -1);
        assert_eq!(player.prayer_icon_377, 8);
        assert_eq!(player.team, 9);
        assert_eq!(&player.appearance[..4], &[512, 513, 514, 65_535]);
    }

    #[test]
    fn appearance_scalar_storage_preserves_complete_byte_domains() {
        use crate::client::packet_377::entity_377::{DataTransform377, TransformedBytes377};
        use crate::config::ObjType;

        let cache = Cache {
            objs: vec![ObjType {
                team: 255,
                ..ObjType::default()
            }],
            ..Cache::default()
        };
        let mut equipment = [None; 12];
        equipment[0] = Some(512);
        let appearance = PlayerAppearance377 {
            raw: TransformedBytes377 {
                wire: &[],
                transform: DataTransform377::Reverse,
            },
            gender: 0,
            head_icon: -128,
            skull_icon: 127,
            equipment,
            npc_transform: None,
            body_colours: [0; 5],
            sequences: [None; 7],
            username_base37: 1,
            combat_level: 1,
            skill_level: 0,
        };
        let mut player = ClientPlayer::default();
        apply_appearance_377(&mut player, &appearance, &cache);
        assert_eq!(player.pk_icon_377, -128);
        assert_eq!(player.prayer_icon_377, 127);
        assert_eq!(player.team, 255);
    }

    #[test]
    fn complete_frame_validation_precedes_any_apply() {
        let mut client = client();
        client.chat_public_mode = 7;
        let mut short = Packet::new(vec![1, 2]);
        short.set_frame_end(2);
        assert!(client.dispatch_packet_377(201, &mut short).is_err());
        assert_eq!(client.chat_public_mode, 7);
        assert!(client.ingame);
        assert_eq!(short.pos, 0);
        let mut unknown = Packet::new(vec![]);
        assert!(client
            .dispatch_packet_377(60, &mut unknown)
            .unwrap_err()
            .contains("UnknownOpcode"));
    }

    #[test]
    fn multiway_packet_applies_exact_java_byte_only_after_frame_validation() {
        let mut client = client();
        for value in [0, 1, 255] {
            let mut packet = Packet::new(vec![value]);
            packet.set_frame_end(1);
            client.ptype = 233;
            client.dispatch_packet_377(233, &mut packet).unwrap();
            assert_eq!(client.in_multizone, i32::from(value));
            assert_eq!(packet.pos, 1);
            assert_eq!(client.ptype, -1);
        }
        for bytes in [vec![], vec![1, 0]] {
            client.in_multizone = 7;
            client.ptype = 233;
            let mut packet = Packet::new(bytes);
            packet.set_frame_end(packet.length());
            assert!(client.dispatch_packet_377(233, &mut packet).is_err());
            assert_eq!(client.in_multizone, 7);
            assert_eq!(packet.pos, 0);
            assert_eq!(client.ptype, 233);
            assert!(client.ingame);
        }
    }

    #[test]
    fn count_dialog_applies_java_prompt_state_only_after_frame_validation() {
        let mut client = client();
        client.social_input_open = true;
        client.dialog_input = "old amount".into();
        client.redraw_chat = false;
        let generation = client.gens.iface;
        let mut invalid = Packet::new(vec![1]);
        invalid.set_frame_end(1);
        client.ptype = 58;
        assert!(client.dispatch_packet_377(58, &mut invalid).is_err());
        assert!(client.social_input_open);
        assert!(!client.dialog_input_open);
        assert_eq!(client.dialog_input, "old amount");
        assert!(!client.redraw_chat);
        assert_eq!(client.gens.iface, generation);
        assert_eq!(invalid.pos, 0);
        assert_eq!(client.ptype, 58);
        assert!(client.ingame);

        let mut valid = Packet::new(vec![]);
        client.dispatch_packet_377(58, &mut valid).unwrap();
        assert!(!client.social_input_open);
        assert!(client.dialog_input_open);
        assert!(client.dialog_input.is_empty());
        assert!(client.redraw_chat);
        assert_eq!(client.gens.iface, generation + 1);
        assert_eq!(client.ptype, -1);
        assert!(client.ingame);
    }

    #[test]
    fn name_dialog_dispatch_keyboard_and_replacement_match_java377() {
        let mut c = client();
        c.social_input_open = true;
        c.dialog_input = "stale".into();
        c.redraw_chat = false;
        let generation = c.gens.iface;

        let mut prompt = Packet::new(vec![]);
        c.dispatch_packet_377(6, &mut prompt).unwrap();
        assert!(!c.social_input_open);
        assert!(c.dialog_input_open);
        // Renderer uses this mode to display Java's "Enter name:" prompt.
        assert!(c.name_dialog_open_377());
        assert!(c.dialog_input.is_empty());
        assert!(c.redraw_chat);
        assert_eq!(c.gens.iface, generation + 1);

        // Java accepts ASCII 32..=122, caps at 12, supports backspace, and
        // ignores keys outside the accepted range.
        for key in 65..=77 {
            c.consume_chat_key(key);
        }
        assert_eq!(c.dialog_input, "ABCDEFGHIJKL");
        c.consume_chat_key(123);
        assert_eq!(c.dialog_input, "ABCDEFGHIJKL");
        c.consume_chat_key(8);
        assert_eq!(c.dialog_input, "ABCDEFGHIJK");
        c.consume_chat_key(76);
        c.consume_chat_key(13);

        // JString.toBase37("ABCDEFGHIJKL") = 0x029bb1b8aded3bf6.
        assert_eq!(
            &c.out.data()[..c.out.pos],
            &[206, 0x02, 0x9b, 0xb1, 0xb8, 0xad, 0xed, 0x3b, 0xf6]
        );
        assert!(!c.dialog_input_open);
        assert!(!c.name_dialog_open_377());

        let mut empty = client();
        let mut prompt = Packet::new(vec![]);
        empty.dispatch_packet_377(6, &mut prompt).unwrap();
        empty.consume_chat_key(10);
        assert_eq!(empty.out.pos, 0, "empty names do not send a response");
        assert!(!empty.dialog_input_open);
        assert!(!empty.name_dialog_open_377());

        let mut zero_hash = client();
        let mut prompt = Packet::new(vec![]);
        zero_hash.dispatch_packet_377(6, &mut prompt).unwrap();
        for key in [33, 64, 35] {
            zero_hash.consume_chat_key(key);
        }
        assert_eq!(zero_hash.dialog_input, "!@#");
        zero_hash.consume_chat_key(13);
        assert_eq!(
            &zero_hash.out.data()[..zero_hash.out.pos],
            &[206, 0, 0, 0, 0, 0, 0, 0, 0],
            "nonempty punctuation hashes to zero but still sends p8(0)"
        );

        let mut amount = client();
        let mut prompt = Packet::new(vec![]);
        amount.dispatch_packet_377(6, &mut prompt).unwrap();
        amount.consume_chat_key(65);
        assert!(amount.name_dialog_open_377());
        let mut count_dialog = Packet::new(vec![]);
        amount.dispatch_packet_377(58, &mut count_dialog).unwrap();
        assert!(amount.dialog_input_open);
        assert!(!amount.name_dialog_open_377());
        assert!(amount.dialog_input.is_empty());
        amount.consume_chat_key(52);
        amount.consume_chat_key(50);
        amount.consume_chat_key(13);
        assert_eq!(
            &amount.out.data()[..amount.out.pos],
            &[75, 0, 0, 0, 42],
            "replacement amount prompt emits RESUME_P_COUNTDIALOG"
        );

        let mut closed = client();
        let mut prompt = Packet::new(vec![]);
        closed.dispatch_packet_377(6, &mut prompt).unwrap();
        closed.consume_chat_key(65);
        let mut if_close = Packet::new(vec![]);
        closed.dispatch_packet_377(29, &mut if_close).unwrap();
        assert!(!closed.dialog_input_open);
        assert!(!closed.name_dialog_open_377());
        assert_eq!(closed.out.pos, 0, "IF_CLOSE sends no prompt response");
    }

    #[test]
    fn tutorial_projectile_matches_java_and_rejects_invalid_frames_before_apply() {
        let mut cache = Cache::default();
        cache.spots.push(Default::default());
        let mut client = client_with_cache(cache);
        client.zone_update_x = 8;
        client.zone_update_z = 16;
        client.loop_cycle = 100;
        // Java 8756-8768: tile(2,3), destination(+2,-1), NPC slot 0,
        // spot 0, heights 3*4/5*4, delays 4/12, peak 16, arc 8.
        let bytes = [0x23, 2, 255, 0, 1, 0, 0, 3, 5, 0, 4, 0, 12, 16, 8];
        let generation = client.gens.scene;
        for len in 0..bytes.len() {
            let mut packet = Packet::new(bytes[..len].to_vec());
            assert!(client.dispatch_packet_377(181, &mut packet).is_err());
            assert_eq!(packet.pos, 0);
            assert!(client.projectiles.head().is_none());
            assert_eq!(client.gens.scene, generation);
        }
        let mut invalid = bytes;
        invalid[6] = 1; // Missing spot resource.
        let mut packet = Packet::new(invalid.to_vec());
        assert!(client.dispatch_packet_377(181, &mut packet).is_err());
        assert_eq!(packet.pos, 0);
        assert!(client.projectiles.head().is_none());
        assert_eq!(client.gens.scene, generation);
        // A late invalid enclosed child cannot publish the earlier projectile
        // or change the zone origin.
        let mut enclosed = vec![24, 160, 181];
        enclosed.extend(bytes);
        enclosed.push(181);
        enclosed.extend(invalid);
        let mut packet = Packet::new(enclosed);
        assert!(client.dispatch_packet_377(183, &mut packet).is_err());
        assert_eq!(packet.pos, 0);
        assert_eq!((client.zone_update_x, client.zone_update_z), (8, 16));
        assert!(client.projectiles.head().is_none());
        assert_eq!(client.gens.scene, generation);
        let mut packet = Packet::new(bytes.to_vec());
        client.dispatch_packet_377(181, &mut packet).unwrap();
        assert_eq!(packet.pos, bytes.len());
        let projectile = client.projectiles.head().unwrap();
        assert_eq!((projectile.src_x, projectile.src_z), (1344, 2496));
        assert_eq!((projectile.h1, projectile.h2), (-12, 20));
        assert_eq!((projectile.t1, projectile.t2), (104, 112));
        assert_eq!(
            (projectile.angle, projectile.startpos, projectile.target),
            (16, 8, 1)
        );
        assert_eq!(projectile.spotanim, 0);
        assert!(projectile.velocity_x > 0.0 && projectile.velocity_z < 0.0);
        assert!(projectile.acceleration_y.is_finite());
        assert_eq!(client.gens.scene, generation + 1);
    }

    #[test]
    fn mainland_map_animation_matches_java_and_rejects_partial_batches() {
        let mut cache = Cache::default();
        cache.spots.resize_with(87, Default::default);
        let mut client = client_with_cache(cache);
        client.zone_update_x = 8;
        client.zone_update_z = 16;
        client.loop_cycle = 100;
        client.minusedlevel = 2;
        for x in 10..=11 {
            for z in 19..=20 {
                client.groundh_mut()[2][x][z] = 300;
            }
        }
        let bytes = [0x23, 0, 86, 124, 0, 4];
        let generation = client.gens.scene;
        for len in 0..bytes.len() {
            let mut packet = Packet::new(bytes[..len].to_vec());
            assert!(client.dispatch_packet_377(59, &mut packet).is_err());
            assert_eq!(packet.pos, 0);
            assert!(client.spotanims.head().is_none());
            assert_eq!(client.gens.scene, generation);
        }
        let mut missing = bytes;
        missing[2] = 87;
        let mut packet = Packet::new(missing.to_vec());
        assert!(client.dispatch_packet_377(59, &mut packet).is_err());
        assert_eq!(packet.pos, 0);
        assert!(client.spotanims.head().is_none());
        assert_eq!(client.gens.scene, generation);
        // Literal reconstruction of the observed mainland frame, not raw
        // capture bytes: origin (24,64), offset (4,4), spot 86, height 124.
        let observed = [24, 192, 59, 0x44, 0, 86, 124, 0, 0];
        let mut late_invalid = observed.to_vec();
        late_invalid.push(59);
        late_invalid.extend(missing);
        for invalid in [
            late_invalid[..late_invalid.len() - 1].to_vec(),
            late_invalid,
        ] {
            let mut packet = Packet::new(invalid);
            assert!(client.dispatch_packet_377(183, &mut packet).is_err());
            assert_eq!(packet.pos, 0);
            assert_eq!((client.zone_update_x, client.zone_update_z), (8, 16));
            assert!(client.spotanims.head().is_none());
            assert_eq!(client.gens.scene, generation);
        }
        let mut packet = Packet::new(bytes.to_vec());
        client.dispatch_packet_377(59, &mut packet).unwrap();
        assert_eq!(packet.pos, bytes.len());
        let animation = client.spotanims.head().unwrap();
        assert_eq!((animation.spotanim, animation.level), (86, 2));
        assert_eq!((animation.x, animation.y, animation.z), (1344, 176, 2496));
        assert_eq!(animation.start_cycle, 104);
        assert!(!animation.anim_complete);
        assert_eq!(client.gens.scene, generation + 1);

        let mut packet = Packet::new(observed.to_vec());
        client.dispatch_packet_377(183, &mut packet).unwrap();
        assert_eq!(packet.pos, observed.len());
        assert_eq!((client.zone_update_x, client.zone_update_z), (24, 64));
        let mut animations = Vec::new();
        client.spotanims.for_each(|animation| {
            animations.push((
                animation.spotanim,
                animation.x,
                animation.y,
                animation.z,
                animation.start_cycle,
            ));
        });
        animations.sort_unstable();
        assert_eq!(
            animations,
            [(86, 1344, 176, 2496, 104), (86, 3648, -124, 8768, 100)]
        );
        assert_eq!(client.gens.scene, generation + 2);

        client.zone_update_x = -8;
        client.zone_update_z = 103;
        let mut packet = Packet::new(vec![0x77, 0, 86, 124, 0, 4]);
        client.dispatch_packet_377(59, &mut packet).unwrap();
        assert_eq!(packet.pos, 6);
        let mut count = 0;
        client.spotanims.for_each(|_| count += 1);
        assert_eq!(
            count, 2,
            "Java consumes out-of-scene effects without adding one"
        );
    }

    #[test]
    fn tutorial_projectile_sentinel_and_outside_endpoints_are_consumed_without_entities() {
        let mut cache = Cache::default();
        cache.spots.push(Default::default());
        let mut client = client_with_cache(cache);
        for bytes in [
            [
                0x23, 2, 255, 0x7f, 0xff, 0xff, 0xff, 3, 5, 0, 4, 0, 12, 16, 8,
            ],
            [0x23, 127, 0, 0, 0, 0, 0, 3, 5, 0, 4, 0, 12, 16, 8],
            [0x23, 0x80, 0, 0, 0, 0, 0, 3, 5, 0, 4, 0, 12, 16, 8],
        ] {
            let mut packet = Packet::new(bytes.to_vec());
            client.dispatch_packet_377(181, &mut packet).unwrap();
            assert_eq!(packet.pos, bytes.len());
            assert!(client.projectiles.head().is_none());
        }
    }

    #[test]
    fn tutorial_inventory_weight_is_signed_and_validates_before_apply() {
        let mut client = client();
        for (tab, redraw) in [(3, false), (12, true)] {
            client.active_icon = tab;
            client.redraw_side = false;
            let generation = client.gens.stat;
            let mut weight = Packet::new(vec![0xff, 0xfe]);
            client.dispatch_packet_377(174, &mut weight).unwrap();
            assert_eq!(client.runweight, -2);
            assert_eq!(client.redraw_side, redraw);
            assert_eq!(client.gens.stat, generation + 1);
        }
        let generation = client.gens.stat;
        let mut short = Packet::new(vec![1]);
        assert!(client.dispatch_packet_377(174, &mut short).is_err());
        assert_eq!(client.runweight, -2);
        assert_eq!(client.gens.stat, generation);
        assert_eq!(short.pos, 0);
    }

    #[test]
    fn large_tutorial_varp_validates_before_publishing() {
        let mut cache = Cache::default();
        cache.varps.resize_with(2, Default::default);
        let mut client = client_with_cache(cache);
        let generation = client.gens.varp;
        // Java Client.java:7574 and Packet.java:414: g4_alt3, then g2_alt1.
        let mut large = Packet::new(vec![0x34, 0x12, 0x78, 0x56, 1, 0]);
        client.dispatch_packet_377(115, &mut large).unwrap();
        assert_eq!(client.var_serv[1], 0x12345678);
        assert_eq!(client.var[1], 0x12345678);
        assert_eq!(client.gens.varp, generation + 1);
        assert_eq!(large.pos, 6);

        let generation = client.gens.varp;
        for body in [
            vec![0x34, 0x12, 0x78, 0x56, 2, 0],
            vec![0x34, 0x12, 0x78, 0x56, 1],
        ] {
            let mut invalid = Packet::new(body);
            assert!(client.dispatch_packet_377(115, &mut invalid).is_err());
            assert_eq!(invalid.pos, 0);
            assert_eq!(client.var_serv[1], 0x12345678);
            assert_eq!(client.var[1], 0x12345678);
            assert_eq!(client.gens.varp, generation);
        }
    }

    #[test]
    fn tutorial_location_packets_schedule_real_scene_changes_after_validation() {
        let mut cache = Cache::default();
        cache.locs.push(Default::default());
        let mut client = client_with_cache(cache);
        let mut origin = Packet::new(vec![248, 144]);
        client.dispatch_packet_377(75, &mut origin).unwrap();
        assert_eq!((client.zone_update_x, client.zone_update_z), (8, 16));
        // shape 10, angle 1, loc 0 and zone offset (2,3).
        let mut add = Packet::new(vec![215, 128, 0, 163]);
        client.dispatch_packet_377(152, &mut add).unwrap();
        {
            let change = client.loc_changes.head().unwrap();
            assert_eq!(
                (change.level, change.layer, change.x, change.z),
                (0, 2, 10, 19)
            );
            assert_eq!(
                (change.new_type, change.new_shape, change.new_angle),
                (0, 10, 1)
            );
        }
        let generation = client.gens.scene;
        let mut invalid = Packet::new(vec![215, 129, 0, 163]);
        assert!(client.dispatch_packet_377(152, &mut invalid).is_err());
        assert_eq!(client.gens.scene, generation);
        let mut delete = Packet::new(vec![93, 87]);
        client.dispatch_packet_377(88, &mut delete).unwrap();
        let change = client.loc_changes.head().unwrap();
        assert_eq!(
            (change.new_type, change.new_shape, change.new_angle),
            (-1, 10, 1)
        );
    }

    #[test]
    fn firemaking_ground_logs_add_delete_and_validate_transactionally() {
        let mut cache = Cache::default();
        cache.objs.resize_with(2, Default::default);
        let mut client = client_with_cache(cache);
        client.zone_update_x = 8;
        client.zone_update_z = 16;
        // Java g2(object), g1_alt2(tile 2,3), g2_alt2(count).
        let mut add = Packet::new(vec![0, 1, 221, 0, 131]);
        let generation = client.gens.scene;
        client.dispatch_packet_377(107, &mut add).unwrap();
        assert_eq!(client.gens.scene, generation + 1);
        let objects = client.ground_obj.get_mut(0, 10, 19).unwrap();
        let obj = objects.head().unwrap();
        assert_eq!((obj.id, obj.count), (1, 3));
        assert!(objects.next_node().is_none());
        assert_eq!(
            client
                .world
                .as_deref()
                .unwrap()
                .ground_object_at(0, 10, 19)
                .unwrap()
                .top,
            Some((1, 3))
        );

        // A second same-ID node survives the first deletion.
        let mut duplicate = Packet::new(vec![0, 1, 221, 0, 132]);
        client.dispatch_packet_377(107, &mut duplicate).unwrap();
        let generation = client.gens.scene;
        for (opcode, bytes) in [
            (107, vec![0, 2, 221, 0, 129]),
            (107, vec![0, 1, 221, 0]),
            (208, vec![0, 130, 163]),
            (208, vec![0, 129]),
        ] {
            let mut invalid = Packet::new(bytes);
            assert!(client.dispatch_packet_377(opcode, &mut invalid).is_err());
            assert_eq!(invalid.pos, 0);
            assert_eq!(client.gens.scene, generation);
        }
        // Deletion masks bit 15 and uses g1_alt1(tile).
        let mut delete = Packet::new(vec![128, 129, 163]);
        client.dispatch_packet_377(208, &mut delete).unwrap();
        let objects = client.ground_obj.get_mut(0, 10, 19).unwrap();
        assert_eq!(objects.head().unwrap().id, 1);
        assert!(objects.next_node().is_none());
        let mut delete = Packet::new(vec![0, 129, 163]);
        client.dispatch_packet_377(208, &mut delete).unwrap();
        assert!(client.ground_obj.get(0, 10, 19).is_none());
        assert!(client
            .world
            .as_deref()
            .unwrap()
            .ground_object_at(0, 10, 19)
            .is_none());
    }

    #[test]
    fn tutorial_ground_count_matches_old_count_and_is_transactional() {
        let mut cache = Cache::default();
        cache.objs.push(Default::default());
        let mut client = client_with_cache(cache);
        client.zone_update_x = 8;
        client.zone_update_z = 16;
        let mut objects = LinkList::new();
        for count in [5, 5, 4] {
            objects.push(ClientObj::new(0, count));
        }
        client.ground_obj.set(0, 10, 19, Some(objects));
        fn counts(client: &mut Client) -> Vec<i32> {
            let objects = client.ground_obj.get_mut(0, 10, 19).unwrap();
            let mut values = Vec::new();
            let mut node = objects.head();
            while let Some(obj) = node {
                values.push(obj.count);
                node = objects.next_node();
            }
            values.sort_unstable();
            values
        }
        // Java 8736-8747: packed tile, masked object 0, old 5, new 9.
        let bytes = [0x23, 0x80, 0, 0, 5, 0, 9];
        let generation = client.gens.scene;
        for len in 0..bytes.len() {
            let mut packet = Packet::new(bytes[..len].to_vec());
            assert!(client.dispatch_packet_377(121, &mut packet).is_err());
            assert_eq!(packet.pos, 0);
            assert_eq!(counts(&mut client), [4, 5, 5]);
            assert_eq!(client.gens.scene, generation);
        }
        let mut invalid = bytes;
        invalid[1] = 0;
        invalid[2] = 1;
        let mut batch = vec![8, 144, 121];
        batch.extend(bytes);
        batch.push(121);
        batch.extend(invalid);
        let mut packet = Packet::new(batch);
        assert!(client.dispatch_packet_377(183, &mut packet).is_err());
        assert_eq!(packet.pos, 0);
        assert_eq!(counts(&mut client), [4, 5, 5]);
        assert_eq!(client.gens.scene, generation);
        let mut packet = Packet::new(bytes.to_vec());
        client.dispatch_packet_377(121, &mut packet).unwrap();
        assert_eq!(packet.pos, bytes.len());
        assert_eq!(counts(&mut client), [4, 5, 9]);
        assert_eq!(client.gens.scene, generation + 1);
        let mut no_match = Packet::new(vec![0x23, 0, 0, 0, 8, 0, 7]);
        client.dispatch_packet_377(121, &mut no_match).unwrap();
        assert_eq!(counts(&mut client), [4, 5, 9]);
        let mut absent = Packet::new(vec![0x22, 0, 0, 0, 5, 0, 9]);
        client.dispatch_packet_377(121, &mut absent).unwrap();
        assert!(client.ground_obj.get(0, 10, 18).is_none());
    }

    #[test]
    fn tutorial_object_reveal_matches_java_receiver_and_scene_guards() {
        let mut cache = Cache::default();
        cache.objs.resize_with(2, Default::default);
        let mut client = client_with_cache(cache);
        client.self_slot = 7;
        client.zone_update_x = 8;
        client.zone_update_z = 16;
        // Java 8652-8657: tile (2,3), count 4, object 1, receiver 8.
        let bytes = [163, 132, 0, 0, 129, 0, 136];
        let generation = client.gens.scene;
        for len in 0..bytes.len() {
            let mut packet = Packet::new(bytes[..len].to_vec());
            assert!(client.dispatch_packet_377(106, &mut packet).is_err());
            assert_eq!(packet.pos, 0);
            assert_eq!(client.gens.scene, generation);
            assert!(client.ground_obj.get(0, 10, 19).is_none());
        }
        for invalid in [
            vec![163, 132, 0, 0, 130, 0, 136],   // missing object 2
            vec![163, 132, 0, 0, 129, 255, 126], // invalid receiver 65534
        ] {
            let mut packet = Packet::new(invalid);
            assert!(client.dispatch_packet_377(106, &mut packet).is_err());
            assert_eq!(packet.pos, 0);
            assert_eq!(client.gens.scene, generation);
            assert!(client.ground_obj.get(0, 10, 19).is_none());
        }
        let mut packet = Packet::new(bytes.to_vec());
        client.dispatch_packet_377(106, &mut packet).unwrap();
        assert_eq!(packet.pos, bytes.len());
        assert_eq!(client.gens.scene, generation + 1);
        assert_eq!(
            client
                .world
                .as_deref()
                .unwrap()
                .ground_object_at(0, 10, 19)
                .unwrap()
                .top,
            Some((1, 4))
        );
        // The owner already sees the private object. Do not duplicate it.
        let mut owner = Packet::new(vec![163, 137, 0, 0, 129, 0, 135]);
        client.dispatch_packet_377(106, &mut owner).unwrap();
        assert_eq!(owner.pos, bytes.len());
        let objects = client.ground_obj.get_mut(0, 10, 19).unwrap();
        let obj = objects.head().unwrap();
        assert_eq!((obj.id, obj.count), (1, 4));
        assert!(objects.next_node().is_none());
        // Java compares the broadcast sentinel with the PID like any receiver.
        let mut broadcast = Packet::new(vec![163, 137, 0, 0, 129, 255, 127]);
        client.dispatch_packet_377(106, &mut broadcast).unwrap();
        assert_eq!(broadcast.pos, bytes.len());
        let objects = client.ground_obj.get_mut(0, 10, 19).unwrap();
        let mut counts = Vec::new();
        let mut node = objects.head();
        while let Some(obj) = node {
            assert_eq!(obj.id, 1);
            counts.push(obj.count);
            node = objects.next_node();
        }
        counts.sort_unstable();
        assert_eq!(counts, [4, 9]);
        client.zone_update_x = 103;
        client.zone_update_z = 103;
        let mut outside = Packet::new(bytes.to_vec());
        client.dispatch_packet_377(106, &mut outside).unwrap();
        assert_eq!(outside.pos, bytes.len());
        assert!(client.ground_obj.get(0, 103, 103).is_none());
    }

    #[test]
    fn tutorial_enclosed_object_reveal_validates_whole_observed_batch() {
        let mut cache = Cache::default();
        cache.objs.resize_with(2531, Default::default);
        let mut client = client_with_cache(cache);
        client.self_slot = 7;
        client.zone_update_x = 8;
        client.zone_update_z = 16;
        // Reconstructed from the decoded live frame: origin (64,64), tile
        // (5,6), two count-1 objects 2530/2134, receiver 2. Not a raw capture.
        let bytes = [
            64, 192, 106, 214, 129, 0, 9, 98, 0, 130, 106, 214, 129, 0, 8, 214, 0, 130,
        ];
        let mut invalid_object = bytes;
        invalid_object[14] = 10;
        let mut invalid_receiver = bytes;
        invalid_receiver[16] = 8;
        invalid_receiver[17] = 128;
        let generation = client.gens.scene;
        for invalid in [
            bytes[..17].to_vec(),
            invalid_object.to_vec(),
            invalid_receiver.to_vec(),
        ] {
            let mut packet = Packet::new(invalid);
            assert!(client.dispatch_packet_377(183, &mut packet).is_err());
            assert_eq!(packet.pos, 0);
            assert_eq!(client.gens.scene, generation);
            assert_eq!((client.zone_update_x, client.zone_update_z), (8, 16));
            assert!(client.ground_obj.get(0, 69, 70).is_none());
        }
        let mut packet = Packet::new(bytes.to_vec());
        client.dispatch_packet_377(183, &mut packet).unwrap();
        assert_eq!(packet.pos, bytes.len());
        assert_eq!((client.zone_update_x, client.zone_update_z), (64, 64));
        assert_eq!(client.gens.scene, generation + 1);
        let objects = client.ground_obj.get_mut(0, 69, 70).unwrap();
        let mut values = Vec::new();
        let mut node = objects.head();
        while let Some(obj) = node {
            values.push((obj.id, obj.count));
            node = objects.next_node();
        }
        values.sort_unstable();
        assert_eq!(values, [(2134, 1), (2530, 1)]);
        assert!(client
            .world
            .as_deref()
            .unwrap()
            .ground_object_at(0, 69, 70)
            .is_some());
    }

    #[test]
    fn enclosed_firemaking_batch_rejects_late_invalid_and_unknown_children() {
        let mut cache = Cache::default();
        cache.objs.push(Default::default());
        let mut client = client_with_cache(cache);
        for suffix in [
            vec![107, 0, 1, 221, 0, 129], // invalid second object
            vec![60],                     // unknown enclosed opcode
        ] {
            let mut batch = vec![8, 144, 107, 0, 0, 221, 0, 129];
            batch.extend(suffix);
            let mut packet = Packet::new(batch);
            let generation = client.gens.scene;
            assert!(client.dispatch_packet_377(183, &mut packet).is_err());
            assert_eq!(packet.pos, 0);
            assert_eq!(client.gens.scene, generation);
            assert_eq!((client.zone_update_x, client.zone_update_z), (0, 0));
            assert!(client.ground_obj.get(0, 10, 19).is_none());
        }
        let mut packet = Packet::new(vec![8, 144, 107, 0, 0, 221, 0, 129, 208, 0, 128, 163]);
        client.dispatch_packet_377(183, &mut packet).unwrap();
        assert_eq!((client.zone_update_x, client.zone_update_z), (8, 16));
        assert!(client.ground_obj.get(0, 10, 19).is_none());
        assert!(client
            .world
            .as_deref()
            .unwrap()
            .ground_object_at(0, 10, 19)
            .is_none());
    }

    #[test]
    fn chef_player_dialogue_head_matches_java_hash_and_validates_before_apply() {
        let mut client = client();
        client.set_iface(301, IfType::default());
        let player = client.local_player.as_mut().unwrap();
        player.appearance[11] = 257;
        player.appearance[8] = 258;
        player.appearance[0] = 259;
        player.appearance[1] = 260;
        player.colour[0] = 2;
        player.colour[4] = 3;
        let mut packet = Packet::new(vec![173, 1]);
        let generation = client.gens.iface;
        client.dispatch_packet_377(255, &mut packet).unwrap();
        assert_eq!(packet.pos, 2);
        assert_eq!(client.gens.iface, generation + 1);
        let component = client.if_(301).unwrap();
        assert_eq!((component.model1_type, component.model1_id), (3, 79014180));
        client.local_player.as_mut().unwrap().transmog = Some(943);
        let mut packet = Packet::new(vec![173, 1]);
        client.dispatch_packet_377(255, &mut packet).unwrap();
        assert_eq!(client.if_(301).unwrap().model1_id, 305420839);
        let generation = client.gens.iface;
        for bytes in [vec![173], vec![128, 255]] {
            let mut invalid = Packet::new(bytes);
            assert!(client.dispatch_packet_377(255, &mut invalid).is_err());
            assert_eq!(invalid.pos, 0);
            assert_eq!(client.gens.iface, generation);
            assert_eq!(client.if_(301).unwrap().model1_id, 305420839);
        }
        client.local_player = None;
        let mut invalid = Packet::new(vec![173, 1]);
        assert!(client.dispatch_packet_377(255, &mut invalid).is_err());
        assert_eq!(invalid.pos, 0);
        assert_eq!(client.gens.iface, generation);
        assert_eq!(client.if_(301).unwrap().model1_id, 305420839);
    }

    #[test]
    fn open_chat_unloads_replaced_layers_but_retains_inventory_and_same_chat() {
        let mut client = client();
        for (id, layer, kind) in [
            (200, -1, ComponentType::TYPE_LAYER),
            (201, 200, ComponentType::TYPE_TEXT),
            (202, 200, ComponentType::TYPE_INV),
            (210, -1, ComponentType::TYPE_LAYER),
            (211, 210, ComponentType::TYPE_MODEL),
            (220, -1, ComponentType::TYPE_LAYER),
            (221, 220, ComponentType::TYPE_TEXT),
            (300, -1, ComponentType::TYPE_LAYER),
            (301, 300, ComponentType::TYPE_TEXT),
        ] {
            client.set_iface(
                id,
                IfType {
                    id: id as i32,
                    layer_id: layer,
                    r#type: kind,
                    ..Default::default()
                },
            );
            client.iface_mut(id).unwrap().text = format!("decoded {id}");
        }
        client.iface_mut(202).unwrap().link_obj_type = Some(vec![0, 0]);
        client.iface_mut(202).unwrap().link_obj_number = Some(vec![0, 0]);
        Arc::get_mut(&mut client.cache).unwrap().revision_377 =
            Some(Box::new(crate::config::CacheRevision377 {
                config: Default::default(),
                interfaces: crate::config::runtime_377::InterfaceFields377 {
                    client_code_layers: Default::default(),
                    type1_fields: Vec::new(),
                    null_string_masks: Vec::new(),
                    initial_overlays: client.ifaces_mut.as_ref().clone(),
                },
            }));
        for id in [201, 211, 221, 301] {
            let com = client.iface_mut(id).unwrap();
            com.text = "live change".into();
            com.anim_frame = 8;
            com.anim_cycle = 9;
            com.model1_id = 55;
            com.hide = true;
        }
        client.iface_mut(202).unwrap().link_obj_type = Some(vec![11, 22]);
        client.main_modal_id = 200;
        client.side_modal_id = 210;
        client.chat_modal_id = 220;
        let mut open = Packet::new(vec![1, 44]);
        client.dispatch_packet_377(109, &mut open).unwrap();
        assert_eq!(client.chat_modal_id, 300);
        assert_eq!((client.main_modal_id, client.side_modal_id), (-1, -1));
        for id in [201, 211, 221] {
            let com = client.if_(id).unwrap();
            assert_eq!(com.text, format!("decoded {id}"));
            assert_eq!((com.anim_frame, com.anim_cycle, com.model1_id), (0, 0, 0));
            assert!(!com.hide);
        }
        assert_eq!(
            client.if_(202).unwrap().link_obj_type.as_deref(),
            Some(&[11, 22][..])
        );
        assert_eq!(client.if_(301).unwrap().text, "live change");
        let mut same = Packet::new(vec![1, 44]);
        client.dispatch_packet_377(109, &mut same).unwrap();
        assert_eq!(client.if_(301).unwrap().text, "live change");
        let mut reopen = Packet::new(vec![0, 220]);
        client.dispatch_packet_377(109, &mut reopen).unwrap();
        assert_eq!(client.if_(301).unwrap().text, "decoded 301");
        assert_eq!(client.if_(221).unwrap().text, "decoded 221");
    }

    #[test]
    fn close_button_377_unloads_layers_and_preserves_inventory() {
        let mut client = client();
        for (id, layer, kind) in [
            (200, -1, ComponentType::TYPE_LAYER),
            (201, 200, ComponentType::TYPE_TEXT),
            (202, 200, ComponentType::TYPE_INV),
            (210, -1, ComponentType::TYPE_LAYER),
            (211, 210, ComponentType::TYPE_MODEL),
            (220, -1, ComponentType::TYPE_LAYER),
            (221, 220, ComponentType::TYPE_TEXT),
        ] {
            client.set_iface(
                id,
                IfType {
                    id: id as i32,
                    layer_id: layer,
                    r#type: kind,
                    ..Default::default()
                },
            );
            client.iface_mut(id).unwrap().text = format!("decoded {id}");
        }
        Arc::get_mut(&mut client.cache).unwrap().revision_377 =
            Some(Box::new(crate::config::CacheRevision377 {
                config: Default::default(),
                interfaces: crate::config::runtime_377::InterfaceFields377 {
                    client_code_layers: Default::default(),
                    type1_fields: Vec::new(),
                    null_string_masks: Vec::new(),
                    initial_overlays: client.ifaces_mut.as_ref().clone(),
                },
            }));
        for id in [201, 211, 221] {
            let com = client.iface_mut(id).unwrap();
            com.text = "server override".into();
            com.hide = true;
            com.anim_frame = 8;
            com.anim_cycle = 9;
            com.model1_id = 55;
        }
        client.iface_mut(202).unwrap().link_obj_type = Some(vec![11, 22]);
        client.main_modal_id = 200;
        client.side_modal_id = 210;
        client.chat_modal_id = 220;
        client.dialog_input_open = true;
        client.resumed_pause_button = true;
        client.redraw_side = false;
        client.redraw_icons = false;
        client.redraw_chat = false;
        client.menu_action[0] = crate::client::MiniMenuAction::CLOSE_BUTTON;
        client.doAction(0);
        assert_eq!(
            (
                client.main_modal_id,
                client.side_modal_id,
                client.chat_modal_id
            ),
            (-1, -1, -1)
        );
        assert!(client.redraw_side && client.redraw_icons && client.redraw_chat);
        assert!(!client.resumed_pause_button);
        assert!(
            !client.dialog_input_open,
            "the common menu-action prologue closes the count prompt"
        );
        assert_eq!(&client.out.data()[..client.out.pos], &[110]);
        for id in [201, 211, 221] {
            let com = client.if_(id).unwrap();
            assert_eq!(com.text, format!("decoded {id}"));
            assert!(!com.hide);
            assert_eq!((com.anim_frame, com.anim_cycle, com.model1_id), (0, 0, 0));
        }
        assert_eq!(
            client.if_(202).unwrap().link_obj_type.as_deref(),
            Some(&[11, 22][..])
        );
    }

    #[test]
    fn close_button_377_resets_continue_only_for_side_or_chat_layers() {
        for (side, chat, main) in [
            (-1, -1, -1),
            (-1, -1, 200),
            (210, -1, -1),
            (-1, 220, -1),
            (210, 220, 200),
        ] {
            let mut client = client();
            client.side_modal_id = side;
            client.chat_modal_id = chat;
            client.main_modal_id = main;
            client.resumed_pause_button = true;
            client.menu_action[0] = crate::client::MiniMenuAction::CLOSE_BUTTON;
            client.doAction(0);
            assert_eq!(client.resumed_pause_button, side == -1 && chat == -1);
        }
        // Java 289 also retains the debounce when no side/chat modal closes.
        let mut client = client();
        client.revision = crate::client::ClientRevision::R289;
        client.resumed_pause_button = true;
        client.menu_action[0] = crate::client::MiniMenuAction::CLOSE_BUTTON;
        client.doAction(0);
        assert!(client.resumed_pause_button);
    }

    #[test]
    fn late_text_packet_invalidates_only_its_visible_cached_layer() {
        let mut client = client();
        client.side_icon[3] = 300;
        client.active_icon = 3;
        client.chat_modal_id = 400;
        client.tut_com_id = 500;
        let bytes = [173, 1, b't', b'i', b'n', 10]; // component 301, Java g2_alt3.
        for (layer, side, chat) in [
            (300, true, false),
            (400, false, true),
            (500, false, true),
            (600, false, false),
        ] {
            client.set_iface(
                301,
                IfType {
                    layer_id: layer,
                    ..Default::default()
                },
            );
            client.redraw_side = false;
            client.redraw_chat = false;
            let generation = client.gens.iface;
            let mut packet = Packet::new(bytes.to_vec());
            client.dispatch_packet_377(232, &mut packet).unwrap();
            assert_eq!(client.if_(301).unwrap().text, "tin");
            assert_eq!((client.redraw_side, client.redraw_chat), (side, chat));
            assert_eq!(client.gens.iface, generation + 1);
        }
        client.redraw_chat = false;
        client.redraw_side = false;
        let generation = client.gens.iface;
        for len in 0..bytes.len() {
            let mut packet = Packet::new(bytes[..len].to_vec());
            assert!(client.dispatch_packet_377(232, &mut packet).is_err());
            assert_eq!(packet.pos, 0);
            assert_eq!(client.if_(301).unwrap().text, "tin");
            assert!(!client.redraw_chat && !client.redraw_side);
            assert_eq!(client.gens.iface, generation);
        }
    }

    #[test]
    fn survival_inventory_full_partial_and_validation_are_transactional() {
        let mut cache = Cache::default();
        cache.objs.resize_with(2, Default::default);
        let mut client = client_with_cache(cache);
        client.set_iface(300, IfType::default());
        let inv = client.iface_mut(300).unwrap();
        inv.link_obj_type = Some(vec![9; 3]);
        inv.link_obj_number = Some(vec![9; 3]);
        // Java 8065-8085: LE biased IDs, negated quantities, LE large count.
        let mut full = Packet::new(vec![1, 44, 0, 2, 129, 0, 255, 130, 0, 1, 244, 1, 0, 0]);
        client.dispatch_packet_377(206, &mut full).unwrap();
        assert_eq!(
            client.if_(300).unwrap().link_obj_type.as_deref(),
            Some(&[1, 2, 0][..])
        );
        assert_eq!(
            client.if_(300).unwrap().link_obj_number.as_deref(),
            Some(&[1, 500, 0][..])
        );
        let generation = client.gens.inv;
        let mut partial = Packet::new(vec![1, 44, 2, 0, 2, 4]);
        client.dispatch_packet_377(134, &mut partial).unwrap();
        assert_eq!(
            client.if_(300).unwrap().link_obj_type.as_deref(),
            Some(&[1, 2, 2][..])
        );
        assert_eq!(
            client.if_(300).unwrap().link_obj_number.as_deref(),
            Some(&[1, 500, 4][..])
        );
        assert!(client.gens.inv > generation);
        let generation = client.gens.inv;
        let mut invalid = Packet::new(vec![1, 44, 0, 0, 2, 9, 2, 0, 3, 1]);
        assert!(client.dispatch_packet_377(134, &mut invalid).is_err());
        assert_eq!(invalid.pos, 0);
        assert_eq!(client.gens.inv, generation);
        assert_eq!(
            client.if_(300).unwrap().link_obj_number.as_deref(),
            Some(&[1, 500, 4][..])
        );
    }

    #[test]
    fn survival_object_display_angles_and_tab_flash_match_java() {
        let mut cache = Cache::default();
        cache.objs.push(ObjType {
            xan2d: 100,
            yan2d: 200,
            zoom2d: 2000,
            ..Default::default()
        });
        let mut client = client_with_cache(cache);
        client.set_iface(301, IfType::default());
        let mut object = Packet::new(vec![0, 250, 0, 0, 173, 1]);
        client.dispatch_packet_377(21, &mut object).unwrap();
        let mut position = Packet::new(vec![10, 0, 236, 255, 1, 45]);
        client.dispatch_packet_377(166, &mut position).unwrap();
        assert_eq!(
            (client.if_(301).unwrap().x, client.if_(301).unwrap().y),
            (-20, 10)
        );
        let com = client.if_(301).unwrap();
        assert_eq!((com.model1_type, com.model1_id), (4, 0));
        assert_eq!(
            (com.model_xan, com.model_yan, com.model_zoom),
            (100, 200, 800)
        );
        let mut angle = Packet::new(vec![1, 172, 173, 1, 3, 104, 144, 1]);
        client.dispatch_packet_377(186, &mut angle).unwrap();
        let com = client.if_(301).unwrap();
        assert_eq!(
            (com.model_xan, com.model_yan, com.model_zoom),
            (300, 400, 1000)
        );
        let mut invalid = Packet::new(vec![0, 0, 0, 0, 173, 1]);
        assert!(client.dispatch_packet_377(21, &mut invalid).is_err());
        assert_eq!(client.if_(301).unwrap().model_zoom, 1000);
        client.active_icon = 3;
        let mut flash = Packet::new(vec![3]);
        client.dispatch_packet_377(238, &mut flash).unwrap();
        assert_eq!((client.active_icon, client.tut_flash_icon), (1, 3));
        assert!(client.redraw_side);
    }

    fn stopped_ondemand() -> OnDemand {
        use std::io::Write;
        // A whole-compressed versionlist keeps the actual OnDemand reference
        // validator in the packet path without a cache or network dependency.
        let files: [(&str, &[u8]); 8] = [
            ("model_version", &[0, 1]),
            ("anim_version", &[0, 1]),
            ("midi_version", &[0, 1]),
            ("map_version", &[0, 1]),
            ("model_crc", &[0; 4]),
            ("anim_crc", &[0; 4]),
            ("midi_crc", &[0; 4]),
            ("map_crc", &[0; 4]),
        ];
        let mut body = Packet::new(vec![0; 256]);
        body.p2(files.len() as i32);
        for (name, data) in files {
            body.p4(JagFile::gen_hash(name));
            body.p3(data.len() as i32);
            body.p3(data.len() as i32);
        }
        for (_, data) in files {
            body.pdata(data, 0, data.len());
        }
        let mut encoder = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::best());
        encoder.write_all(&body.data()[..body.pos]).unwrap();
        let compressed = encoder.finish().unwrap();
        let mut archive = Packet::new(vec![0; compressed.len() + 6]);
        archive.p3(body.pos as i32);
        archive.p3((compressed.len() - 4) as i32);
        archive.pdata(&compressed[4..], 0, compressed.len() - 4);
        let versionlist = JagFile::new(archive.data()[..archive.pos].to_vec());
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut od = OnDemand::new_with_revision(
            &versionlist,
            "127.0.0.1",
            listener.local_addr().unwrap().port(),
            "",
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
            ClientRevision::R377,
        )
        .unwrap();
        od.stop(); // Retain tables and the client queue, without a worker.
        od
    }

    #[test]
    fn quest_jingle_validates_then_obeys_java_lowmem_and_mute_guards() {
        let mut client = client();
        client.on_demand = Some(stopped_ondemand());
        client.midi_song = 7;
        client.next_midi_song = 8;
        client.next_music_delay = 9;
        client.midi_fading = true;
        let bytes = [0, 0, 0x34, 0x12, 0x56]; // song 0, delay 0x123456.
        for invalid in (0..bytes.len())
            .map(|len| bytes[..len].to_vec())
            .chain([vec![1, 0, 0x34, 0x12, 0x56]])
        {
            let mut packet = Packet::new(invalid);
            assert!(client.dispatch_packet_377(249, &mut packet).is_err());
            assert_eq!(packet.pos, 0);
            assert_eq!((client.midi_song, client.next_music_delay), (7, 9));
            assert!(client.midi_fading);
            assert_eq!(client.on_demand.as_ref().unwrap().remaining(), 0);
        }
        for (lowmem, active) in [(true, true), (false, false)] {
            client.config.lowmem = lowmem;
            client.midi_active = active;
            let mut packet = Packet::new(bytes.to_vec());
            client.dispatch_packet_377(249, &mut packet).unwrap();
            assert_eq!(packet.pos, bytes.len());
            assert_eq!((client.midi_song, client.next_music_delay), (7, 9));
            assert!(client.midi_fading);
            assert_eq!(client.on_demand.as_ref().unwrap().remaining(), 0);
        }
        client.config.lowmem = false;
        client.midi_active = true;
        let mut packet = Packet::new(bytes.to_vec());
        client.dispatch_packet_377(249, &mut packet).unwrap();
        assert_eq!(packet.pos, bytes.len());
        assert_eq!(client.midi_song, 0);
        assert_eq!(client.next_music_delay, 0x123456);
        assert_eq!(client.next_midi_song, 8);
        assert!(!client.midi_fading);
        assert_eq!(client.on_demand.as_ref().unwrap().remaining(), 1);
    }

    #[test]
    fn synth_sound_respects_java_lowmem_and_sentinel_branches() {
        let mut client = client();
        let mut quiet = Packet::new(vec![0, 0, 1, 0, 18]);
        client.dispatch_packet_377(26, &mut quiet).unwrap();
        assert_eq!(client.wave_count, 0);
        client.config.lowmem = false;
        client.wave_enabled = true;
        Arc::make_mut(&mut client.jagfx.delays)[0] = 7;
        let mut sound = Packet::new(vec![0, 0, 2, 0, 18]);
        client.dispatch_packet_377(26, &mut sound).unwrap();
        assert_eq!(client.wave_count, 1);
        assert_eq!(
            (
                client.wave_ids[0],
                client.wave_loops[0],
                client.wave_delay[0]
            ),
            (0, 2, 25)
        );
        client.config.lowmem = true;
        client.wave_enabled = false;
        let mut sentinel = Packet::new(vec![255, 255, 1, 255, 255]);
        client.dispatch_packet_377(26, &mut sentinel).unwrap();
        assert_eq!(client.wave_count, 2);
        assert_eq!((client.wave_ids[1], client.wave_delay[1]), (-1, 0));
    }

    #[test]
    fn dialogue_pages_apply_heads_animation_text_and_reset_continue_latch() {
        let mut cache = Cache::default();
        cache.npcs.push(Default::default());
        cache.seqs.push(Default::default());
        let mut client = client_with_cache(cache);

        let page = IfType {
            children: Some(vec![301]),
            ..Default::default()
        };
        client.set_iface(300, page);
        client.set_iface(301, IfType::default());
        client.set_iface(302, IfType::default());
        client.set_iface(303, IfType::default());
        client.iface_mut(301).unwrap().model_anim = 7;
        client.iface_mut(301).unwrap().anim_frame = 4;
        client.iface_mut(301).unwrap().anim_cycle = 5;

        let mut head = Packet::new(vec![0, 128, 45, 1]);
        client.dispatch_packet_377(162, &mut head).unwrap();
        let mut animation = Packet::new(vec![173, 1, 0, 128]);
        client.dispatch_packet_377(2, &mut animation).unwrap();
        let mut text =
            Packet::new([vec![174, 1], b"Hello, adventurer!".to_vec(), vec![10]].concat());
        client.dispatch_packet_377(232, &mut text).unwrap();
        let mut hide = Packet::new(vec![1, 1, 45]);
        client.dispatch_packet_377(82, &mut hide).unwrap();

        let component = client.iface_mut(301).unwrap();
        assert_eq!((component.model1_type, component.model1_id), (2, 0));
        assert_eq!(
            (
                component.model_anim,
                component.anim_frame,
                component.anim_cycle
            ),
            (0, 0, 0)
        );
        assert!(client.iface_mut(301).unwrap().hide);
        assert_eq!(client.iface_mut(302).unwrap().text, "Hello, adventurer!");

        client.iface_mut(301).unwrap().anim_frame = 8;
        client.iface_mut(301).unwrap().anim_cycle = 9;
        client.main_modal_id = 40;
        client.side_modal_id = 41;
        client.chat_modal_id = 42;
        client.resumed_pause_button = true;
        let iface_generation = client.gens.iface;
        let mut first_page = Packet::new(vec![1, 44]);
        client.dispatch_packet_377(109, &mut first_page).unwrap();
        assert_eq!(client.chat_modal_id, 300);
        assert_eq!(client.main_modal_id, -1);
        assert_eq!(client.side_modal_id, -1);
        assert!(!client.resumed_pause_button);
        assert_eq!(client.gens.iface, iface_generation + 1);
        let component = client.iface_mut(301).unwrap();
        assert_eq!((component.model1_type, component.model1_id), (2, 0));
        assert_eq!(
            (
                component.model_anim,
                component.anim_frame,
                component.anim_cycle
            ),
            (0, 0, 0)
        );

        client.resumed_pause_button = true;
        let mut second_page = Packet::new(vec![1, 47]);
        client.dispatch_packet_377(109, &mut second_page).unwrap();
        assert_eq!(client.chat_modal_id, 303);
        assert!(!client.resumed_pause_button);
    }

    #[test]
    fn invalid_dialogue_resource_fails_before_any_mutation() {
        let mut cache = Cache::default();
        cache.npcs.push(Default::default());
        let mut client = client_with_cache(cache);
        client.set_iface(301, IfType::default());
        let component = client.iface_mut(301).unwrap();
        component.model1_type = 4;
        component.model1_id = 55;
        component.model_anim = 7;
        component.anim_frame = 8;
        component.anim_cycle = 9;
        client.main_modal_id = 40;
        client.side_modal_id = 41;
        client.chat_modal_id = 42;
        client.resumed_pause_button = true;
        client.ptype = 73;
        let iface_generation = client.gens.iface;

        let mut invalid_head = Packet::new(vec![0, 129, 45, 1]);
        assert!(client.dispatch_packet_377(162, &mut invalid_head).is_err());

        let component = client.iface_mut(301).unwrap();
        assert_eq!((component.model1_type, component.model1_id), (4, 55));
        assert_eq!(
            (
                component.model_anim,
                component.anim_frame,
                component.anim_cycle
            ),
            (7, 8, 9)
        );
        assert_eq!(client.main_modal_id, 40);
        assert_eq!(client.side_modal_id, 41);
        assert_eq!(client.chat_modal_id, 42);
        assert!(client.resumed_pause_button);
        assert_eq!(client.ptype, 73);
        assert_eq!(invalid_head.pos, 0);
        assert_eq!(client.gens.iface, iface_generation);
    }

    #[test]
    fn quest_colour_decodes_validates_then_applies_java_rgb555() {
        let mut client = client();
        client.set_iface(301, IfType::default());
        client.iface_mut(301).unwrap().colour = 7;
        let generation = client.gens.iface;
        // IF_SETCOLOUR: component BE, RGB555 BE with biased low byte.
        let mut valid = Packet::new(vec![1, 45, 0x7c, 0x80]);
        client.dispatch_packet_377(218, &mut valid).unwrap();
        assert_eq!(client.if_(301).unwrap().colour, 0xf80000);
        assert_eq!(valid.pos, 4);
        assert_eq!(client.gens.iface, generation + 1);
        let mut channels = Packet::new(vec![1, 45, 0x04, 0xc3]);
        client.dispatch_packet_377(218, &mut channels).unwrap();
        assert_eq!(client.if_(301).unwrap().colour, 0x081018);
        let generation = client.gens.iface;
        for bytes in [vec![1, 46, 0x7c, 0x80], vec![1, 45, 0x7c]] {
            let mut invalid = Packet::new(bytes);
            assert!(client.dispatch_packet_377(218, &mut invalid).is_err());
            assert_eq!(invalid.pos, 0);
            assert_eq!(client.if_(301).unwrap().colour, 0x081018);
            assert_eq!(client.gens.iface, generation);
        }
    }

    #[test]
    fn bank_main_side_validates_both_components_before_opening() {
        let mut client = client();
        client.set_iface(301, IfType::default());
        client.set_iface(302, IfType::default());
        client.main_modal_id = 17;
        client.side_modal_id = 18;
        client.chat_modal_id = 19;
        client.dialog_input_open = true;
        client.resumed_pause_button = true;
        let generation = client.gens.iface;
        for bytes in [vec![1, 173, 175, 1], vec![1, 173, 174]] {
            let mut invalid = Packet::new(bytes);
            assert!(client.dispatch_packet_377(128, &mut invalid).is_err());
            assert_eq!(invalid.pos, 0);
            assert_eq!(
                (
                    client.main_modal_id,
                    client.side_modal_id,
                    client.chat_modal_id
                ),
                (17, 18, 19)
            );
            assert!(client.resumed_pause_button && client.dialog_input_open);
            assert_eq!(client.gens.iface, generation);
        }
        let mut valid = Packet::new(vec![1, 173, 174, 1]);
        client.dispatch_packet_377(128, &mut valid).unwrap();
        assert_eq!(
            (
                client.main_modal_id,
                client.side_modal_id,
                client.chat_modal_id
            ),
            (301, 302, -1)
        );
        assert!(!client.dialog_input_open && !client.resumed_pause_button);
        assert!(client.redraw_chat && client.redraw_side && client.redraw_icons);
        assert_eq!(client.gens.iface, generation + 1);
    }

    #[test]
    fn bank_scroll_clamps_and_non_layer_is_unchanged() {
        let mut client = client();
        client.set_iface(
            301,
            IfType {
                r#type: ComponentType::TYPE_LAYER,
                height: 100,
                ..Default::default()
            },
        );
        client.iface_mut(301).unwrap().scroll_height = 300;
        for (wire, expected) in [(150, 150), (500, 200)] {
            let mut packet = Packet::new(vec![
                1,
                45,
                (wire as u8).wrapping_add(128),
                (wire >> 8) as u8,
            ]);
            client.dispatch_packet_377(200, &mut packet).unwrap();
            assert_eq!(client.if_(301).unwrap().scroll_pos, expected);
        }
        let generation = client.gens.iface;
        for bytes in [vec![1, 46, 128, 0], vec![1, 45, 128]] {
            let mut packet = Packet::new(bytes);
            assert!(client.dispatch_packet_377(200, &mut packet).is_err());
            assert_eq!(packet.pos, 0);
            assert_eq!(client.gens.iface, generation);
            assert_eq!(client.if_(301).unwrap().scroll_pos, 200);
        }
        client.set_iface(302, IfType::default());
        client.iface_mut(302).unwrap().scroll_pos = 27;
        client
            .dispatch_packet_377(200, &mut Packet::new(vec![1, 46, 128, 0]))
            .unwrap();
        assert_eq!(client.if_(302).unwrap().scroll_pos, 27);
    }

    #[test]
    fn smithing_inventory_stop_clears_ids_but_keeps_java_counts() {
        let mut client = client();
        client.set_iface(301, IfType::default());
        let inventory = client.iface_mut(301).unwrap();
        inventory.link_obj_type = Some(vec![2, 3]);
        inventory.link_obj_number = Some(vec![7, 8]);
        let generation = client.gens.inv;
        for bytes in [vec![46, 1], vec![45]] {
            let mut packet = Packet::new(bytes);
            assert!(client.dispatch_packet_377(219, &mut packet).is_err());
            assert_eq!(packet.pos, 0);
            assert_eq!(client.gens.inv, generation);
            assert_eq!(
                client.if_(301).unwrap().link_obj_type.as_deref(),
                Some(&[2, 3][..])
            );
        }
        let mut packet = Packet::new(vec![45, 1]);
        client.dispatch_packet_377(219, &mut packet).unwrap();
        assert_eq!(packet.pos, 2);
        assert_eq!(
            client.if_(301).unwrap().link_obj_type.as_deref(),
            Some(&[0, 0][..])
        );
        assert_eq!(
            client.if_(301).unwrap().link_obj_number.as_deref(),
            Some(&[7, 8][..])
        );
        assert_eq!(client.gens.inv, generation + 1);
    }

    /// Loc 0 placed flat at ground height 0 with info 0.
    fn spinning_loc() -> Placement {
        Placement {
            y: 0,
            typecode: 0x40000000,
            typecode2: 0,
            heights: CornerHeights {
                sw: 0,
                se: 0,
                ne: 0,
                nw: 0,
            },
        }
    }

    fn spinning_scene() -> Client {
        let mut cache = Cache::default();
        cache.seqs.resize_with(2, Default::default);
        let mut client = client_with_cache(cache);
        client.zone_update_x = 8;
        client.zone_update_z = 16;
        client.groundh_mut()[0][12][19] = 100;
        client.groundh_mut()[0][13][19] = 200;
        client.groundh_mut()[0][13][20] = 300;
        client.groundh_mut()[0][12][20] = 400;
        client
            .world
            .as_deref_mut()
            .unwrap()
            .set_wall(0, 12, 19, 1, 2, &spinning_loc());
        let decor = DecorGeometry {
            offset: (0, 0),
            angle: 0,
            wshape: 0,
        };
        client
            .world
            .as_deref_mut()
            .unwrap()
            .set_decor(0, 12, 19, decor, &spinning_loc());
        assert!(client.world.as_deref_mut().unwrap().add_scenery(
            0,
            12,
            19,
            SceneryFootprint::SINGLE_TILE,
            &spinning_loc(),
        ));
        client
            .world
            .as_deref_mut()
            .unwrap()
            .set_ground_decor(0, 12, 19, &spinning_loc());
        client
    }

    #[test]
    fn spinning_loc_animation_applies_java_shapes_angles_heights_and_stamps() {
        let mut client = spinning_scene();
        for (shape, angle) in [(2, 3), (7, 2), (11, 1), (22, 2)] {
            let generation = client.gens.scene;
            let layer = LOC_SHAPE_TO_LAYER[shape as usize];
            let stamp = if layer == LocLayer::GROUND {
                client
                    .world
                    .as_deref()
                    .unwrap()
                    .get_scene(0, 12, 19)
                    .unwrap()
                    .model_stamp
            } else {
                client
                    .world
                    .as_deref()
                    .unwrap()
                    .loc_model_stamp(0, 12, 19, layer)
            };
            // Java 8668-8716: BE sequence, +128 shape/angle byte, raw tile.
            let info = ((shape << 2) | angle) as u8;
            let mut packet = Packet::new(vec![0, 1, info.wrapping_add(128), 0x43]);
            client.dispatch_packet_377(142, &mut packet).unwrap();
            let actual = match layer {
                LocLayer::WALL => {
                    let wall = client
                        .world
                        .as_deref()
                        .unwrap()
                        .get_wall(0, 12, 19)
                        .unwrap();
                    (
                        wall.anim_seq,
                        wall.anim_shape,
                        wall.anim_angle,
                        wall.h_sw,
                        wall.h_se,
                        wall.h_ne,
                        wall.h_nw,
                    )
                }
                LocLayer::WALL_DECOR => {
                    let decor = client
                        .world
                        .as_deref()
                        .unwrap()
                        .get_decor(0, 12, 19)
                        .unwrap();
                    (
                        decor.anim_seq,
                        decor.anim_shape,
                        decor.anim_angle,
                        decor.h_sw,
                        decor.h_se,
                        decor.h_ne,
                        decor.h_nw,
                    )
                }
                LocLayer::GROUND => {
                    let scene = client
                        .world
                        .as_deref()
                        .unwrap()
                        .get_scene(0, 12, 19)
                        .unwrap();
                    (
                        scene.anim_seq,
                        scene.anim_shape,
                        scene.anim_angle,
                        scene.h_sw,
                        scene.h_se,
                        scene.h_ne,
                        scene.h_nw,
                    )
                }
                LocLayer::GROUND_DECOR => {
                    let decor = client.world.as_deref().unwrap().get_gd(0, 12, 19).unwrap();
                    (
                        decor.anim_seq,
                        decor.anim_shape,
                        decor.anim_angle,
                        decor.h_sw,
                        decor.h_se,
                        decor.h_ne,
                        decor.h_nw,
                    )
                }
                _ => unreachable!(),
            };
            let expected_shape = match layer {
                LocLayer::WALL_DECOR => 4,
                LocLayer::GROUND => 10,
                _ => shape,
            };
            let expected_angle = if layer == LocLayer::WALL_DECOR {
                0
            } else {
                angle
            };
            assert_eq!(
                actual,
                (1, expected_shape, expected_angle, 100, 200, 300, 400)
            );
            let next_stamp = if layer == LocLayer::GROUND {
                client
                    .world
                    .as_deref()
                    .unwrap()
                    .get_scene(0, 12, 19)
                    .unwrap()
                    .model_stamp
            } else {
                client
                    .world
                    .as_deref()
                    .unwrap()
                    .loc_model_stamp(0, 12, 19, layer)
            };
            assert_eq!(next_stamp, stamp.wrapping_add(1));
            assert_eq!(client.gens.scene, generation + 1);
            assert_eq!(packet.pos, 4);
        }
    }

    fn wall_animation_cache_377() -> Cache {
        let mut cache = Cache::default();
        cache.seqs.resize_with(3, Default::default);
        cache.revision_377 = Some(Box::new(crate::config::CacheRevision377 {
            config: Default::default(),
            interfaces: crate::config::runtime_377::InterfaceFields377 {
                client_code_layers: Default::default(),
                type1_fields: Vec::new(),
                null_string_masks: Vec::new(),
                initial_overlays: Vec::new(),
            },
        }));
        cache
    }

    fn wall_animation_client_377(placement_shape: i32) -> Client {
        let mut client = client_with_cache(wall_animation_cache_377());
        client.zone_update_x = 8;
        client.zone_update_z = 16;
        client.groundh_mut()[0][12][19] = 100;
        client.groundh_mut()[0][13][19] = 200;
        client.groundh_mut()[0][13][20] = 300;
        client.groundh_mut()[0][12][20] = 400;
        client.world.as_deref_mut().unwrap().set_wall(
            0,
            12,
            19,
            1,
            2,
            &Placement {
                y: 0,
                typecode: 0x40000000,
                typecode2: placement_shape,
                heights: CornerHeights {
                    sw: 10,
                    se: 20,
                    ne: 30,
                    nw: 40,
                },
            },
        );
        client
    }

    #[test]
    fn non_l_loc_anim_keeps_original_static_second_wall_heights() {
        let mut client = wall_animation_client_377(crate::dash3d::LocShape::WALL_L);
        client.loop_cycle = 100;
        let mut packet = Packet::new(vec![0, 1, 128, 0x43]);
        client.dispatch_packet_377(142, &mut packet).unwrap();

        let wall = client
            .world
            .as_deref()
            .unwrap()
            .get_wall(0, 12, 19)
            .unwrap();
        assert_eq!(wall.anim_seq, 1);
        assert_eq!(
            wall.wall_model2_state,
            Some(crate::dash3d::wall::WallModel2State {
                sequence: None,
                angle: 1,
                h_sw: 10,
                h_se: 20,
                h_ne: 30,
                h_nw: 40,
                start_cycle: 0,
            }),
            "the original model2 is static and keeps placement heights"
        );
    }

    #[test]
    fn shape2_then_non2_before_render_keeps_prior_second_animation() {
        let mut client = wall_animation_client_377(crate::dash3d::LocShape::WALL_STRAIGHT);
        client.loop_cycle = 100;
        let shape2_angle3 = ((crate::dash3d::LocShape::WALL_L << 2) | 3) as u8;
        let mut first = Packet::new(vec![0, 1, shape2_angle3.wrapping_add(128), 0x43]);
        client.dispatch_packet_377(142, &mut first).unwrap();
        let previous = client
            .world
            .as_deref()
            .unwrap()
            .get_wall(0, 12, 19)
            .unwrap()
            .wall_model2_state
            .expect("shape-2 packet records field1538");
        assert_eq!(
            previous,
            crate::dash3d::wall::WallModel2State {
                sequence: Some(1),
                angle: 0,
                h_sw: 100,
                h_se: 200,
                h_ne: 300,
                h_nw: 400,
                start_cycle: 100,
            }
        );

        client.loop_cycle = 104;
        client.groundh_mut()[0][12][19] = 500;
        client.groundh_mut()[0][13][19] = 600;
        client.groundh_mut()[0][13][20] = 700;
        client.groundh_mut()[0][12][20] = 800;
        let shape0_angle1 = 1u8;
        let mut second = Packet::new(vec![0, 2, shape0_angle1.wrapping_add(128), 0x43]);
        client.dispatch_packet_377(142, &mut second).unwrap();

        let wall = client
            .world
            .as_deref()
            .unwrap()
            .get_wall(0, 12, 19)
            .unwrap();
        assert_eq!((wall.anim_seq, wall.anim_shape, wall.anim_angle), (2, 0, 1));
        assert_eq!(wall.wall_model2_state, Some(previous));

        let mut renderer = crate::render::RenderWorld::new();
        match renderer
            .wall_model2(
                client.world.as_deref().unwrap(),
                &client.cache,
                client.loop_cycle,
                0,
                12,
                19,
            )
            .expect("the render budget admits the fixture")
            .expect("cold resolution reconstructs prior field1538")
        {
            crate::dash3d::SceneModel::LocAnim(anim) => {
                assert_eq!(anim.anim, Some(1));
                assert_eq!((anim.shape, anim.angle), (2, 0));
                assert_eq!(
                    (
                        anim.height_sw,
                        anim.height_se,
                        anim.height_ne,
                        anim.height_nw
                    ),
                    (100, 200, 300, 400)
                );
                assert_eq!(anim.anim_cycle, 99);
            }
            _ => panic!("the retained second wall model must remain animated"),
        }
    }

    fn legacy_wall_animation_client(revision: ClientRevision) -> Client {
        let mut cache = Cache::default();
        cache.seqs.resize_with(8, Default::default);
        let mut client = client_with_revision(cache, revision);
        client.zone_update_x = 12;
        client.zone_update_z = 19;
        client.loop_cycle = 100;
        client.groundh_mut()[0][12][19] = 100;
        client.groundh_mut()[0][13][19] = 200;
        client.groundh_mut()[0][13][20] = 300;
        client.groundh_mut()[0][12][20] = 400;
        client.world.as_deref_mut().unwrap().set_wall(
            0,
            12,
            19,
            1,
            2,
            &Placement {
                y: 0,
                typecode: 100 << 14,
                typecode2: crate::dash3d::LocShape::WALL_L,
                heights: CornerHeights {
                    sw: 10,
                    se: 20,
                    ne: 30,
                    nw: 40,
                },
            },
        );
        client
    }

    fn dispatch_legacy_wall_loc_anim(
        client: &mut Client,
        revision: ClientRevision,
        shape: i32,
        angle: i32,
        sequence: i32,
    ) {
        let info = ((shape << 2) | angle) as u8;
        let mut packet = Packet::new(vec![0, info, (sequence >> 8) as u8, sequence as u8]);
        match revision {
            ClientRevision::R274 => {
                client.dispatch_packet(ServerProt::LOC_ANIM, &mut packet);
            }
            ClientRevision::R289 => {
                let _ = client.dispatch_packet_289(ServerProt289::ZONE_LOC_ANIM, &mut packet);
            }
            ClientRevision::R377 => unreachable!("this helper exercises legacy revisions"),
        }
        assert_eq!(packet.pos, 4);
    }

    fn assert_wall_anim(
        model: Option<&crate::dash3d::SceneModel>,
        sequence: usize,
        shape: i32,
        angle: i32,
        heights: (i32, i32, i32, i32),
        cycle: i32,
    ) {
        match model {
            Some(crate::dash3d::SceneModel::LocAnim(anim)) => {
                assert_eq!(anim.anim, Some(sequence));
                assert_eq!((anim.shape, anim.angle), (shape, angle));
                assert_eq!(
                    (
                        anim.height_sw,
                        anim.height_se,
                        anim.height_ne,
                        anim.height_nw,
                    ),
                    heights
                );
                assert_eq!(anim.anim_cycle, cycle);
            }
            _ => panic!("wall model must resolve to ClientLocAnim"),
        }
    }

    fn assert_legacy_wall_animation(revision: ClientRevision) {
        let mut client = legacy_wall_animation_client(revision);
        let static_model2 = std::sync::Arc::new(crate::dash3d::model::RenderModel::default());
        let mut renderer = crate::render::RenderWorld::new();
        renderer
            .set_wall_model(
                client.world.as_deref().unwrap(),
                0,
                12,
                19,
                None,
                Some(crate::dash3d::SceneModel::Shared(std::sync::Arc::clone(
                    &static_model2,
                ))),
            )
            .expect("wall model fits the render budget");

        dispatch_legacy_wall_loc_anim(
            &mut client,
            revision,
            crate::dash3d::LocShape::WALL_STRAIGHT,
            1,
            4,
        );
        assert_wall_anim(
            renderer
                .wall_model1(
                    client.world.as_deref().unwrap(),
                    &client.cache,
                    client.loop_cycle,
                    0,
                    12,
                    19,
                )
                .expect("wall model resolves within the render budget"),
            4,
            crate::dash3d::LocShape::WALL_STRAIGHT,
            1,
            (100, 200, 300, 400),
            100,
        );
        assert!(
            matches!(
                renderer
                .wall_model2(client.world.as_deref().unwrap(), &client.cache, client.loop_cycle, 0, 12, 19)
                .expect("wall model resolves within the render budget"),
                Some(crate::dash3d::SceneModel::Shared(model))
                    if std::sync::Arc::ptr_eq(model, &static_model2)
            ),
            "a non-2 LOC_ANIM must replace only model1"
        );

        client.loop_cycle = 104;
        client.groundh_mut()[0][12][19] = 500;
        client.groundh_mut()[0][13][19] = 600;
        client.groundh_mut()[0][13][20] = 700;
        client.groundh_mut()[0][12][20] = 800;
        dispatch_legacy_wall_loc_anim(&mut client, revision, crate::dash3d::LocShape::WALL_L, 3, 5);
        assert_wall_anim(
            renderer
                .wall_model1(
                    client.world.as_deref().unwrap(),
                    &client.cache,
                    client.loop_cycle,
                    0,
                    12,
                    19,
                )
                .expect("wall model resolves within the render budget"),
            5,
            2,
            7,
            (500, 600, 700, 800),
            104,
        );
        assert_wall_anim(
            renderer
                .wall_model2(
                    client.world.as_deref().unwrap(),
                    &client.cache,
                    client.loop_cycle,
                    0,
                    12,
                    19,
                )
                .expect("wall model resolves within the render budget"),
            5,
            2,
            0,
            (500, 600, 700, 800),
            104,
        );

        client.loop_cycle = 108;
        client.groundh_mut()[0][12][19] = 900;
        client.groundh_mut()[0][13][19] = 1000;
        client.groundh_mut()[0][13][20] = 1100;
        client.groundh_mut()[0][12][20] = 1200;
        dispatch_legacy_wall_loc_anim(
            &mut client,
            revision,
            crate::dash3d::LocShape::WALL_STRAIGHT,
            2,
            6,
        );
        assert_wall_anim(
            renderer
                .wall_model1(
                    client.world.as_deref().unwrap(),
                    &client.cache,
                    client.loop_cycle,
                    0,
                    12,
                    19,
                )
                .expect("wall model resolves within the render budget"),
            6,
            crate::dash3d::LocShape::WALL_STRAIGHT,
            2,
            (900, 1000, 1100, 1200),
            108,
        );
        assert_wall_anim(
            renderer
                .wall_model2(
                    client.world.as_deref().unwrap(),
                    &client.cache,
                    client.loop_cycle,
                    0,
                    12,
                    19,
                )
                .expect("wall model resolves within the render budget"),
            5,
            2,
            0,
            (500, 600, 700, 800),
            104,
        );
    }

    #[test]
    fn r274_loc_anim_replaces_only_the_first_wall_model() {
        assert_legacy_wall_animation(ClientRevision::R274);
    }

    #[test]
    fn r289_loc_anim_replaces_only_the_first_wall_model() {
        assert_legacy_wall_animation(ClientRevision::R289);
    }

    #[test]
    fn spinning_loc_animation_rejects_invalid_frames_and_late_enclosed_references() {
        let mut client = spinning_scene();
        client.ptype = 73;
        let generation = client.gens.scene;
        let stamp = client
            .world
            .as_deref()
            .unwrap()
            .get_scene(0, 12, 19)
            .unwrap()
            .model_stamp;
        for bytes in [
            vec![0, 1, 168],
            vec![0, 1, 168, 0x43, 0],
            vec![0, 2, 168, 0x43],
            vec![0, 1, 220, 0x43],
        ] {
            let mut packet = Packet::new(bytes);
            assert!(client.dispatch_packet_377(142, &mut packet).is_err());
            assert_eq!(packet.pos, 0);
            assert_eq!(client.ptype, 73);
            assert_eq!(client.gens.scene, generation);
            let scene = client
                .world
                .as_deref()
                .unwrap()
                .get_scene(0, 12, 19)
                .unwrap();
            assert_eq!((scene.anim_seq, scene.model_stamp), (-1, stamp));
        }
        // A valid first child must not apply before an invalid second sequence.
        let mut enclosed = Packet::new(vec![40, 176, 142, 0, 1, 168, 0x43, 142, 0, 2, 168, 0x43]);
        assert!(client.dispatch_packet_377(183, &mut enclosed).is_err());
        assert_eq!(enclosed.pos, 0);
        assert_eq!(client.ptype, 73);
        assert_eq!(client.gens.scene, generation);
        assert_eq!(
            client
                .world
                .as_deref()
                .unwrap()
                .get_scene(0, 12, 19)
                .unwrap()
                .anim_seq,
            -1
        );
        assert_eq!((client.zone_update_x, client.zone_update_z), (8, 16));
    }

    #[test]
    fn spinning_loc_animation_consumes_missing_locations_and_java_edge_tiles() {
        let mut client = spinning_scene();
        client.zone_update_x = 96;
        assert!(client.world.as_deref_mut().unwrap().add_scenery(
            0,
            102,
            19,
            SceneryFootprint::SINGLE_TILE,
            &spinning_loc(),
        ));
        assert!(client.world.as_deref_mut().unwrap().add_scenery(
            0,
            103,
            19,
            SceneryFootprint::SINGLE_TILE,
            &spinning_loc(),
        ));
        for tile in [0x03, 0x63, 0x73] {
            let mut packet = Packet::new(vec![0, 1, 168, tile]);
            client.dispatch_packet_377(142, &mut packet).unwrap();
            assert_eq!(packet.pos, 4);
        }
        assert_eq!(
            client
                .world
                .as_deref()
                .unwrap()
                .get_scene(0, 102, 19)
                .unwrap()
                .anim_seq,
            1
        );
        assert_eq!(
            client
                .world
                .as_deref()
                .unwrap()
                .get_scene(0, 103, 19)
                .unwrap()
                .anim_seq,
            -1
        );
        assert!(client.ingame);
    }

    #[test]
    fn unset_map_flag_clears_the_visible_route_and_publishes() {
        let mut client = client();
        client.minimap_flag_x = 12;
        client.try_move_path = vec![(10, 20), (11, 20)];
        let map_flag_generation = client.gens.map_flag;
        let mut packet = Packet::new(vec![]);

        client.dispatch_packet_377(61, &mut packet).unwrap();

        assert_eq!(client.minimap_flag_x, 0);
        assert!(client.try_move_path.is_empty());
        assert_eq!(client.gens.map_flag, map_flag_generation + 1);
    }

    #[test]
    fn old_visible_mask_resolves_before_list_compaction() {
        let mut client = client();
        client.loop_cycle = 10;
        client.player_count = 2;
        client.player_ids[..2].copy_from_slice(&[5, 8]);
        client.players[5] = Some(Box::<ClientPlayer>::default());
        client.players[8] = Some(Box::<ClientPlayer>::default());
        let info = PlayerInfo377 {
            local_movement: None,
            old_visible_count: 2,
            old_visible: vec![
                OldVisibleActor377 {
                    movement: None,
                    removed: true,
                },
                OldVisibleActor377 {
                    movement: None,
                    removed: false,
                },
            ],
            additions: vec![],
            updates: vec![
                crate::client::packet_377::player_info_377::PlayerActorUpdate377 {
                    actor: ActorReference377::OldVisible(1),
                    blocks: 0..1,
                },
            ],
            blocks: vec![P::Say { text: b"retained" }],
        };
        let operation = O::PlayerInfo(info);
        client.preflight_377(&operation).unwrap();
        let O::PlayerInfo(info) = operation else {
            unreachable!()
        };
        client.apply_players_377(info);
        assert_eq!(client.player_count, 1);
        assert_eq!(client.player_ids[0], 8);
        assert!(client.players[5].is_none());
        assert_eq!(
            client.players[8].as_ref().unwrap().chat_message.as_deref(),
            Some("retained")
        );
    }

    struct CaptureReplay377 {
        client: Client,
        frame_count: usize,
        dialogue_pages: usize,
        head_updates: usize,
        animations: usize,
        text_updates: usize,
        hide_updates: usize,
        map_flag_resets: usize,
        interface_closes: usize,
    }

    fn replay_capture(cache_dir: &str, capture_path: &str, check_spawn: bool) -> CaptureReplay377 {
        let (cache, ifaces, overlays) =
            Client::load_cache_revision(cache_dir, true, ClientRevision::R377).unwrap();
        let versionlist = JagFile::new(std::fs::read(format!("{cache_dir}/versionlist")).unwrap());
        let model_versions = versionlist.read("model_version").unwrap();
        let midi_versions = versionlist.read("midi_version").unwrap();
        struct Context<'a> {
            client: &'a Client,
            models: &'a [u8],
            midi: &'a [u8],
        }
        impl PacketContext377 for Context<'_> {
            fn contains(&self, kind: R, id: i32) -> bool {
                let table = match kind {
                    R::Model => Some(self.models),
                    R::Midi => Some(self.midi),
                    _ => None,
                };
                if let Some(table) = table {
                    return usize::try_from(id)
                        .ok()
                        .and_then(|id| table.get(id * 2..id * 2 + 2))
                        .is_some_and(|bytes| bytes != [0, 0]);
                }
                self.client.contains(kind, id)
            }
            fn inventory_capacity(&self, id: i32) -> Option<usize> {
                self.client.inventory_capacity(id)
            }
            fn visible_player_count(&self) -> Option<usize> {
                self.client.visible_player_count()
            }
            fn visible_npc_count(&self) -> Option<usize> {
                self.client.visible_npc_count()
            }
        }
        let mut client = Client::from_shared_with_revision(
            ClientConfig {
                host: "127.0.0.1".into(),
                port: 43595,
                cache_dir: cache_dir.into(),
                members: true,
                lowmem: true,
            },
            Arc::new(cache),
            Arc::new(ifaces),
            Arc::new(overlays),
            ClientRevision::R377,
        );
        client.ingame = true;
        client.local_player = Some(ClientPlayer::default());
        let capture: serde_json::Value =
            serde_json::from_slice(&std::fs::read(capture_path).unwrap()).unwrap();
        let frames = capture["inbound"].as_array().unwrap();
        let mut replay = CaptureReplay377 {
            client,
            frame_count: frames.len(),
            dialogue_pages: 0,
            head_updates: 0,
            animations: 0,
            text_updates: 0,
            hide_updates: 0,
            map_flag_resets: 0,
            interface_closes: 0,
        };
        for frame in frames {
            let opcode = frame["opcode"].as_u64().unwrap() as u8;
            replay.dialogue_pages += (opcode == 109) as usize;
            replay.head_updates += (opcode == 162) as usize;
            replay.animations += (opcode == 2) as usize;
            replay.text_updates += (opcode == 232) as usize;
            replay.hide_updates += (opcode == 82) as usize;
            replay.map_flag_resets += (opcode == 61) as usize;
            replay.interface_closes += (opcode == 29) as usize;
            let bytes: Vec<u8> = frame["payload"]
                .as_array()
                .unwrap()
                .iter()
                .map(|b| b.as_u64().unwrap() as u8)
                .collect();
            let context = Context {
                client: &replay.client,
                models: &model_versions,
                midi: &midi_versions,
            };
            let operation = decode_packet_377(opcode, &bytes)
                .unwrap()
                .validate(&context)
                .unwrap()
                .into_operation();
            replay.client.preflight_377(&operation).unwrap();
            let open_chat = matches!(&operation, O::Interface(I::OpenChat { .. }));
            let close_interface = matches!(&operation, O::Interface(I::Close));
            if open_chat {
                replay.client.resumed_pause_button = true;
            }
            if check_spawn && opcode == 5 {
                let local = replay.client.local_player.as_ref().unwrap();
                assert!(local.ready);
                assert_eq!(
                    (
                        replay.client.map_build_base_x + local.route_x[0],
                        replay.client.map_build_base_z + local.route_z[0]
                    ),
                    (3094, 3106)
                );
                assert!(replay.client.npc_count > 0);
            }
            if let Some(publication) = replay.client.apply_operation_377(operation) {
                publication.publish(&mut replay.client.gens);
            }
            if open_chat || close_interface {
                assert!(!replay.client.resumed_pause_button);
            }
            if close_interface {
                assert_eq!(replay.client.chat_modal_id, -1);
            }
        }
        replay
    }

    #[test]
    fn actual_engine_login_capture_replays_against_its_cache() {
        let (Ok(cache_dir), Ok(capture)) = (
            std::env::var("CLIENT_377_RUNTIME_CACHE_DIR"),
            std::env::var("CLIENT_377_CAPTURE"),
        ) else {
            eprintln!(
                "377 captured replay not provisioned: set CLIENT_377_RUNTIME_CACHE_DIR and CLIENT_377_CAPTURE"
            );
            return;
        };
        let mut replay = replay_capture(&cache_dir, &capture, true);
        assert!(!replay.client.ingame);
        assert!(matches!(
            replay.client.take_session_exit_reason(),
            Some(SessionExitReason::ServerLogout { .. })
        ));
        eprintln!(
            "377 replayed {} actual engine frames with actual cache references; no socket, asset delivery, or scene2 rendering claimed",
            replay.frame_count
        );
    }

    #[test]
    fn actual_engine_interaction_capture_replays_dialogue_cohort() {
        let (Ok(cache_dir), Ok(capture)) = (
            std::env::var("CLIENT_377_RUNTIME_CACHE_DIR"),
            std::env::var("CLIENT_377_INTERACTION_CAPTURE"),
        ) else {
            eprintln!(
                "377 interaction replay not provisioned: set CLIENT_377_RUNTIME_CACHE_DIR and CLIENT_377_INTERACTION_CAPTURE"
            );
            return;
        };
        let mut replay = replay_capture(&cache_dir, &capture, false);
        assert!(replay.dialogue_pages >= 5);
        assert!(replay.head_updates > 0);
        assert!(replay.animations > 0);
        assert!(replay.text_updates > 0);
        assert!(replay.hide_updates > 0);
        assert!(replay.map_flag_resets > 0);
        assert!(replay.interface_closes > 0);
        assert_eq!(replay.client.chat_modal_id, -1);
        assert!(!replay.client.resumed_pause_button);
        assert!(!replay.client.ingame);
        assert!(matches!(
            replay.client.take_session_exit_reason(),
            Some(SessionExitReason::ServerLogout { .. })
        ));
        eprintln!(
            "377 replayed {} captured dialogue interaction frames; {} IF_OPENCHAT pages applied",
            replay.frame_count, replay.dialogue_pages
        );
    }
}
