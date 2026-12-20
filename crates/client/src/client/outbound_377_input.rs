use super::*;
use crate::io::{ClientProt377, Packet};
use std::collections::VecDeque;

pub(super) fn mouse_move_377(
    packet: &mut Packet,
    state: &mut Outbound377,
    tracked: bool,
    click_button: i32,
    mut samples: Option<&mut VecDeque<(i32, i32)>>,
) {
    if !tracked {
        if let Some(samples) = samples {
            samples.clear();
        }
        return;
    }
    let sample_count = samples.as_ref().map_or(0, |samples| samples.len());
    if click_button == 0 && sample_count < 40 {
        return;
    }

    packet.p1_enc(ClientProt377::EVENT_MOUSE_MOVE.id);
    packet.p1(0);
    let start = packet.pos;
    // Java's inverted Client.java:3044 predicate is a bug; bound the body on
    // purpose, matching Client.ts:2317 and keeping psize1 within one byte.
    if let Some(samples) = samples.as_mut() {
        while packet.pos - start < 240 {
            let Some((raw_x, raw_y)) = samples.pop_front() else {
                break;
            };
            mouse_sample_377(packet, state, raw_x, raw_y);
        }
    }
    packet.psize1((packet.pos - start) as i32);
}

fn mouse_sample_377(packet: &mut Packet, state: &mut Outbound377, raw_x: i32, raw_y: i32) {
    let (x, y, coordinate) = if (raw_x, raw_y) == (-1, -1) {
        (-1, -1, 524287)
    } else {
        let x = raw_x.clamp(0, 764);
        let y = raw_y.clamp(0, 502);
        (x, y, y * 765 + x)
    };
    if (x, y) == (state.mouse_x, state.mouse_y) {
        state.duplicates = (state.duplicates + 1).min(2047);
        return;
    }
    let dx = x - state.mouse_x;
    let dy = y - state.mouse_y;
    state.mouse_x = x;
    state.mouse_y = y;
    if state.duplicates < 8 && (-32..=31).contains(&dx) && (-32..=31).contains(&dy) {
        packet.p2((state.duplicates << 12) + ((dx + 32) << 6) + dy + 32);
    } else if state.duplicates < 8 {
        packet.p3((state.duplicates << 19) + 8388608 + coordinate);
    } else {
        packet.p4((state.duplicates << 19) - 1073741824 + coordinate);
    }
    state.duplicates = 0;
}

pub(super) fn mouse_click_377(
    packet: &mut Packet,
    state: &mut Outbound377,
    button: i32,
    x: i32,
    y: i32,
    click_time: i64,
) {
    let elapsed = ((click_time - state.last_click_time) / 50).min(4095) as i32;
    state.last_click_time = click_time;
    let x = x.clamp(0, 764);
    let y = y.clamp(0, 502);
    let coordinate = y * 765 + x;
    let button = i32::from(button == 2);
    packet.p1_enc(ClientProt377::EVENT_MOUSE_CLICK.id);
    packet.p4(elapsed
        .wrapping_shl(20)
        .wrapping_add(button.wrapping_shl(19))
        .wrapping_add(coordinate));
}

pub(super) fn camera_position_377(packet: &mut Packet, pitch: i32, yaw: i32) {
    packet.p1_enc(ClientProt377::EVENT_CAMERA_POSITION.id);
    p2_alt1(packet, pitch);
    p2_alt1(packet, yaw);
}

pub(super) fn focus_377(packet: &mut Packet, focused: bool) {
    packet.p1_enc(ClientProt377::EVENT_APPLET_FOCUS.id);
    packet.p1(i32::from(focused));
}

/// Emit Java's `RESUME_P_NAMEDIALOG` response (206), with a base-37 name.
///
/// Java: `Client.java:4914-4919`.
pub(crate) fn resume_p_namedialog_377(packet: &mut Packet, name: &str) {
    packet.p1_enc(ClientProt377::RESUME_P_NAMEDIALOG.id);
    let name_hash = crate::util::JString::to_userhash(name);
    packet.p8(i64::try_from(name_hash).expect("12-character base-37 names fit in i64"));
}

/// Emit Java's `EVENT_SYNTH_ERROR` reporting-enabled or disabled form.
///
/// Java: `Client.java:3841-3850`.
pub(crate) fn event_synth_error_377(packet: &mut Packet, wave_id: i32, report_wave_id: bool) {
    packet.p1_enc(ClientProt377::EVENT_SYNTH_ERROR.id);
    packet.p2(if report_wave_id { wave_id & 0x7fff } else { -1 });
}
