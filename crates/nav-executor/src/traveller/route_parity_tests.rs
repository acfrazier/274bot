use super::*;
use nav_planner::test_support::state_route::closed_passage_routes;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Interact,
    Walk(WorldTile),
}

#[derive(Debug, PartialEq, Eq)]
struct Tick {
    tick: u32,
    at: WorldTile,
    action: Option<Action>,
    outcome: Option<TravelOutcome>,
}

fn passage_fixture(at: WorldTile) -> (Client, GameSnapshot) {
    let mut client = scene_client();
    plant_loc(&mut client, CLOSED_ID, "Gate", "Open", P1.x - STAND.x, 0);
    plant_loc(&mut client, LEVER_ID, "Lever", "Pull", LEVER.x - STAND.x, 0);
    let snapshot = snap_at(&mut client, at.x - STAND.x, 0);
    (client, snapshot)
}

fn drive(
    inward: bool,
    mut follow: impl FnMut(
        &mut Traveller,
        &mut FollowRec,
        &GameSnapshot,
        &mut TravelOptions<'_>,
    ) -> Option<TravelOutcome>,
) -> Vec<Tick> {
    let mut at = if inward { STAND } else { LANDING };
    let (mut client, mut snapshot) = passage_fixture(at);
    let mut traveller = Traveller::new();
    let mut driver = FollowRec::default();
    let mut options = TravelOptions {
        close_enough: 0,
        ..TravelOptions::default()
    };
    let mut trace = Vec::new();
    let mut next_steps = std::collections::VecDeque::new();
    for _ in 0..16 {
        mark(&mut snapshot, &[P1], &[]);
        driver.route = Some((at.x - STAND.x, 0));
        let (ops, walks) = (driver.loc_ops, driver.walked.len());
        let outcome = follow(&mut traveller, &mut driver, &snapshot, &mut options);
        let action = match (driver.loc_ops - ops, &driver.walked[walks..]) {
            (1, []) => Some(Action::Interact),
            (0, &[(x, z)]) => Some(Action::Walk(WorldTile {
                x: STAND.x + x,
                z: STAND.z + z,
                level: 0,
            })),
            (0, []) => None,
            sends => panic!("unexpected sends within one poll: {sends:?}"),
        };
        match action {
            Some(Action::Interact) if inward => plant_loc(
                &mut client,
                OPEN_ID,
                "Open gate",
                "Close",
                P1.x - STAND.x,
                0,
            ),
            Some(Action::Interact) => next_steps.push_back(P1),
            Some(Action::Walk(to)) => {
                let sign = (to.x - at.x).signum();
                assert_ne!(sign, 0);
                next_steps.clear();
                for dx in 1..=(to.x - at.x).abs() {
                    next_steps.push_back(WorldTile {
                        x: at.x + dx * sign,
                        ..at
                    });
                }
            }
            None => {}
        }
        let terminal = outcome.is_some();
        trace.push(Tick {
            tick: snapshot.tick(),
            at,
            action,
            outcome,
        });
        if terminal {
            return trace;
        }
        at = next_steps.pop_front().unwrap_or(at);
        plant_player(&mut client, at.x - STAND.x, 0);
        bump_rebuild(&mut client, &mut snapshot);
    }
    panic!("route did not settle: {trace:?}");
}

#[test]
fn searched_closed_gate_routes_execute_identically_through_both_forms() {
    let spec = state_var(P1, CLOSED_ID, OPEN_ID);
    let (_client, mut snapshot) = passage_fixture(STAND);
    mark(&mut snapshot, &[P1], &[]);
    let routes = closed_passage_routes(
        operate_action(Arc::clone(&spec)),
        conditioned_crossing(spec, true),
        Box::new([STAND, LEVER, GATE, P1]),
        &snapshot,
    );
    for ((route, compact), (inward, to, ticks, actions)) in routes.into_iter().zip([
        (
            true,
            LANDING,
            3.5,
            vec![Action::Interact, Action::Walk(P1), Action::Walk(LANDING)],
        ),
        (
            false,
            STAND,
            2.5,
            vec![Action::Interact, Action::Walk(STAND)],
        ),
    ]) {
        assert_eq!(route.ticks, ticks);
        assert_eq!(
            route
                .legs
                .iter()
                .any(|leg| matches!(leg, Leg::Operate { .. })),
            inward
        );

        let legacy_run = drive(inward, |traveller, driver, snapshot, options| {
            traveller.follow(driver, snapshot, route.clone(), options)
        });
        let compact_run = drive(inward, |traveller, driver, snapshot, options| {
            traveller.follow_plan(driver, snapshot, compact.clone(), options)
        });
        assert_eq!(legacy_run, compact_run);
        assert_eq!(
            compact_run
                .iter()
                .filter_map(|tick| tick.action.as_ref())
                .collect::<Vec<_>>(),
            actions.iter().collect::<Vec<_>>()
        );
        assert_eq!(
            compact_run.last().unwrap().outcome,
            Some(TravelOutcome::Arrived { at: to })
        );
    }
}
