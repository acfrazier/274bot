use super::*;

mod ops;

pub use ops::*;
/// The run-on orb; `set_run(true)` presses it through `doAction` IF_BUTTON.
/// 274 draws it on controls overlay 147 (`controls:com_5`).
pub const RUN_ORB_IFACE: i32 = 153;
/// The run-off orb; `set_run(false)` presses it.
pub const RUN_ORB_OFF: i32 = 152;
/// Lumbridge courtyard hop (`tele` arg). Same as rs2b0t `mainlandAccount`.
pub const OFF_ISLAND_TELE: &str = "0,50,50,20,20";

#[cfg(feature = "test-support")]
thread_local! {
    static DRIVER_PACKET_SCOPE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static CLASSIFIED_DRIVER_PACKETS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Read the current slot thread's real, host-classified Driver packet total.
#[cfg(feature = "test-support")]
pub fn classified_driver_packet_count_for_test() -> u64 {
    CLASSIFIED_DRIVER_PACKETS.get()
}

/// Record a real sink commit after the host determines its request lineage.
/// Ordinary Driver calls use a test-only scope; ordered requests retain their
/// production lineage. Client-owned packets outside either scope do not count.
#[cfg(feature = "test-support")]
pub fn record_classified_driver_packet_for_test(owned_request: bool) {
    if owned_request || DRIVER_PACKET_SCOPE.get() {
        CLASSIFIED_DRIVER_PACKETS.set(
            CLASSIFIED_DRIVER_PACKETS
                .get()
                .checked_add(1)
                .expect("the test packet counter cannot exhaust u64"),
        );
    }
}

#[cfg(feature = "test-support")]
fn driver_packet_scope_for_test<T>(client: &mut Client, write: impl FnOnce(&mut Client) -> T) -> T {
    struct RestoreScope(bool);
    impl Drop for RestoreScope {
        fn drop(&mut self) {
            DRIVER_PACKET_SCOPE.set(self.0);
        }
    }
    client.out.finish_packet();
    let _scope = RestoreScope(DRIVER_PACKET_SCOPE.replace(true));
    let result = write(client);
    client.out.finish_packet();
    result
}

/// Checkpoint of the actual encrypted packet sink. The checkpoint retains only
/// its cursor and cipher, never payload bytes or per-bot state.
pub struct PacketCheckpoint {
    start: usize,
    cipher: Option<client::io::Isaac>,
}

impl PacketCheckpoint {
    /// Capture a real client's current outgoing cursor and cipher without
    /// allocating. Consume this checkpoint with [`Driver::trace_packets`]
    /// before the client's next socket flush.
    pub fn capture(client: &Client) -> Self {
        Self {
            start: client.out.pos,
            cipher: client.out.random.clone(),
        }
    }
}

/// One client `tryMove` walk: the source tile, the walk delta, the location
/// footprint it approaches and the move kind the client encodes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TryMoveRequest {
    pub src_x: i32,
    pub src_z: i32,
    pub dx: i32,
    pub dz: i32,
    pub try_nearest: bool,
    pub loc: TryMoveLoc,
    pub forceapproach: i32,
    pub move_type: i32,
}

/// The location footprint a `tryMove` walk approaches.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TryMoveLoc {
    pub width: i32,
    pub length: i32,
    pub angle: i32,
    pub shape: i32,
}

/// The send-side driver the kernel writes through. `Client` implements it
/// over `doAction`/`tryMove`/`out`; tests use a recording stub.
pub trait Driver {
    /// Protocol revision captured by the bound session. Legacy recorders and
    /// stubs keep the existing revision-274 behavior by default.
    fn revision(&self) -> ClientRevision {
        ClientRevision::R274
    }
    /// Host-owned admission. Recorders and unbound stubs deny by default.
    fn cheat_admission(&self) -> client::CheatAdmission {
        client::CheatAdmission::Denied
    }
    /// Send through the concrete driver's cheat boundary. Unbound stubs cannot
    /// encode this packet; the real client implementation delegates to
    /// `Client::send_cheat`, the sole native encoder.
    fn send_cheat(&mut self, _cmd: &str) -> client::CheatSend {
        match self.cheat_admission() {
            client::CheatAdmission::Denied => {
                client::CheatSend::Refused(client::CheatRefusal::NotAuthorized)
            }
            client::CheatAdmission::Remote(transport) => {
                client::CheatSend::Refused(client::CheatRefusal::RemoteProfile { transport })
            }
            client::CheatAdmission::Granted => {
                client::CheatSend::Refused(client::CheatRefusal::Offline)
            }
        }
    }
    /// Write a menu option at `slot` (the `doAction` path).
    fn set_menu(&mut self, slot: i32, action: i32, a: i32, b: i32, c: i32);
    /// Dispatch the menu option at `slot`. Returns true iff the driver
    /// accepted the action.
    fn do_action(&mut self, slot: i32) -> bool;
    /// Build and immediately dispatch one exact current client row.
    /// Drivers without native menu construction refuse without a send.
    fn dispatch_native_menu(
        &mut self,
        _snapshot: &GameSnapshot,
        _target: NativeMenuTarget<'_>,
    ) -> Result<(), SendReason> {
        Err(SendReason::MenuUnavailable)
    }
    /// Queue a walk (the `tryMove` path). Returns true iff a route exists.
    fn try_move(&mut self, request: TryMoveRequest) -> bool;
    /// Emit the already-validated cardinal step after opening a door, without
    /// consulting local collision before the server's door update arrives.
    /// Revision 377 requires the native client's encoder; unbound drivers deny.
    fn send_pending_door_step(&mut self, x: i32, z: i32) -> bool {
        if self.revision() == ClientRevision::R377 {
            return false;
        }
        Send::move_gameclick(false, x, z, &[])
            .and_then(|send| self.send_packet(&send))
            .is_ok()
    }
    /// The route origin tile (local player), in the client's build-area
    /// (scene-relative) space, as `route_x[0]`/`route_z[0]`.
    fn local_route(&self) -> Option<(i32, i32)>;
    /// The scene origin (`map_build_base_x`, `map_build_base_z`): absolute
    /// world tiles are `base + scene` coords, so walk targets and loc
    /// tiles from the nav grid (absolute) translate by subtracting this.
    /// Test drivers return `(0, 0)` so absolute == scene.
    fn build_base(&self) -> (i32, i32);
    /// Packed loc typecode at a scene tile (`wall.typecode` / scenery),
    /// the value `interact_with_loc` matches via `type_code2`. Test
    /// drivers return `None` so [`op_loc`] falls back to the loc id.
    fn loc_typecode(&self, scene_x: i32, scene_z: i32) -> Option<i32>;
    /// Emit one typed packet using this driver's bound revision.
    /// Required in every build, including opt-in test recorders.
    fn send_packet(&mut self, packet: &Send) -> Result<(), crate::prot::PacketError>;
    /// Encode and send a typed MESSAGE_PUBLIC action. The default refuses;
    /// the real Client implementation uses `prot::Send::message_public`.
    fn send_public_message(&mut self, _text: &str) -> bool {
        false
    }
    /// Complete observation of the previous producer's packet without writing bytes.
    /// Call before changing input lineage or measuring a new row's commits.
    /// Recording drivers have no deferred packet observation.
    fn finish_pending_packet(&mut self) {}
    /// Flush any buffered outbound packets to the stream as one write.
    /// Returns `true` when non-empty buffered bytes were written; recording
    /// stubs have no socket and default to `false`.
    fn flush_out(&mut self) -> bool {
        false
    }
    /// Return the monotonic count of packets committed to the normal encrypted sink.
    /// Drivers without a real sink return `None`; action costs are not a substitute.
    fn packet_commit_count(&self) -> Option<u64> {
        None
    }
    /// Optional real-sink instrumentation, not an estimate from action costs.
    fn packet_checkpoint(&self) -> Option<Box<PacketCheckpoint>> {
        None
    }
    /// Visit opcodes actually written since the checkpoint. `false` means the
    /// sink could not be decoded completely and must not be used as proof.
    fn trace_packets(&self, _checkpoint: PacketCheckpoint, _visit: &mut dyn FnMut(u8)) -> bool {
        false
    }
    /// Dismiss the local amount prompt after a successful count submission,
    /// matching the client's keyboard path. Recorders may have no local UI.
    fn count_dialog_submitted(&mut self) {}
    /// Queue a login handshake. Returns true iff the driver accepted it.
    fn login(&mut self, username: &str, password: &str, reconnect: bool) -> bool;
    /// Switch the active side tab locally, the client's
    /// `handle_tab_clicks` behavior (flip `active_icon` + redraw flags).
    /// Returns false when `tab` is not a bound side icon. Defaults to
    /// false for stubs that do not model the side icons.
    fn click_side_tab(&mut self, _tab: i32) -> bool {
        false
    }
    /// Host-side orbit yaw write (`Client::orbit_camera_yaw`); no opcode.
    /// Default no-op for recording stubs.
    fn set_orbit_camera_yaw(&mut self, _yaw: i32) -> bool {
        false
    }
    /// Host-side orbit pitch write (`Client::orbit_camera_pitch`, clamped to
    /// the client's 128-383); no opcode. Default no-op for recording stubs.
    fn set_orbit_camera_pitch(&mut self, _pitch: i32) -> bool {
        false
    }
    /// Local amount prompt (`Client.dialog_input_open`). Stubs have none.
    fn count_dialog_open(&self) -> bool {
        false
    }
    /// Social add/del/PM prompt, which `handle_chat_input` consumes before
    /// the amount dialog. Stubs have none.
    fn social_prompt_open(&self) -> bool {
        false
    }
    /// Whether `GameShell::apply_key` can enqueue without wrapping over an
    /// unread slot of the 128-entry ring. Stubs have no ring.
    fn can_enqueue_key(&self) -> bool {
        true
    }
    /// Existing GameShell key down/up. Default no-op for recorders.
    fn apply_key(&mut self, _down: bool, _java_code: i32, _ch: i32) {}
    /// Existing `Client::handle_chat_input` poll of the GameShell ring.
    fn handle_chat_input(&mut self) {}
    /// Unread GameShell ring entries. Stubs have none.
    fn unread_keys_pending(&self) -> bool {
        false
    }
    /// Existing single-character chat-branch body, without a frame poll.
    fn consume_chat_key(&mut self, _key: i32) {}
    /// Zero native GameShell idle after a successfully accepted input-class
    /// send. Recorders default to no-op; the real client driver writes
    /// `shell.idle_cycles = 0` the same way mouse/key entrypoints do.
    fn note_input_activity(&mut self) {}
}

impl Driver for Client {
    fn revision(&self) -> ClientRevision {
        Client::revision(self)
    }

    fn cheat_admission(&self) -> client::CheatAdmission {
        Client::cheat_admission(self)
    }
    fn send_cheat(&mut self, cmd: &str) -> client::CheatSend {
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
        Send::move_gameclick(false, x, z, &[])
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

    fn send_packet(&mut self, packet: &Send) -> Result<(), crate::prot::PacketError> {
        #[cfg(feature = "test-support")]
        {
            driver_packet_scope_for_test(self, |client| {
                packet.write_for_revision(client.revision(), &mut client.out)
            })
        }
        #[cfg(not(feature = "test-support"))]
        packet.write_for_revision(self.revision(), &mut self.out)
    }
    fn send_public_message(&mut self, text: &str) -> bool {
        Send::message_public(0, 0, text)
            .and_then(|packet| self.send_packet(&packet))
            .is_ok()
    }
    fn finish_pending_packet(&mut self) {
        self.out.finish_packet();
    }
    fn flush_out(&mut self) -> bool {
        self.out.finish_packet();
        let pos = self.out.pos;
        if pos == 0 {
            return false;
        }
        let Some(stream) = self.stream.as_mut() else {
            return false;
        };
        let ok = stream.write(self.out.data(), pos).is_ok();
        self.out.pos = 0;
        self.last_outbound = std::time::Instant::now();
        ok
    }
    fn packet_commit_count(&self) -> Option<u64> {
        self.out.committed_packet_count()
    }

    fn packet_checkpoint(&self) -> Option<Box<PacketCheckpoint>> {
        Some(Box::new(PacketCheckpoint::capture(self)))
    }

    fn trace_packets(&self, mut checkpoint: PacketCheckpoint, visit: &mut dyn FnMut(u8)) -> bool {
        let Some(bytes) = self.out.data().get(checkpoint.start..self.out.pos) else {
            return false;
        };
        let revision = Client::revision(self);
        let mut cursor = 0;
        while cursor < bytes.len() {
            let random = checkpoint
                .cipher
                .as_mut()
                .map_or(0, |cipher| cipher.next_int());
            let opcode = bytes[cursor].wrapping_sub(random as u8);
            cursor += 1;
            let Some(metadata) = crate::prot::packet_metadata(revision, opcode) else {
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
        Client::login(self, username, password, reconnect).is_ok()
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
        driver_packet_scope_for_test(self, Client::handle_chat_input);
        #[cfg(not(feature = "test-support"))]
        Client::handle_chat_input(self);
    }

    fn unread_keys_pending(&self) -> bool {
        self.shell.key_queue_write != self.shell.key_queue_read
    }

    fn consume_chat_key(&mut self, key: i32) {
        #[cfg(feature = "test-support")]
        driver_packet_scope_for_test(self, |client| {
            client.out.observe_foreign_local_input();
            Client::consume_chat_key(client, key);
        });
        #[cfg(not(feature = "test-support"))]
        {
            self.out.observe_foreign_local_input();
            Client::consume_chat_key(self, key);
        }
    }

    fn note_input_activity(&mut self) {
        self.shell.idle_cycles = 0;
    }
}

/// Queue a `CLIENT_CHEAT` (`::` command) through the ISAAC sink.
/// `cmd` is the cheat without the `::` prefix (Java `chatInput.substring(2)`).
/// `setstat <skill> 99` for the skills `[debugproc,maxme]` advances.
/// The debug heading and live nav kit share this list — never `~maxme`.
pub const MAXME_SETSTATS: &[&str] = &[
    "setstat attack 99",
    "setstat defence 99",
    "setstat strength 99",
    "setstat hitpoints 99",
    "setstat ranged 99",
    "setstat prayer 99",
    "setstat magic 99",
    "setstat cooking 99",
    "setstat woodcutting 99",
    "setstat fletching 99",
    "setstat fishing 99",
    "setstat firemaking 99",
    "setstat crafting 99",
    "setstat smithing 99",
    "setstat mining 99",
    "setstat herblore 99",
    "setstat agility 99",
    "setstat thieving 99",
    "setstat runecraft 99",
];

/// The logout button's client code (`IfType.client_code == 205`); the
/// client vetoes the press server-side, so this is the safe logout path.
pub const CC_LOGOUT: i32 = 205;

/// Decode one packet frame: the cursor just past the whole packet, or `None`
/// when the bytes do not form a valid frame.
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
            crate::prot::PacketLength::VarShort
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
