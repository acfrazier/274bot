//! Live `api::interact::Driver` and `api::prot::Out` implementations over `Client`.

use api::interact::{
    press, Driver, NativeMenuTarget, PacketCheckpoint, SendReason, TryMoveLoc, TryMoveRequest,
    CC_LOGOUT,
};
use api::prot::{Out, PacketError, PacketLength, Send as PacketSend};
use api::snapshot::GameSnapshot;
use api::{CheatAdmission, CheatSend, ClientRevision};
use client::client::Client as RawClient;
use client::config::IfType;
use client::io::{Isaac, Packet};

use crate::client_handle::Client;

mod native_menu;

/// Adapter implementing `api::prot::Out` over a live `client::io::Packet`.
pub struct PacketSink<'a>(pub &'a mut Packet);

impl Out for PacketSink<'_> {
    fn p1_enc(&mut self, opcode: i32) {
        self.0.p1_enc(opcode);
    }

    fn p1(&mut self, value: i32) {
        self.0.p1(value);
    }

    fn p2(&mut self, value: i32) {
        self.0.p2(value);
    }

    fn p4(&mut self, value: i32) {
        self.0.p4(value);
    }

    #[cfg(any(test, feature = "test-support"))]
    fn pjstr(&mut self, s: &str) {
        self.0.pjstr(s);
    }

    fn pbytes(&mut self, bytes: &[u8]) {
        self.0.pdata(bytes, 0, bytes.len());
    }

    fn finish_packet(&mut self) {
        self.0.finish_packet();
    }
}

struct ClientCheckpointState {
    start: usize,
    cipher: Option<Isaac>,
}

/// Capture a packet checkpoint for a live `Client`.
pub fn capture_packet_checkpoint(client: &Client) -> PacketCheckpoint {
    PacketCheckpoint::new(ClientCheckpointState {
        start: client.out.pos,
        cipher: client.out.random.clone(),
    })
}

#[cfg(feature = "test-support")]
fn driver_packet_scope_for_test<T>(client: &mut Client, write: impl FnOnce(&mut Client) -> T) -> T {
    client.out.finish_packet();
    let _scope = api::interact::enter_driver_packet_scope_for_test();
    let result = write(client);
    client.out.finish_packet();
    result
}

impl Driver for Client {
    fn revision(&self) -> ClientRevision {
        Client::revision(self)
    }

    fn cheat_admission(&self) -> CheatAdmission {
        Client::cheat_admission(self)
    }

    fn send_cheat(&mut self, cmd: &str) -> CheatSend {
        #[cfg(feature = "test-support")]
        {
            driver_packet_scope_for_test(self, |client| Client::send_cheat(client, cmd))
        }
        #[cfg(not(feature = "test-support"))]
        Client::send_cheat(self, cmd)
    }

    fn set_menu(&mut self, slot: i32, action: i32, a: i32, b: i32, c: i32) {
        self.menu_action[slot as usize] = action;
        self.menu_param_a[slot as usize] = a;
        self.menu_param_b[slot as usize] = b;
        self.menu_param_c[slot as usize] = c;
    }

    fn do_action(&mut self, slot: i32) -> bool {
        #[cfg(feature = "test-support")]
        {
            driver_packet_scope_for_test(self, |client| {
                client.doAction(slot);
                true
            })
        }
        #[cfg(not(feature = "test-support"))]
        {
            self.doAction(slot);
            true
        }
    }

    fn dispatch_native_menu(
        &mut self,
        snapshot: &GameSnapshot,
        target: NativeMenuTarget<'_>,
    ) -> Result<(), SendReason> {
        native_menu::dispatch(self, snapshot, target)
    }

    fn try_move(&mut self, request: TryMoveRequest) -> bool {
        let TryMoveRequest {
            src_x,
            src_z,
            dx,
            dz,
            try_nearest,
            loc:
                TryMoveLoc {
                    width: loc_width,
                    length: loc_length,
                    angle: loc_angle,
                    shape: loc_shape,
                },
            forceapproach,
            move_type: r#type,
        } = request;
        #[cfg(feature = "test-support")]
        {
            driver_packet_scope_for_test(self, |client| {
                client.tryMove(
                    src_x,
                    src_z,
                    dx,
                    dz,
                    try_nearest,
                    loc_width,
                    loc_length,
                    loc_angle,
                    loc_shape,
                    forceapproach,
                    r#type,
                )
            })
        }
        #[cfg(not(feature = "test-support"))]
        self.tryMove(
            src_x,
            src_z,
            dx,
            dz,
            try_nearest,
            loc_width,
            loc_length,
            loc_angle,
            loc_shape,
            forceapproach,
            r#type,
        )
    }

    fn send_pending_door_step(&mut self, x: i32, z: i32) -> bool {
        if self.revision() == ClientRevision::R377 {
            return self.write_pending_door_step_377(x, z);
        }
        PacketSend::move_gameclick(false, x, z, &[])
            .and_then(|send| self.send_packet(&send))
            .is_ok()
    }

    fn local_route(&self) -> Option<(i32, i32)> {
        self.local_player
            .as_ref()
            .map(|p| (p.route_x[0], p.route_z[0]))
    }

    fn build_base(&self) -> (i32, i32) {
        (self.map_build_base_x, self.map_build_base_z)
    }

    fn loc_typecode(&self, scene_x: i32, scene_z: i32) -> Option<i32> {
        if !(0..104).contains(&scene_x) || !(0..104).contains(&scene_z) {
            return None;
        }
        use client::dash3d::LocLayer as L;
        let level = self.minusedlevel;
        [L::WALL, L::WALL_DECOR, L::GROUND]
            .into_iter()
            .find_map(|layer| self.loc_word(level, scene_x, scene_z, layer))
            .map(|word| word.typecode)
            .or_else(|| {
                let gd = self.gd_type(level, scene_x, scene_z);
                (gd != 0).then_some(gd)
            })
    }

    fn send_packet(&mut self, packet: &PacketSend) -> Result<(), PacketError> {
        let rev = self.revision();
        #[cfg(feature = "test-support")]
        {
            driver_packet_scope_for_test(self, |client| {
                let mut sink = PacketSink(&mut client.out);
                packet.write_for_revision(rev, &mut sink)
            })
        }
        #[cfg(not(feature = "test-support"))]
        {
            let mut sink = PacketSink(&mut self.out);
            packet.write_for_revision(rev, &mut sink)
        }
    }

    fn send_public_message(&mut self, text: &str) -> bool {
        PacketSend::message_public(0, 0, text)
            .and_then(|packet| self.send_packet(&packet))
            .is_ok()
    }

    fn finish_pending_packet(&mut self) {
        self.out.finish_packet();
    }

    fn flush_out(&mut self) -> bool {
        let raw = self.as_raw_mut();
        raw.out.finish_packet();
        let pos = raw.out.pos;
        if pos == 0 {
            return false;
        }
        let Some(stream) = raw.stream.as_mut() else {
            return false;
        };
        let ok = stream.write(raw.out.data(), pos).is_ok();
        raw.out.pos = 0;
        raw.last_outbound = std::time::Instant::now();
        ok
    }

    fn packet_commit_count(&self) -> Option<u64> {
        self.out.committed_packet_count()
    }

    fn packet_checkpoint(&self) -> Option<Box<PacketCheckpoint>> {
        Some(Box::new(capture_packet_checkpoint(self)))
    }

    fn trace_packets(&self, checkpoint: PacketCheckpoint, visit: &mut dyn FnMut(u8)) -> bool {
        let Ok(mut state) = checkpoint.downcast::<ClientCheckpointState>() else {
            return false;
        };
        let Some(bytes) = self.out.data().get(state.start..self.out.pos) else {
            return false;
        };
        let revision = self.revision();
        let mut cursor = 0;
        while cursor < bytes.len() {
            let random = state.cipher.as_mut().map_or(0, |cipher| cipher.next_int());
            let opcode = bytes[cursor].wrapping_sub(random as u8);
            cursor += 1;
            let Some(metadata) = api::prot::packet_metadata(revision, opcode) else {
                return false;
            };
            let Some(end) = packet_end(bytes, cursor, metadata.length) else {
                return false;
            };
            visit(opcode);
            cursor = end;
        }
        true
    }

    fn count_dialog_submitted(&mut self) {
        self.dialog_input_open = false;
        self.redraw_chat = true;
    }

    fn login(&mut self, username: &str, password: &str, reconnect: bool) -> bool {
        RawClient::login(self.as_raw_mut(), username, password, reconnect).is_ok()
    }

    fn click_side_tab(&mut self, tab: i32) -> bool {
        let Some(&bound) = self.side_icon.get(tab as usize) else {
            return false;
        };
        if bound == -1 {
            return false;
        }
        self.active_icon = tab;
        self.redraw_side = true;
        self.redraw_icons = true;
        true
    }

    fn set_orbit_camera_yaw(&mut self, yaw: i32) -> bool {
        self.orbit_camera_yaw = yaw;
        self.orbit_camera_yaw_velocity = 0;
        true
    }

    fn set_orbit_camera_pitch(&mut self, pitch: i32) -> bool {
        self.orbit_camera_pitch = pitch.clamp(128, 383);
        self.orbit_camera_pitch_velocity = 0;
        true
    }

    fn count_dialog_open(&self) -> bool {
        self.dialog_input_open
    }

    fn social_prompt_open(&self) -> bool {
        self.social_input_open
    }

    fn can_enqueue_key(&self) -> bool {
        let next = (self.shell.key_queue_write + 1) & 0x7f;
        next != self.shell.key_queue_read
    }

    fn apply_key(&mut self, down: bool, java_code: i32, ch: i32) {
        self.shell.apply_key(down, java_code, ch);
    }

    fn handle_chat_input(&mut self) {
        #[cfg(feature = "test-support")]
        driver_packet_scope_for_test(self, |client| {
            RawClient::handle_chat_input(client.as_raw_mut())
        });
        #[cfg(not(feature = "test-support"))]
        RawClient::handle_chat_input(self.as_raw_mut());
    }

    fn unread_keys_pending(&self) -> bool {
        self.shell.key_queue_write != self.shell.key_queue_read
    }

    fn consume_chat_key(&mut self, key: i32) {
        #[cfg(feature = "test-support")]
        driver_packet_scope_for_test(self, |client| {
            client.out.observe_foreign_local_input();
            RawClient::consume_chat_key(client.as_raw_mut(), key);
        });
        #[cfg(not(feature = "test-support"))]
        {
            self.out.observe_foreign_local_input();
            RawClient::consume_chat_key(self.as_raw_mut(), key);
        }
    }

    fn note_input_activity(&mut self) {
        self.shell.idle_cycles = 0;
    }
}

/// Slot index of the first interface whose client code is the logout button.
pub fn logout_iface_id(ifaces: &[Option<Box<IfType>>]) -> Option<i32> {
    for (i, c) in ifaces.iter().enumerate() {
        if let Some(c) = c.as_ref() {
            if c.client_code == CC_LOGOUT {
                return Some(i as i32);
            }
        }
    }
    None
}

/// Press the logout button (`IF_BUTTON` on the `CC_LOGOUT` interface).
pub fn logout<D: Driver + ?Sized>(driver: &mut D, ifaces: &[Option<Box<IfType>>]) -> bool {
    let Some(id) = logout_iface_id(ifaces) else {
        return false;
    };
    press(driver, id)
}

fn packet_end(bytes: &[u8], cursor: usize, length_field: i32) -> Option<usize> {
    let (length, after_length) = match length_field {
        length if length >= 0 => (length as usize, cursor),
        -1 => {
            let &length = bytes.get(cursor)?;
            (usize::from(length), cursor + 1)
        }
        -2 => {
            let end = cursor.checked_add(2).filter(|&end| end <= bytes.len())?;
            let length = usize::from(u16::from_be_bytes([bytes[cursor], bytes[cursor + 1]]));
            PacketLength::VarShort
                .validate(length)
                .is_ok()
                .then_some((length, end))?
        }
        _ => return None,
    };
    after_length
        .checked_add(length)
        .filter(|&end| end <= bytes.len())
}
