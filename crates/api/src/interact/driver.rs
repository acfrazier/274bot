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
pub fn enter_driver_packet_scope_for_test() -> DriverPacketScopeGuard {
    DriverPacketScopeGuard(DRIVER_PACKET_SCOPE.replace(true))
}

#[cfg(feature = "test-support")]
#[doc(hidden)]
pub struct DriverPacketScopeGuard(bool);

#[cfg(feature = "test-support")]
impl Drop for DriverPacketScopeGuard {
    fn drop(&mut self) {
        DRIVER_PACKET_SCOPE.set(self.0);
    }
}

/// Opaque checkpoint of an encrypted packet sink, produced by a concrete
/// [`Driver`] and consumed by [`Driver::trace_packets`].
pub struct PacketCheckpoint {
    inner: Box<dyn std::any::Any + std::marker::Send>,
}

impl PacketCheckpoint {
    /// Wrap a driver-specific checkpoint state.
    pub fn new<T: std::any::Any + std::marker::Send + 'static>(state: T) -> Self {
        Self {
            inner: Box::new(state),
        }
    }

    /// Recover the driver-specific checkpoint state.
    pub fn downcast<T: std::any::Any + std::marker::Send + 'static>(self) -> Result<Box<T>, Self> {
        self.inner.downcast::<T>().map_err(|inner| Self { inner })
    }
}

/// A received identity whose operation requires a current client-built row.
#[derive(Clone, Copy)]
pub enum NativeMenuTarget<'a> {
    NpcTalk(&'a crate::snapshot::NpcView),
    Component {
        widget: &'a crate::snapshot::WidgetView,
        action: i32,
    },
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
    fn revision(&self) -> ClientRevision {
        ClientRevision::R274
    }
    fn cheat_admission(&self) -> crate::domain::CheatAdmission {
        crate::domain::CheatAdmission::Denied
    }
    fn send_cheat(&mut self, _cmd: &str) -> crate::domain::CheatSend {
        match self.cheat_admission() {
            crate::domain::CheatAdmission::Denied => {
                crate::domain::CheatSend::Refused(crate::domain::CheatRefusal::NotAuthorized)
            }
            crate::domain::CheatAdmission::Remote(transport) => {
                crate::domain::CheatSend::Refused(crate::domain::CheatRefusal::RemoteProfile {
                    transport,
                })
            }
            crate::domain::CheatAdmission::Granted => {
                crate::domain::CheatSend::Refused(crate::domain::CheatRefusal::Offline)
            }
        }
    }
    fn set_menu(&mut self, slot: i32, action: i32, a: i32, b: i32, c: i32);
    fn do_action(&mut self, slot: i32) -> bool;
    fn dispatch_native_menu(
        &mut self,
        _snapshot: &GameSnapshot,
        _target: NativeMenuTarget<'_>,
    ) -> Result<(), SendReason> {
        Err(SendReason::MenuUnavailable)
    }
    fn try_move(&mut self, request: TryMoveRequest) -> bool;
    fn send_pending_door_step(&mut self, x: i32, z: i32) -> bool {
        if self.revision() == ClientRevision::R377 {
            return false;
        }
        Send::move_gameclick(false, x, z, &[])
            .and_then(|send| self.send_packet(&send))
            .is_ok()
    }
    fn local_route(&self) -> Option<(i32, i32)>;
    fn build_base(&self) -> (i32, i32);
    fn loc_typecode(&self, scene_x: i32, scene_z: i32) -> Option<i32>;
    fn send_packet(&mut self, packet: &Send) -> Result<(), crate::prot::PacketError>;
    fn send_public_message(&mut self, _text: &str) -> bool {
        false
    }
    fn finish_pending_packet(&mut self) {}
    fn flush_out(&mut self) -> bool {
        false
    }
    fn packet_commit_count(&self) -> Option<u64> {
        None
    }
    fn packet_checkpoint(&self) -> Option<Box<PacketCheckpoint>> {
        None
    }
    fn trace_packets(&self, _checkpoint: PacketCheckpoint, _visit: &mut dyn FnMut(u8)) -> bool {
        false
    }
    fn count_dialog_submitted(&mut self) {}
    fn login(&mut self, username: &str, password: &str, reconnect: bool) -> bool;
    fn click_side_tab(&mut self, _tab: i32) -> bool {
        false
    }
    fn set_orbit_camera_yaw(&mut self, _yaw: i32) -> bool {
        false
    }
    fn set_orbit_camera_pitch(&mut self, _pitch: i32) -> bool {
        false
    }
    fn count_dialog_open(&self) -> bool {
        false
    }
    fn social_prompt_open(&self) -> bool {
        false
    }
    fn can_enqueue_key(&self) -> bool {
        true
    }
    fn apply_key(&mut self, _down: bool, _java_code: i32, _ch: i32) {}
    fn handle_chat_input(&mut self) {}
    fn unread_keys_pending(&self) -> bool {
        false
    }
    fn consume_chat_key(&mut self, _key: i32) {}
    fn note_input_activity(&mut self) {}
    fn ensure_widgets(&mut self, _snapshot: &mut GameSnapshot) {}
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
