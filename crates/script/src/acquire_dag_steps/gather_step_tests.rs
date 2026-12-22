use super::*;
use api::quest_progress::EvidenceStamp;
use api::recipes::HarvestKind;
use api::selected::RunKey;
use api::snapshot::{
    CollisionFlags, GameSnapshot, LocLayer, LocView, SceneView, SnapshotView, WorldStateView,
};

const ROCK: i32 = 2092;
const SPAWN: WorldTile = WorldTile::new(3200, 3200, 0);
const OTHER_SPAWN: WorldTile = WorldTile::new(3210, 3200, 0);

fn ground_step() -> DagGatherStep {
    DagGatherStep::ground(1511, 1)
}

fn cooling_tiles(step: &DagGatherStep, now: u64) -> Vec<WorldTile> {
    selection_exclusions(&step.excluded, &step.lost, now).into_owned()
}

fn lose_race_at(step: &mut DagGatherStep, tile: WorldTile, now: u64) {
    step.active_tile = Some(tile);
    step.cool_active(now);
}

#[test]
fn first_rival_pickup_only_cools_the_sole_spawn() {
    let mut step = ground_step();
    lose_race_at(&mut step, SPAWN, 100);
    assert!(
        step.excluded.is_empty(),
        "a lost race is not a path failure"
    );
    assert_eq!(cooling_tiles(&step, 101), vec![SPAWN]);
    assert!(spawns_cooling(&step.lost, 101));
    assert!(cooling_tiles(&step, 100 + LOST_RACE_COOLDOWN_TICKS).is_empty());
    assert!(!spawns_cooling(&step.lost, 100 + LOST_RACE_COOLDOWN_TICKS));
}

#[test]
fn cooldown_hides_only_the_lost_tile() {
    let mut step = ground_step();
    lose_race_at(&mut step, SPAWN, 100);
    let tiles = cooling_tiles(&step, 105);
    assert!(tiles.contains(&SPAWN));
    assert!(!tiles.contains(&OTHER_SPAWN));
}

#[test]
fn repeated_losses_make_the_exclusion_permanent() {
    let mut step = ground_step();
    for round in 0..u64::from(MAX_LOST_RACES) - 1 {
        lose_race_at(&mut step, SPAWN, 100 + round * 100);
        assert!(step.excluded.is_empty(), "loss {} still cools", round + 1);
    }
    lose_race_at(&mut step, SPAWN, 1000);
    assert_eq!(step.excluded, vec![SPAWN]);
    assert!(step.lost.is_empty());
    assert!(!spawns_cooling(&step.lost, 1001));
}

#[test]
fn losses_of_different_spawns_are_counted_separately() {
    let mut step = ground_step();
    for round in 0..u64::from(MAX_LOST_RACES) - 1 {
        lose_race_at(&mut step, SPAWN, 100 + round * 100);
        lose_race_at(&mut step, OTHER_SPAWN, 150 + round * 100);
    }
    assert!(step.excluded.is_empty());
}

#[test]
fn missing_target_clock_is_bounded_and_rearms_after_expiry() {
    let mut step = DagGatherStep::harvest(
        1,
        1,
        HarvestOp::World {
            harvest: Arc::from("pick_flax"),
            kind: HarvestKind::LocPick,
        },
    );
    step.expire_spot_wait(SPAWN, 100);
    step.expire_spot_wait(SPAWN, 100 + MAX_SPOT_WAIT_TICKS - 1);
    assert!(
        step.excluded.is_empty(),
        "the site stays live inside the bound"
    );
    step.expire_spot_wait(SPAWN, 100 + MAX_SPOT_WAIT_TICKS);
    assert_eq!(step.excluded, vec![SPAWN]);
    assert!(step.spot_wait_deadline.is_none(), "expiry clears the clock");
    step.expire_spot_wait(OTHER_SPAWN, 200);
    assert_eq!(
        step.excluded,
        vec![SPAWN],
        "a fresh site starts a fresh clock"
    );
}

fn rock(tile: WorldTile) -> LocView {
    LocView {
        typecode: ROCK,
        info: 0,
        id: ROCK,
        name: Some("Rocks".into()),
        description: None,
        actions: vec![Some("Mine".into()), None, None, None, None],
        tile,
        layer: LocLayer::Ground,
        shape: 10,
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

fn scene_snapshot(locs: Vec<LocView>) -> GameSnapshot {
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_tick(20);
    snapshot.seed_tile(SPAWN);
    snapshot.seed_world(WorldStateView {
        map_base_x: 3152,
        map_base_z: 3152,
        level: 0,
        members: true,
        multi_combat: false,
        player_count: 1,
        npc_count: 0,
        cycle: 600,
    });
    snapshot.seed_scene(SceneView {
        available: true,
        base_x: 3152,
        base_z: 3152,
        level: 0,
        width: 104,
        height: 104,
        collision_flags: CollisionFlags::from(vec![0; 104 * 104]),
    });
    snapshot.seed_locs(locs);
    snapshot
}

fn mining_row() -> Harvest {
    Harvest {
        id: Arc::from("rock"),
        kind: HarvestKind::LocPick,
        locs: Box::new([ROCK]),
        npcs: Box::new([]),
        op: Some(Arc::from("Mine")),
        sites: Box::new([]),
        held: None,
        consumes_held: false,
        outputs: Box::new([]),
        members: false,
        free: true,
        chance: None,
        source: Arc::from("test"),
    }
}

fn view(snapshot: &GameSnapshot) -> SnapshotView<'_> {
    SnapshotView::new(
        Some(snapshot),
        EvidenceStamp {
            run: RunKey {
                slot: 1,
                run: 1,
                session: 1,
            },
            tick: 20,
            sequence: 20,
        },
    )
}

#[test]
fn site_target_is_missing_only_without_a_matching_loc_in_reach_radius() {
    let row = mining_row();
    let live = scene_snapshot(vec![rock(WorldTile::new(3203, 3200, 0))]);
    assert!(!site_target_missing(&row, SPAWN, view(&live)));
    let far = scene_snapshot(vec![rock(WorldTile::new(3230, 3200, 0))]);
    assert!(site_target_missing(&row, SPAWN, view(&far)));
    let empty = scene_snapshot(Vec::new());
    assert!(site_target_missing(&row, SPAWN, view(&empty)));
}

#[test]
fn unavailable_loc_table_is_unknown_not_missing() {
    let snapshot = GameSnapshot::new();
    assert!(!site_target_missing(&mining_row(), SPAWN, view(&snapshot)));
}

#[test]
fn successful_pickup_resets_lost_race_count_for_productive_spawn() {
    let mut lost = Vec::new();
    assert!(!note_lost_race(&mut lost, SPAWN, 10));
    clear_lost_race(&mut lost, SPAWN);
    assert!(!note_lost_race(&mut lost, SPAWN, 40));
    clear_lost_race(&mut lost, SPAWN);
    assert!(!note_lost_race(&mut lost, SPAWN, 70));
    assert!(!note_lost_race(&mut lost, SPAWN, 100));
    assert!(note_lost_race(&mut lost, SPAWN, 130));
}
