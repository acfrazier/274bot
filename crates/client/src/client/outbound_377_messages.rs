use super::*;
use crate::io::{ClientProt377, Packet};
use crate::wordfilter::WordPack;

fn strip_ascii_prefix<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    text.get(..prefix.len())
        .filter(|candidate| candidate.eq_ignore_ascii_case(prefix))?;
    text.get(prefix.len()..)
}

/// Parse Java 377's single colour prefix, then its single text-effect prefix.
///
/// Java: `Client.java:4976-5034`.
pub(crate) fn public_chat_prefixes_377(mut text: &str) -> (i32, i32, &str) {
    let mut colour = 0;
    for (prefix, value) in [
        ("yellow:", 0),
        ("red:", 1),
        ("green:", 2),
        ("cyan:", 3),
        ("purple:", 4),
        ("white:", 5),
        ("flash1:", 6),
        ("flash2:", 7),
        ("flash3:", 8),
        ("glow1:", 9),
        ("glow2:", 10),
        ("glow3:", 11),
    ] {
        if let Some(rest) = strip_ascii_prefix(text, prefix) {
            colour = value;
            text = rest;
            break;
        }
    }

    let mut effect = 0;
    for (prefix, value) in [
        ("wave:", 1),
        ("wave2:", 2),
        ("shake:", 3),
        ("scroll:", 4),
        ("slide:", 5),
    ] {
        if let Some(rest) = strip_ascii_prefix(text, prefix) {
            effect = value;
            text = rest;
            break;
        }
    }
    (colour, effect, text)
}

/// Emit Java 377 public chat with its transformed colour and effect bytes.
///
/// Java: `Client.java:5037-5046`.
pub(crate) fn message_public_377(packet: &mut Packet, colour: i32, effect: i32, text: &str) {
    packet.p1_enc(ClientProt377::MESSAGE_PUBLIC.id);
    packet.p1(0);
    let start = packet.pos;
    p1_alt2(packet, colour);
    p1_alt1(packet, effect);
    WordPack::pack(packet, text);
    packet.psize1((packet.pos - start) as i32);
}

/// Emit Java 377 private chat with its base-37 recipient and packed body.
///
/// Java: `Client.java:4841-4847`.
pub(crate) fn message_private_377(packet: &mut Packet, recipient: i64, text: &str) {
    packet.p1_enc(ClientProt377::MESSAGE_PRIVATE.id);
    packet.p1(0);
    let start = packet.pos;
    packet.p8(recipient);
    WordPack::pack(packet, text);
    packet.psize1((packet.pos - start) as i32);
}

/// Emit Java `CLIENT_CHEAT`: UTF-16-unit length and low-byte string units.
///
/// Java: `Client.java:4971-4975`, `Packet.java:148-151`.
pub(crate) fn client_cheat_377(packet: &mut Packet, command: &str) {
    packet.p1_enc(ClientProt377::CLIENT_CHEAT.id);
    packet.p1(0);
    let start = packet.pos;
    for unit in command.encode_utf16() {
        packet.p1(i32::from(unit));
    }
    packet.p1(10);
    packet.psize1((packet.pos - start) as i32);
}

/// Emit Java 377 report-abuse rule selection and mute flag.
///
/// Java: `Client.java:12049-12053`.
pub(crate) fn send_snapshot_377(packet: &mut Packet, userhash: i64, reason: i32, mute: bool) {
    packet.p1_enc(ClientProt377::SEND_SNAPSHOT.id);
    packet.p8(userhash);
    packet.p1(reason);
    packet.p1(if mute { 1 } else { 0 });
}

/// Build the RSA plaintext login block with the caller's revision-377 UID.
///
/// The block layout is the same as the existing `Client::write_login_block`;
/// the explicit UID lets the caller supply the Java `signlink.uid` value.
/// Apply `Packet::rsaenc` after writing this block.
///
/// Java: `Client.java:2701-2710`.
pub(crate) fn write_login_block(
    block: &mut Packet,
    seed: [i32; 4],
    uid: i32,
    username: &str,
    password: &str,
) {
    block.pos = 0;
    block.p1(10);
    for seed_word in seed {
        block.p4(seed_word);
    }
    block.p4(uid);
    block.pjstr(username);
    block.pjstr(password);
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct LoginWrapperMode {
    pub(crate) reconnect: bool,
    pub(crate) low_mem: bool,
}

/// Build the 377 login wrapper around the already RSA-encoded login block.
///
/// `rsa_block` is the source of the appended ciphertext and must have had
/// `rsaenc` applied already. The wrapper packet is an ordinary, unobserved
/// `Packet`; it is not an ISAAC-framed game packet.
///
/// Java: `Client.java:2711-2724`.
pub(crate) fn write_login_wrapper(
    wrapper: &mut Packet,
    mode: LoginWrapperMode,
    checksums: &[i32; 9],
    rsa_block: &Packet,
) {
    wrapper.pos = 0;
    wrapper.p1(if mode.reconnect { 18 } else { 16 });
    wrapper.p1((rsa_block.pos + 40) as i32);
    wrapper.p1(255);
    wrapper.p2(377);
    wrapper.p1(i32::from(mode.low_mem));
    for &checksum in checksums {
        wrapper.p4(checksum);
    }
    wrapper.pdata(rsa_block.data(), 0, rsa_block.pos);
}

/// Emit the revision-377 `NO_TIMEOUT` packet (opcode 40, empty body).
/// Java: `Client.java:3407-3410`; during `buildScene`, `3527-3547`,
/// `3569-3570`, and `3623-3631`.
pub(crate) fn no_timeout(packet: &mut Packet) {
    packet.p1_enc(ClientProt377::NO_TIMEOUT.id);
}

/// Emit `MAP_BUILD_COMPLETE` after a successful scene build (opcode 6).
/// Java: `Client.java:3496-3501`.
pub(crate) fn map_build_complete(packet: &mut Packet) {
    packet.p1_enc(ClientProt377::MAP_BUILD_COMPLETE.id);
}

/// Emit the `IF_BUTTON` frame for the selected interface component.
/// The caller must preserve Java's `clientButton` gate: this is used for the
/// logout button only when the client-code handler arms `logoutTimer` and
/// allows the click to be sent.
///
/// Java emits the interface click at `Client.java:9890-9893`.
pub(crate) fn if_button(packet: &mut Packet, component_id: i32) {
    packet.p1_enc(ClientProt377::IF_BUTTON.id);
    packet.p2(component_id);
}

/// Emit Java's bodyless `CLOSE_MODAL` packet from `closeInterfaces`.
///
/// Java: `Client.java:4567-4596`.
pub(crate) fn close_modal_377(packet: &mut Packet) {
    packet.p1_enc(ClientProt377::CLOSE_MODAL.id);
}
