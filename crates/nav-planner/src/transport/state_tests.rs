use super::*;
use api::snapshot::{LocView, SceneView};

const HERE: WorldTile = WorldTile {
    x: 48,
    z: 48,
    level: 0,
};
const LEAF: WorldTile = WorldTile { x: 49, ..HERE };

fn state(values: &[&[Probe]]) -> StateVar {
    StateVar {
        values: values
            .iter()
            .map(|p| StateValue {
                probes: (*p).into(),
            })
            .collect(),
    }
}

fn wall(tile: WorldTile, content: SlotContent) -> Probe {
    Probe {
        tile,
        layer: LocLayer::Wall,
        content,
    }
}

fn loc(tile: WorldTile, id: i32, layer: LocLayer) -> LocView {
    LocView {
        tile,
        id,
        layer,
        typecode: 0,
        info: 0,
        name: None,
        description: None,
        actions: vec![],
        distance: 0,
        shape: 0,
        angle: 0,
        width: 1,
        length: 1,
        footprint_width: 1,
        footprint_length: 1,
        block_walk: false,
        block_range: false,
        active: false,
        animation: -1,
        map_function: -1,
        map_scene: -1,
        force_approach: 0,
    }
}

#[test]
fn only_ready_same_level_active_zones_are_observable() {
    let mut snapshot = GameSnapshot::default();
    let here = wall(HERE, SlotContent::Empty);
    let other_level = wall(WorldTile { level: 1, ..HERE }, SlotContent::Empty);
    let four_zones_away = wall(
        WorldTile {
            x: HERE.x + 32,
            ..HERE
        },
        SlotContent::Empty,
    );
    assert_eq!(
        here.observe(&snapshot),
        ProbeSeen::Unknown(UnknownWhy::SceneNotReady)
    );
    snapshot.seed_ingame(2);
    snapshot.seed_tile(HERE);
    snapshot.seed_scene(SceneView {
        available: true,
        width: 104,
        height: 104,
        ..SceneView::default()
    });
    assert_eq!(
        state(&[&[here], &[other_level]]).observe(&snapshot),
        Observed::Unknown(UnknownWhy::OtherLevel)
    );
    assert_eq!(
        state(&[&[here], &[four_zones_away]]).observe(&snapshot),
        Observed::Unknown(UnknownWhy::OutsideActiveZones)
    );
    assert_eq!(
        here.observe(&snapshot),
        ProbeSeen::Unknown(UnknownWhy::ReplayIncomplete)
    );
    snapshot.seed_loc_observation(&[HERE], &[(HERE, LocLayer::Wall)]);
    assert_eq!(
        here.observe(&snapshot),
        ProbeSeen::Unknown(UnknownWhy::SlotUnsettled)
    );
}

#[test]
fn observation_requires_exactly_one_completed_value() {
    let mut snapshot = GameSnapshot::default();
    snapshot.seed_ingame(2);
    snapshot.seed_tile(HERE);
    snapshot.seed_scene(SceneView {
        available: true,
        width: 104,
        height: 104,
        ..SceneView::default()
    });
    snapshot.seed_loc_observation(&[HERE], &[]);
    let closed = [wall(HERE, SlotContent::Loc(31))];
    let open = [
        wall(HERE, SlotContent::Empty),
        wall(LEAF, SlotContent::Loc(32)),
    ];
    let gate = state(&[&closed, &open]);
    snapshot.seed_locs(vec![loc(HERE, 31, LocLayer::Ground)]);
    assert_eq!(
        gate.observe(&snapshot),
        Observed::Unknown(UnknownWhy::NoValueMatches)
    );
    snapshot.seed_locs(vec![loc(HERE, 31, LocLayer::Wall)]);
    assert_eq!(gate.observe(&snapshot), Observed::Value(0));
    assert_eq!(
        state(&[&closed, &closed]).observe(&snapshot),
        Observed::Unknown(UnknownWhy::TwoValuesMatch)
    );
    snapshot.seed_locs(vec![loc(LEAF, 32, LocLayer::Wall)]);
    assert_eq!(gate.observe(&snapshot), Observed::Value(1));
    snapshot.seed_loc_observation(&[HERE], &[(LEAF, LocLayer::Wall)]);
    assert_eq!(
        gate.observe(&snapshot),
        Observed::Unknown(UnknownWhy::SlotUnsettled)
    );
}
