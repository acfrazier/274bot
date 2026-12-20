use super::*;
use crate::io::{ClientProt377, Packet};

/// Emit Java `OPHELD2` for one inventory object.
///
/// Java: `Client.java:9857-9873`.
pub(crate) fn opheld2_377(packet: &mut Packet, object_id: i32, slot: i32, component_id: i32) {
    packet.p1_enc(ClientProt377::OPHELD2.id);
    p2_alt1(packet, component_id);
    p2_alt1(packet, object_id);
    p2_alt2(packet, slot);
}
/// Emit Java `OPHELD5` for dropping one inventory object.
///
/// Java: `Client.java:10141-10147`.
pub(crate) fn opheld5_377(packet: &mut Packet, object_id: i32, slot: i32, component_id: i32) {
    packet.p1_enc(ClientProt377::OPHELD5.id);
    p2_alt1(packet, slot);
    p2_alt3(packet, object_id);
    p2_alt3(packet, component_id);
}
/// Emit Java `OPHELD3`: transformed slot and object, then component.
///
/// Java: `Client.java:10200-10215`.
pub(crate) fn opheld3_377(packet: &mut Packet, object_id: i32, slot: i32, component: i32) {
    packet.p1_enc(ClientProt377::OPHELD3.id);
    p2_alt3(packet, slot);
    p2_alt3(packet, object_id);
    p2_alt1(packet, component);
}

/// Emit Java `OPHELDT`: spell, component, slot and object in transformed order.
///
/// Java: `Client.java:9943-9959`.
pub(crate) fn opheldt_377(
    packet: &mut Packet,
    object_id: i32,
    slot: i32,
    component: i32,
    spell: i32,
) {
    packet.p1_enc(ClientProt377::OPHELDT.id);
    packet.p2(spell);
    p2_alt2(packet, component);
    p2_alt2(packet, slot);
    p2_alt2(packet, object_id);
}

/// Emit Java `INV_BUTTON1`: transformed object id, component id, then slot.
///
/// Java: `Client.java:9780-9796`.
pub(crate) fn inv_button1_377(packet: &mut Packet, object_id: i32, slot: i32, component_id: i32) {
    packet.p1_enc(ClientProt377::INV_BUTTON1.id);
    p2_alt2(packet, object_id);
    packet.p2(component_id);
    packet.p2(slot);
}
/// Emit Java `INV_BUTTON2` for shop Buy-1 / Sell-1.
///
/// Java: `Client.java:10101-10107`.
pub(crate) fn inv_button2_377(packet: &mut Packet, object_id: i32, slot: i32, component_id: i32) {
    packet.p1_enc(ClientProt377::INV_BUTTON2.id);
    p2_alt2(packet, slot);
    p2_alt1(packet, object_id);
    p2_alt1(packet, component_id);
}

/// Emit Java `INV_BUTTON4` for the bank's Deposit-All / Withdraw-All option.
///
/// Java: `Client.java:10394-10410`.
pub(crate) fn inv_button4_377(packet: &mut Packet, object_id: i32, slot: i32, component_id: i32) {
    packet.p1_enc(ClientProt377::INV_BUTTON4.id);
    p2_alt3(packet, component_id);
    p2_alt1(packet, slot);
    packet.p2(object_id);
}
/// Emit Java `INV_BUTTON3`: transformed object and slot, then component.
///
/// Java: `Client.java:10356-10371`.
pub(crate) fn inv_button3_377(packet: &mut Packet, object_id: i32, slot: i32, component_id: i32) {
    packet.p1_enc(ClientProt377::INV_BUTTON3.id);
    p2_alt1(packet, object_id);
    p2_alt3(packet, slot);
    packet.p2(component_id);
}

/// Emit Java `INV_BUTTON5`: transformed slot and object, then component.
///
/// Java: `Client.java:10158-10174`.
pub(crate) fn inv_button5_377(packet: &mut Packet, object_id: i32, slot: i32, component_id: i32) {
    packet.p1_enc(ClientProt377::INV_BUTTON5.id);
    p2_alt3(packet, slot);
    p2_alt3(packet, object_id);
    p2_alt1(packet, component_id);
}

/// Emit Java `INV_BUTTOND`: transformed destination, mode, component, source.
///
/// Java: `Client.java:3256-3262`.
pub(crate) fn inv_buttond_377(
    packet: &mut Packet,
    component: i32,
    source_slot: i32,
    destination_slot: i32,
    mode: i32,
) {
    packet.p1_enc(ClientProt377::INV_BUTTOND.id);
    p2_alt3(packet, destination_slot);
    packet.p1(mode.wrapping_add(128));
    p2_alt2(packet, component);
    p2_alt1(packet, source_slot);
}

/// Emit Java `RESUME_PAUSEBUTTON`: plain component id.
///
/// Java: `Client.java:10252-10256`.
pub(crate) fn resume_pausebutton_377(packet: &mut Packet, component: i32) {
    packet.p1_enc(ClientProt377::RESUME_PAUSEBUTTON.id);
    packet.p2(component);
}

/// Emit Java `IDK_SAVEDESIGN` with the already selected wire gender.
///
/// Java: `Client.java:12030-12040`.
pub(crate) fn idk_savedesign_377(
    packet: &mut Packet,
    wire_gender: i32,
    parts: &[i32; 7],
    colours: &[i32; 5],
) {
    packet.p1_enc(ClientProt377::IDK_SAVEDESIGN.id);
    packet.p1(wire_gender);
    for &part in parts {
        packet.p1(part);
    }
    for &colour in colours {
        packet.p1(colour);
    }
}

/// Emit Java's bodyless `IDLE_TIMER` packet.
///
/// Java: `Client.java:3338-3345`.
pub(crate) fn idle_timer_377(packet: &mut Packet) {
    packet.p1_enc(ClientProt377::IDLE_TIMER.id);
}

/// Emit the Java `ANTICHEAT_CYCLELOGIC1` random payload.
///
/// Random values are supplied in Java draw order. `include_optional_word`
/// represents the `(int) (Math.random() * 2.0D) == 0` branch.
///
/// Java: `Client.java:6227-6247`.
pub(crate) fn anticheat_cyclelogic1_377(
    packet: &mut Packet,
    random_word: u16,
    random_byte1: u8,
    include_optional_word: bool,
    random_byte2: u8,
) {
    packet.p1_enc(ClientProt377::ANTICHEAT_CYCLELOGIC1.id);
    packet.p1(0);
    let start = packet.pos;
    packet.p1(219);
    packet.p2(37745);
    packet.p1(61);
    packet.p2(43756);
    packet.p2(i32::from(random_word));
    packet.p1(i32::from(random_byte1));
    packet.p2(51171);
    if include_optional_word {
        packet.p2(15808);
    }
    packet.p1(97);
    packet.p1(i32::from(random_byte2));
    packet.psize1((packet.pos - start) as i32);
}

/// Emit Java `ANTICHEAT_CYCLELOGIC3` with its four zero bytes.
///
/// Java: `Client.java:6692-6698`.
pub(crate) fn anticheat_cyclelogic3_377(packet: &mut Packet) {
    packet.p1_enc(ClientProt377::ANTICHEAT_CYCLELOGIC3.id);
    packet.p4(0);
}

/// Emit Java `ANTICHEAT_CYCLELOGIC6` from chat-mode input.
///
/// This is not the unrelated arrival-clear callback used by the 274/289
/// renderer path. Java emits `38304` from `handleChatModeInput`.
///
/// Java: `Client.java:4557-4563`.
pub(crate) fn anticheat_cyclelogic6_377(packet: &mut Packet) {
    packet.p1_enc(ClientProt377::ANTICHEAT_CYCLELOGIC6.id);
    packet.p2(38304);
}
