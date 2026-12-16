//! A frame counts the wires that move or act through the bot as manual input.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use crate::play_wires::{OpRef, WireCmd};
use crate::RandomStatus;

use super::take_slot_frame_input;

#[test]
fn a_walk_a_scene_walk_and_an_op_each_count_as_one_manual_step() {
    let wires: VecDeque<WireCmd> = VecDeque::from([
        WireCmd::Walk {
            x: 1,
            z: 1,
            level: 0,
        },
        WireCmd::WalkNearest {
            x: 2,
            z: 2,
            level: 0,
        },
        WireCmd::Op {
            target: OpRef::Player { index: 1 },
            operation: 1,
        },
        WireCmd::Continue,
        WireCmd::Camera { yaw: 0, pitch: 128 },
    ]);
    let queues = Mutex::new(HashMap::from([("ada".to_owned(), wires)]));
    let (frame, taken) = take_slot_frame_input(
        &crate::SlotInput::new(),
        "ada",
        &queues,
        false,
        &RandomStatus::default(),
    );
    assert_eq!((frame.manual_steps, taken.len()), (3, 5));
}
