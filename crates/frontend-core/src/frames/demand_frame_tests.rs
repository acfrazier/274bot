//! The scene demand reaches the slot frame: only the demanded slot's
//! published snapshot asks for the projection scene, and releasing the
//! demand stops asking.

use std::sync::Arc;

use super::*;

struct Client;

fn publication(_: &mut (), _: &mut GameSnapshot, _: &Client) -> host::FrontendPublication {
    host::FrontendPublication {
        session_boundary: false,
        changed: false,
    }
}

fn frame_closure(
    shared: &Arc<FrameShared>,
) -> impl Fn(&mut Client, &str, SlotFrameInput) + Send + Sync + 'static {
    slot_frame::<Client, (), _, _, _, _, NoLiveFrame>(
        Arc::clone(shared),
        Arc::new(NoClientWork),
        ClientOps::new::<Client, ()>(
            |_: &Client| None,
            publication,
            |_: &mut Client, _: &mut host_play::WalkArm, _: host_play::FollowFrame<'_>| false,
            |_: &Client| 0,
        ),
    )
}

fn asks(shared: &FrameShared, slot: &str) -> bool {
    shared
        .with_snapshot(slot, GameSnapshot::loc_projection_wanted)
        .expect("the slot published")
}

fn run_both(frame: &impl Fn(&mut Client, &str, SlotFrameInput), slots: [&str; 2]) {
    for slot in slots {
        frame(&mut Client, slot, SlotFrameInput::default());
    }
}

#[test]
fn only_the_demanded_slots_snapshot_asks_for_the_projection_scene() {
    let shared = Arc::new(FrameShared::new());
    let frame = frame_closure(&shared);
    run_both(&frame, ["ada", "bjorn"]);
    assert!(!asks(&shared, "ada") && !asks(&shared, "bjorn"));

    shared.set_scene_demand(Some("ada"));
    run_both(&frame, ["ada", "bjorn"]);
    assert!(asks(&shared, "ada"), "the demanded slot builds the scene");
    assert!(!asks(&shared, "bjorn"), "every other slot builds nothing");

    shared.set_scene_demand(Some("bjorn"));
    run_both(&frame, ["ada", "bjorn"]);
    assert!(!asks(&shared, "ada"), "the demand moved with the focus");
    assert!(asks(&shared, "bjorn"));

    shared.set_scene_demand(None);
    run_both(&frame, ["ada", "bjorn"]);
    assert!(!asks(&shared, "ada") && !asks(&shared, "bjorn"));
}
