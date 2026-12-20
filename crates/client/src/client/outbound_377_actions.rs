use super::*;
use crate::io::{ClientProt377, Packet};

pub(crate) fn movement_377(
    packet: &mut Packet,
    kind: i32,
    absolute_x: i32,
    absolute_z: i32,
    run: bool,
    deltas: impl ExactSizeIterator<Item = (i32, i32)>,
) -> bool {
    let (opcode, suffix_length) = match kind {
        0 => (ClientProt377::MOVE_GAMECLICK, 0),
        1 => (ClientProt377::MOVE_MINIMAPCLICK, 14),
        2 => (ClientProt377::MOVE_OPCLICK, 0),
        _ => return false,
    };
    packet.p1_enc(opcode.id);
    packet.p1((deltas.len() * 2 + 5 + suffix_length) as i32);
    p2_alt3(packet, absolute_x);
    packet.p1(i32::from(run));
    p2_alt3(packet, absolute_z);
    for (dx, dz) in deltas {
        packet.p1(dx);
        p1_alt3(packet, dz);
    }
    true
}

/// Java Client.java:10183-10189: x is big-endian with a biased low byte,
/// followed by little-endian z and location ID.
pub(crate) fn oploc1_377(packet: &mut Packet, x: i32, z: i32, location: i32) {
    packet.p1_enc(ClientProt377::OPLOC1.id);
    packet.p1(x >> 8);
    packet.p1(x.wrapping_add(128));
    p2_alt1(packet, z);
    p2_alt1(packet, location);
}
/// Emit Java `OPLOC2`: location id, scene x, then transformed scene z.
///
/// Java: `Client.java:10386-10392`.
pub(crate) fn oploc2_377(packet: &mut Packet, x: i32, z: i32, location: i32) {
    packet.p1_enc(ClientProt377::OPLOC2.id);
    packet.p2(location);
    packet.p2(x);
    p2_alt2(packet, z);
}
/// Emit Java `OPLOC3`: transformed scene z, location ID, then transformed x.
///
/// Java: `Client.java:10193-10198`.
pub(crate) fn oploc3_377(packet: &mut Packet, x: i32, z: i32, location: i32) {
    packet.p1_enc(ClientProt377::OPLOC3.id);
    p2_alt2(packet, z);
    p2_alt1(packet, location);
    p2_alt3(packet, x);
}

/// Emit Java `OPLOC4`: scene x, transformed scene z, then location ID.
///
/// Java: `Client.java:10260-10265`.
pub(crate) fn oploc4_377(packet: &mut Packet, x: i32, z: i32, location: i32) {
    packet.p1_enc(ClientProt377::OPLOC4.id);
    packet.p2(x);
    p2_alt1(packet, z);
    packet.p2(location);
}

/// Emit Java `OPLOC5`: transformed location ID and z, then scene x.
///
/// Java: `Client.java:10177-10182`.
pub(crate) fn oploc5_377(packet: &mut Packet, x: i32, z: i32, location: i32) {
    packet.p1_enc(ClientProt377::OPLOC5.id);
    p2_alt1(packet, location);
    p2_alt1(packet, z);
    packet.p2(x);
}

/// Emit Java `OPLOCT`: spell, transformed location ID and x, then z.
///
/// Java: `Client.java:9981-9987`.
pub(crate) fn oploct_377(packet: &mut Packet, x: i32, z: i32, location: i32, spell: i32) {
    packet.p1_enc(ClientProt377::OPLOCT.id);
    packet.p2(spell);
    p2_alt1(packet, location);
    p2_alt2(packet, x);
    p2_alt1(packet, z);
}

/// Emit Java `OPOBJ3`: transformed object type, transformed scene x, then
/// transformed scene z.
///
/// Java: `Client.java:10065-10070`.
pub(crate) fn opobj3_377(packet: &mut Packet, object_type: i32, x: i32, z: i32) {
    packet.p1_enc(ClientProt377::OPOBJ3.id);
    p2_alt3(packet, object_type);
    p2_alt3(packet, x);
    p2_alt2(packet, z);
}
/// Emit Java `OPOBJ1`: transformed x, z, then transformed object ID.
///
/// Java: `Client.java:10041-10045`.
pub(crate) fn opobj1_377(packet: &mut Packet, object_id: i32, x: i32, z: i32) {
    packet.p1_enc(ClientProt377::OPOBJ1.id);
    p2_alt2(packet, x);
    packet.p2(z);
    p2_alt3(packet, object_id);
}

/// Emit Java `OPOBJ4`: transformed object ID and z, then x.
///
/// Java: `Client.java:9851-9855`.
pub(crate) fn opobj4_377(packet: &mut Packet, object_id: i32, x: i32, z: i32) {
    packet.p1_enc(ClientProt377::OPOBJ4.id);
    p2_alt2(packet, object_id);
    p2_alt1(packet, z);
    packet.p2(x);
}

/// Emit Java `OPOBJ5`: transformed object ID, transformed x, then z.
///
/// Java: `Client.java:10275-10279`.
pub(crate) fn opobj5_377(packet: &mut Packet, object_id: i32, x: i32, z: i32) {
    packet.p1_enc(ClientProt377::OPOBJ5.id);
    p2_alt1(packet, object_id);
    p2_alt2(packet, x);
    packet.p2(z);
}

/// Emit Java `OPOBJT`: object, z, selected spell, then transformed x.
///
/// Java: `Client.java:10470-10476`.
pub(crate) fn opobjt_377(packet: &mut Packet, object_id: i32, x: i32, z: i32, spell: i32) {
    packet.p1_enc(ClientProt377::OPOBJT.id);
    p2_alt1(packet, object_id);
    packet.p2(z);
    p2_alt1(packet, spell);
    p2_alt3(packet, x);
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct OpObjU377 {
    pub(crate) object_id: i32,
    pub(crate) x: i32,
    pub(crate) z: i32,
    pub(crate) selected_object: i32,
    pub(crate) selected_slot: i32,
    pub(crate) selected_component: i32,
}

/// Emit Java `OPOBJU`: selected slot/item, z/x, selected component, object.
///
/// Java: `Client.java:10306-10314`.
pub(crate) fn opobju_377(packet: &mut Packet, args: OpObjU377) {
    packet.p1_enc(ClientProt377::OPOBJU.id);
    p2_alt3(packet, args.selected_slot);
    p2_alt2(packet, args.selected_object);
    p2_alt3(packet, args.z);
    p2_alt3(packet, args.x);
    p2_alt1(packet, args.selected_component);
    p2_alt1(packet, args.object_id);
}

/// Emit Java `ANTICHEAT_OPLOGIC4` before an OPOBJ3 at its threshold.
///
/// Java: `Client.java:10056-10064`.
pub(crate) fn anticheat_oplogic4_377(packet: &mut Packet) {
    packet.p1_enc(ClientProt377::ANTICHEAT_OPLOGIC4.id);
    packet.p3(11257922);
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct OpLocU377 {
    pub(crate) location: i32,
    pub(crate) selected_interface: i32,
    pub(crate) item_id: i32,
    pub(crate) z: i32,
    pub(crate) selected_slot: i32,
    pub(crate) x: i32,
}

/// Emit Java `OPLOCU`: selected item on a location.
///
/// Java: `Client.java:9770-9779`.
pub(crate) fn oplocu_377(packet: &mut Packet, args: OpLocU377) {
    packet.p1_enc(ClientProt377::OPLOCU.id);
    p2_alt1(packet, args.location);
    p2_alt1(packet, args.selected_interface);
    p2_alt1(packet, args.item_id);
    p2_alt1(packet, args.z);
    packet.p2(args.selected_slot);
    p2_alt3(packet, args.x);
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct OpHeldU377 {
    pub(crate) target_item_id: i32,
    pub(crate) selected_slot: i32,
    pub(crate) item_id: i32,
    pub(crate) selected_interface: i32,
    pub(crate) target_slot: i32,
    pub(crate) target_interface: i32,
}

/// Emit Java `OPHELDU`: selected item on another inventory item.
///
/// Java: `Client.java:9922-9940`.
pub(crate) fn opheldu_377(packet: &mut Packet, args: OpHeldU377) {
    packet.p1_enc(ClientProt377::OPHELDU.id);
    packet.p2(args.target_item_id);
    p2_alt1(packet, args.selected_slot);
    p2_alt1(packet, args.item_id);
    p2_alt3(packet, args.selected_interface);
    p2_alt2(packet, args.target_slot);
    p2_alt2(packet, args.target_interface);
}

/// Emit Java `OPNPC1`: transformed NPC index.
///
/// Java: `Client.java:10456-10459`.
pub(crate) fn opnpc1_377(packet: &mut Packet, index: i32) {
    packet.p1_enc(ClientProt377::OPNPC1.id);
    p2_alt1(packet, index);
}

/// Emit Java `OPNPC2` with its transformed NPC index.
///
/// Java: `Client.java:9733-9744`.
pub(crate) fn opnpc2_377(packet: &mut Packet, npc_index: i32) {
    packet.p1_enc(ClientProt377::OPNPC2.id);
    p2_alt2(packet, npc_index);
}
/// Emit Java `OPNPC3` with the transformed NPC index.
///
/// Java: `Client.java:9975-9978`.
pub(crate) fn opnpc3_377(packet: &mut Packet, npc_index: i32) {
    packet.p1_enc(ClientProt377::OPNPC3.id);
    p2_alt3(packet, npc_index);
}
/// Emit Java `OPNPC4`: transformed NPC index.
///
/// Java: `Client.java:9805-9808`.
pub(crate) fn opnpc4_377(packet: &mut Packet, index: i32) {
    packet.p1_enc(ClientProt377::OPNPC4.id);
    p2_alt1(packet, index);
}

/// Emit Java `OPNPC5`: transformed NPC index.
///
/// Java: `Client.java:9996-9999`.
pub(crate) fn opnpc5_377(packet: &mut Packet, index: i32) {
    packet.p1_enc(ClientProt377::OPNPC5.id);
    p2_alt1(packet, index);
}

/// Emit Java `OPNPCU`: NPC, selected item, selected component, selected slot.
///
/// Java: `Client.java:9882-9888`.
pub(crate) fn opnpcu_377(
    packet: &mut Packet,
    index: i32,
    selected_object: i32,
    selected_slot: i32,
    selected_component: i32,
) {
    packet.p1_enc(ClientProt377::OPNPCU.id);
    packet.p2(index);
    p2_alt1(packet, selected_object);
    p2_alt3(packet, selected_component);
    packet.p2(selected_slot);
}

/// Emit Java `OPNPCT`: transformed selected component, then transformed NPC index.
///
/// Java: `Client.java:10018-10030`.
pub(crate) fn opnpct_377(packet: &mut Packet, component_id: i32, npc_index: i32) {
    packet.p1_enc(ClientProt377::OPNPCT.id);
    p2_alt2(packet, component_id);
    p2_alt1(packet, npc_index);
}

/// Emit Java `OPPLAYER1`: transformed player index.
///
/// Java: `Client.java:9691-9694`.
pub(crate) fn opplayer1_377(packet: &mut Packet, index: i32) {
    packet.p1_enc(ClientProt377::OPPLAYER1.id);
    p2_alt3(packet, index);
}

/// Emit Java `OPPLAYER2`: transformed player index.
///
/// Java: `Client.java:9910-9913`.
pub(crate) fn opplayer2_377(packet: &mut Packet, index: i32) {
    packet.p1_enc(ClientProt377::OPPLAYER2.id);
    p2_alt2(packet, index);
}

/// Emit Java `OPPLAYER3`: transformed player index.
///
/// Java: `Client.java:10510-10513`.
pub(crate) fn opplayer3_377(packet: &mut Packet, index: i32) {
    packet.p1_enc(ClientProt377::OPPLAYER3.id);
    p2_alt1(packet, index);
}

/// Emit Java `OPPLAYER4`: transformed player index.
///
/// Java: `Client.java:9818-9821`.
pub(crate) fn opplayer4_377(packet: &mut Packet, index: i32) {
    packet.p1_enc(ClientProt377::OPPLAYER4.id);
    p2_alt1(packet, index);
}

/// Emit Java `OPPLAYER5`: transformed player index.
///
/// Java: `Client.java:9728-9731`.
pub(crate) fn opplayer5_377(packet: &mut Packet, index: i32) {
    packet.p1_enc(ClientProt377::OPPLAYER5.id);
    p2_alt2(packet, index);
}

/// Emit Java `OPPLAYERT`: player index, then the transformed selected spell.
///
/// Java: `Client.java:10012-10016`.
pub(crate) fn opplayert_377(packet: &mut Packet, index: i32, spell: i32) {
    packet.p1_enc(ClientProt377::OPPLAYERT.id);
    packet.p2(index);
    p2_alt1(packet, spell);
}

/// Emit Java `OPPLAYERU`: selected item, slot, component, then player index.
///
/// Java: `Client.java:10289-10295`.
pub(crate) fn opplayeru_377(
    packet: &mut Packet,
    index: i32,
    selected_object: i32,
    selected_slot: i32,
    selected_component: i32,
) {
    packet.p1_enc(ClientProt377::OPPLAYERU.id);
    p2_alt1(packet, selected_object);
    p2_alt3(packet, selected_slot);
    packet.p2(selected_component);
    p2_alt2(packet, index);
}
