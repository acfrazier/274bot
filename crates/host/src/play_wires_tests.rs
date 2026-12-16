//! A camera wire writes the client's orbit camera and nothing else, even
//! while the guardian's hold freezes walks; an op or scene-walk wire is
//! resolved against the slot's snapshot and refused with its reason.

use api::interact::{Driver, NativeMenuTarget, SendReason, TryMoveRequest};
use api::obj_names::ItemDefView;
use api::snapshot::{
    ActorView, GameSnapshot, GroundItemView, LocLayer, LocView, NpcView, PlayerView, WorldTile,
};

use super::{dispatch_wires, OpRef, WireCmd};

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

const TILE: WorldTile = WorldTile {
    x: 3222,
    z: 3218,
    level: 0,
};

fn actions(labels: &[&str]) -> Vec<Option<String>> {
    labels
        .iter()
        .map(|label| Some((*label).to_owned()))
        .collect()
}

fn npc(index: usize, type_id: usize, labels: &[&str]) -> NpcView {
    NpcView {
        index,
        r#type: Some(type_id),
        name: Some("Hans".to_owned()),
        actions: actions(labels),
        tile: TILE,
        distance: 2,
        animation: -1,
        animation_frame: 0,
        pose_animation: -1,
        orientation: 0,
        target_orientation: 0,
        overhead_text: None,
        spot_animation: -1,
        spot_animation_stamp: 0,
        health: 0,
        total_health: 0,
        face_entity: -1,
        target: None,
        moving: false,
        running: false,
        in_combat: false,
        level: 0,
        size: 1,
        network: TILE,
        x: 0,
        z: 0,
        yaw: 0,
    }
}

fn actor(labels: &[&str]) -> ActorView {
    ActorView {
        name: Some("Ada".to_owned()),
        actions: actions(labels),
        tile: TILE,
        distance: 3,
        animation: -1,
        animation_frame: 0,
        pose_animation: -1,
        orientation: 0,
        target_orientation: 0,
        overhead_text: None,
        spot_animation: -1,
        spot_animation_stamp: 0,
        health: 0,
        total_health: 0,
        face_entity: -1,
        target: None,
        moving: false,
        running: false,
        in_combat: false,
    }
}

fn loc(typecode: i32, labels: &[&str]) -> LocView {
    LocView {
        typecode,
        info: 0,
        id: 1,
        name: Some("Door".to_owned()),
        description: None,
        actions: actions(labels),
        tile: TILE,
        distance: 1,
        layer: LocLayer::Wall,
        shape: 0,
        angle: 0,
        width: 1,
        length: 1,
        footprint_width: 1,
        footprint_length: 1,
        block_walk: true,
        block_range: false,
        active: true,
        animation: -1,
        map_function: -1,
        map_scene: -1,
        force_approach: 0,
    }
}

fn ground_item(id: i32, labels: &[&str]) -> GroundItemView {
    GroundItemView {
        def: ItemDefView {
            id,
            name: Some("Bones".to_owned()),
            stackable: false,
            members: false,
            base_value: 1,
            noted: false,
            certificate_link: -1,
            certificate_template: -1,
        },
        count: 1,
        actions: actions(labels),
        tile: TILE,
        distance: 0,
    }
}

fn world() -> GameSnapshot {
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_npcs(vec![npc(3, 5, &["Talk-to", "Attack"])]);
    snapshot.seed_players(vec![PlayerView {
        index: 7,
        actor: actor(&["Follow"]),
        network: TILE,
        combat_level: 3,
        skill_level: 3,
        headicons: 0,
        weapon: None,
    }]);
    snapshot.seed_locs(vec![loc(99, &["Open"])]);
    snapshot.seed_ground_items(vec![ground_item(526, &["Take"])]);
    snapshot
}

fn refusals(snapshot: &GameSnapshot, cmds: Vec<WireCmd>, hold: bool) -> Vec<String> {
    dispatch_wires(&mut CameraDriver::default(), snapshot, cmds, hold)
}

fn op(target: OpRef, operation: u8) -> WireCmd {
    WireCmd::Op { target, operation }
}

#[test]
fn an_op_for_a_target_that_left_is_refused_and_the_driver_is_not_touched() {
    let said = refusals(
        &world(),
        vec![op(
            OpRef::Npc {
                index: 9,
                type_id: Some(5),
            },
            1,
        )],
        false,
    );
    assert_eq!(said, vec!["Option 1 refused: the target left or changed"]);
}

#[test]
fn an_op_for_a_target_whose_type_changed_is_stale() {
    let replaced = OpRef::Npc {
        index: 3,
        type_id: Some(6),
    };
    assert_eq!(
        refusals(&world(), vec![op(replaced, 1)], false),
        vec!["Option 1 refused: the target left or changed"]
    );
}

#[test]
fn an_op_resolves_each_target_kind_in_the_snapshot_and_names_its_action() {
    let snapshot = world();
    let found = [
        (
            OpRef::Npc {
                index: 3,
                type_id: Some(5),
            },
            2,
            "Attack",
        ),
        (OpRef::Player { index: 7 }, 1, "Follow"),
        (
            OpRef::Loc {
                typecode: 99,
                x: TILE.x,
                z: TILE.z,
            },
            1,
            "Open",
        ),
        (
            OpRef::GroundItem {
                id: 526,
                x: TILE.x,
                z: TILE.z,
            },
            1,
            "Take",
        ),
    ];
    for (target, operation, label) in found {
        assert_eq!(
            refusals(&snapshot, vec![op(target, operation)], false),
            vec![format!("{label} refused: the bot has no client attached")],
            "{target:?}: resolved, then refused by the interaction gate"
        );
    }
}

#[test]
fn a_loc_or_ground_item_on_another_tile_is_not_the_same_target() {
    let snapshot = world();
    let moved = [
        OpRef::Loc {
            typecode: 99,
            x: TILE.x + 1,
            z: TILE.z,
        },
        OpRef::GroundItem {
            id: 526,
            x: TILE.x,
            z: TILE.z + 1,
        },
    ];
    for target in moved {
        assert_eq!(
            refusals(&snapshot, vec![op(target, 1)], false),
            vec!["Option 1 refused: the target left or changed"],
            "{target:?}"
        );
    }
}

#[test]
fn a_scene_walk_says_why_the_client_refused_it() {
    let said = refusals(
        &world(),
        vec![WireCmd::WalkNearest {
            x: TILE.x,
            z: TILE.z,
            level: 0,
        }],
        false,
    );
    assert_eq!(
        said,
        vec!["Walk here refused: the bot has no client attached"]
    );
}

#[test]
fn the_guardians_hold_freezes_ops_and_scene_walks_and_says_so() {
    let mut driver = CameraDriver::default();
    let said = dispatch_wires(
        &mut driver,
        &world(),
        vec![
            op(OpRef::Player { index: 7 }, 1),
            WireCmd::WalkNearest {
                x: TILE.x,
                z: TILE.z,
                level: 0,
            },
            WireCmd::Camera {
                yaw: 256,
                pitch: 150,
            },
        ],
        true,
    );
    assert_eq!(
        said,
        vec![
            "Follow refused: the guardian is holding the bot",
            "Walk here refused: the guardian is holding the bot",
        ]
    );
    assert_eq!((driver.yaws, driver.pitches), (vec![256], vec![150]));
}

#[test]
fn only_wires_that_move_or_act_count_as_manual_input() {
    let counted = [
        WireCmd::Walk {
            x: 1,
            z: 1,
            level: 0,
        },
        WireCmd::WalkNearest {
            x: 1,
            z: 1,
            level: 0,
        },
        op(OpRef::Player { index: 1 }, 1),
    ];
    let free = [
        WireCmd::Continue,
        WireCmd::Answer(1),
        WireCmd::Camera { yaw: 0, pitch: 128 },
    ];
    assert!(counted.iter().all(|cmd| cmd.is_manual_move()));
    assert!(free.iter().all(|cmd| !cmd.is_manual_move()));
}
