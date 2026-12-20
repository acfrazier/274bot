//! Primary 289 input telemetry; no server policy or renderer ownership.
use super::client::Client;
use crate::io::ClientProt;

#[derive(Default)]
pub(crate) struct Outbound289 {
    camera_delay: u8,
    camera_pending: bool,
    blurred: bool,
    last_click_time: i64,
    pub(crate) cyclelogic4: u16,
    pub(crate) cyclelogic5: u8,
    mouse_x: i32,
    mouse_y: i32,
    duplicates: i32,
}

impl Client {
    pub(crate) fn cold_login_input_289(&mut self) {
        // J274 Client.java:3610-3614, J289:8411-8415/8430. Reset click and
        // focus capture; last coordinates/camera/cycle counters persist.
        if let Some(state) = self.revision_state.legacy_outbound_mut() {
            state.last_click_time = 0;
            state.duplicates = 0;
            state.blurred = false;
        }
        self.shell.focused = true;
        self.shell.idle_cycles = 0;
        if let Some(shared) = &self.shell.mouse_samples {
            shared
                .lock()
                .expect("mouse samples lock poisoned")
                .samples
                .clear();
        }
    }

    fn mouse_packet_289(&mut self) {
        let opcode = self.client_opcode(ClientProt::EVENT_MOUSE_MOVE);
        let Some(shared) = &self.shell.mouse_samples else {
            return;
        };
        let mut recorder = shared.lock().expect("mouse samples lock poisoned");
        if !self.mouse_tracked {
            recorder.samples.clear();
            return;
        }
        if self.shell.mouse_click_button == 0 && recorder.samples.len() < 40 {
            return;
        }
        self.out.p1_enc(opcode);
        self.out.p1(0);
        let start = self.out.pos;
        let Some(state) = self.revision_state.legacy_outbound_mut() else {
            return;
        };
        while self.out.pos - start < 240 {
            let Some((raw_x, raw_y)) = recorder.samples.pop_front() else {
                break;
            };
            let (x, y, coordinate) = mouse_coordinate(raw_x, raw_y);
            if (x, y) == (state.mouse_x, state.mouse_y) {
                state.duplicates = (state.duplicates + 1).min(2047);
                continue;
            }
            let dx = x - state.mouse_x;
            let dy = y - state.mouse_y;
            state.mouse_x = x;
            state.mouse_y = y;
            write_mouse_sample(&mut self.out, state.duplicates, dx, dy, coordinate);
            state.duplicates = 0;
        }
        self.out.psize1((self.out.pos - start) as i32);
    }
}

fn mouse_coordinate(raw_x: i32, raw_y: i32) -> (i32, i32, i32) {
    if (raw_x, raw_y) == (-1, -1) {
        (-1, -1, 524287)
    } else {
        let x = raw_x.clamp(0, 764);
        let y = raw_y.clamp(0, 502);
        (x, y, y * 765 + x)
    }
}

fn write_mouse_sample(
    out: &mut crate::io::Packet,
    duplicates: i32,
    dx: i32,
    dy: i32,
    coordinate: i32,
) {
    if duplicates < 8 && (-32..=31).contains(&dx) && (-32..=31).contains(&dy) {
        out.p2((duplicates << 12) + ((dx + 32) << 6) + dy + 32);
    } else if duplicates < 8 {
        out.p3((duplicates << 19) + coordinate + 8388608);
    } else {
        out.p4((duplicates << 19) + coordinate - 1073741824);
    }
}

impl Client {
    pub(crate) fn input_packets_289(&mut self) {
        self.mouse_packet_289();
        self.mouse_click_packet_289();
        self.camera_packet_289();
        self.focus_packet_289();
    }

    fn mouse_click_packet_289(&mut self) {
        // J:5882-5907: snapshot before drag/tutorial/menu consume the click.
        if self.shell.mouse_click_button == 0 {
            return;
        }
        let Some(state) = self.revision_state.legacy_outbound_mut() else {
            return;
        };
        let elapsed = ((self.shell.mouse_click_time - state.last_click_time) / 50).min(4095) as i32;
        state.last_click_time = self.shell.mouse_click_time;
        let coordinate =
            self.shell.mouse_click_y.clamp(0, 502) * 765 + self.shell.mouse_click_x.clamp(0, 764);
        let button = i32::from(self.shell.mouse_click_button == 2);
        self.out
            .p1_enc(self.client_opcode(ClientProt::EVENT_MOUSE_CLICK));
        self.out.p4((elapsed << 20) + (button << 19) + coordinate);
    }

    fn camera_packet_289(&mut self) {
        let Some(state) = self.revision_state.legacy_outbound_mut() else {
            return;
        };
        state.camera_delay = state.camera_delay.saturating_sub(1);
        if self.shell.key_held[1..=4].contains(&1) {
            state.camera_pending = true;
        }
        // J:5909-5920: input is latched while rate-limited; pitch then yaw.
        if state.camera_pending && state.camera_delay == 0 {
            state.camera_delay = 20;
            state.camera_pending = false;
            self.out
                .p1_enc(self.client_opcode(ClientProt::EVENT_CAMERA_POSITION));
            self.out.p2(self.orbit_camera_pitch);
            self.out.p2(self.orbit_camera_yaw);
        }
    }

    fn focus_packet_289(&mut self) {
        let send_focus = self
            .revision_state
            .legacy_outbound_mut()
            .is_some_and(|state| {
                if state.blurred == self.shell.focused {
                    state.blurred = !self.shell.focused;
                    true
                } else {
                    false
                }
            });
        if send_focus {
            self.out
                .p1_enc(self.client_opcode(ClientProt::EVENT_APPLET_FOCUS));
            self.out.p1(i32::from(self.shell.focused));
        }
    }
}
