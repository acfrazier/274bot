//! A camera wire writes the client's orbit camera and nothing else, even
//! while the guardian's hold freezes walks.

use api::interact::{Driver, NativeMenuTarget, SendReason, TryMoveRequest};
use api::snapshot::GameSnapshot;

use super::{dispatch_wires, WireCmd};

/// A driver that records camera writes and refuses everything else.
#[derive(Default)]
struct CameraDriver {
    yaws: Vec<i32>,
    pitches: Vec<i32>,
}

impl Driver for CameraDriver {
    fn set_orbit_camera_yaw(&mut self, yaw: i32) -> bool {
        self.yaws.push(yaw);
        true
    }
    fn set_orbit_camera_pitch(&mut self, pitch: i32) -> bool {
        self.pitches.push(pitch);
        true
    }
    fn set_menu(&mut self, _: i32, _: i32, _: i32, _: i32, _: i32) {
        panic!("a camera wire sent a menu action");
    }
    fn do_action(&mut self, _: i32) -> bool {
        panic!("a camera wire dispatched an action");
    }
    fn dispatch_native_menu(
        &mut self,
        _: &GameSnapshot,
        _: NativeMenuTarget<'_>,
    ) -> Result<(), SendReason> {
        panic!("a camera wire dispatched a native menu action");
    }
    fn try_move(&mut self, _: TryMoveRequest) -> bool {
        panic!("a camera wire moved the bot");
    }
    fn local_route(&self) -> Option<(i32, i32)> {
        None
    }
    fn build_base(&self) -> (i32, i32) {
        (0, 0)
    }
    fn loc_typecode(&self, _: i32, _: i32) -> Option<i32> {
        None
    }
    fn send_packet(&mut self, _: &api::prot::Send) -> Result<(), api::prot::PacketError> {
        panic!("a camera wire sent a packet");
    }
    fn login(&mut self, _: &str, _: &str, _: bool) -> bool {
        panic!("a camera wire attempted login");
    }
}

#[test]
fn a_camera_wire_writes_yaw_and_pitch_and_the_last_of_a_batch_wins() {
    let mut driver = CameraDriver::default();
    let cmds = vec![
        WireCmd::Camera {
            yaw: 100,
            pitch: 200,
        },
        WireCmd::Camera {
            yaw: 132,
            pitch: 216,
        },
    ];
    dispatch_wires(&mut driver, &GameSnapshot::new(), cmds, false);
    assert_eq!((driver.yaws, driver.pitches), (vec![132], vec![216]));
}

#[test]
fn the_guardians_hold_freezes_walks_but_not_the_camera() {
    let mut driver = CameraDriver::default();
    let cmds = vec![
        WireCmd::Walk {
            x: 3200,
            z: 3200,
            level: 0,
        },
        WireCmd::Camera {
            yaw: 512,
            pitch: 128,
        },
    ];
    dispatch_wires(&mut driver, &GameSnapshot::new(), cmds, true);
    assert_eq!((driver.yaws, driver.pitches), (vec![512], vec![128]));
}
