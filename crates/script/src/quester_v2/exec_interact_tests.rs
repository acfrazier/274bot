use super::*;
use crate::native::{with_test_tick, HostFrame, NativeOutput, ScriptStatus, WalkOptions};
use crate::CompiledTick;
use api::quest_progress::EvidenceStamp;
use api::selected::{ClientRevision, RunKey};
use api::snapshot::{ChatLineView, GameSnapshot, NpcView};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct NullOutput;

impl NativeOutput for NullOutput {
    fn status(&mut self, _status: ScriptStatus) {}
    fn paint(&mut self, _paint: Arc<crate::paint::ScriptPaint>) {}
    fn log(&mut self, _level: api::hostlog::Level, _message: &str) {}
    fn settings_applied(&mut self, _revision: u64) {}
}

fn npc(tile: WorldTile) -> NpcView {
    NpcView {
        index: 1,
        r#type: Some(1),
        name: Some("Guard".into()),
        actions: vec![Some("Talk-to".into())],
        tile,
        distance: 1,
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
        network: tile,
        x: tile.x,
        z: tile.z,
        yaw: 0,
    }
}

#[test]
fn talk_recovers_when_cant_reach_is_reported() {
    let old_tile = WorldTile::new(3200, 3200, 0);
    let live_tile = WorldTile::new(3201, 3200, 0);
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_npcs(vec![npc(live_tile)]);
    snapshot.seed_chat_lines(vec![ChatLineView {
        type_: 0,
        username: None,
        text: "I can't reach that!".into(),
        sequence: 2,
    }]);
    let selected = crate::native::minimal_selected_data_for_test();
    let mut talk = TalkExec {
        npc: Some("Guard".into()),
        npc_id: Some(1),
        action: "Talk-to".into(),
        authored_tile: Some(old_tile),
        tile: Some(old_tile),
        radius: 6,
        approach: ApproachState::default(),
        dialogue: None,
        choices: Vec::new(),
        continue_only: false,
        until_dialog: None,
        until_item: None,
        item_attempts: 0,
        clicked_tick: Some(TalkClick {
            tick: 10,
            chat_seq: 1,
        }),
        arrived_tick: Some(10),
        retries: 0,
        emit: PendingEmit::new(),
    };
    let run = RunKey {
        slot: 1,
        run: 1,
        session: 1,
    };
    let mut ledger = None;
    let mut output = NullOutput;
    let result = with_test_tick(
        HostFrame::for_test(
            Some((old_tile.x, old_tile.z, old_tile.level)),
            Some(&snapshot),
            None,
            CompiledTick::default(),
        ),
        (
            EvidenceStamp {
                run,
                tick: 11,
                sequence: 11,
            },
            ClientRevision::R289,
        ),
        (Duration::ZERO, Instant::now()),
        &mut ledger,
        &mut output,
        |tick| {
            talk.poll(
                tick.actions,
                &mut tick.cx,
                &selected,
                WalkOptions::default(),
            )
        },
    );
    assert!(matches!(result, Ok(StepPoll::Working { .. })));
    assert_eq!(talk.tile, Some(live_tile));
    assert_eq!(talk.radius, 1);
    assert_eq!(talk.retries, 1);
    assert!(talk.clicked_tick.is_none());
}
