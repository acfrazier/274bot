use super::poison::{self, Application, Charge, Exposure, Mark};
use super::*;
use crate::combat::tables::CombatTables;
use crate::combat::{ActorKind, ActorRef};
use crate::native::WalkAllow;
use api::selected::ClientRevision;
use nav_planner::collision::WorldCollision;
use nav_planner::contract::MultiwayView;
use nav_planner::producer;
use nav_planner::router::{Leg, Route};
use nav_planner::transport::TransportGraph;
use nav_planner::world::NavWorld;
use nav_planner::zones::{ThreatEnvelope, Zone, ZoneClass, ZoneKind, ZoneTable};
use std::sync::LazyLock;
use std::time::Instant;

const SCORPION: i32 = 108;
const SPIDER: i32 = 134;
const TRIBESMAN: i32 = 191;

pub(super) fn facts() -> Option<&'static (Arc<CombatTables>, RiskTables)> {
    static FACTS: LazyLock<(Arc<CombatTables>, RiskTables)> = LazyLock::new(|| {
        let combat =
            CombatTables::build(api::game_data::for_revision(ClientRevision::R289).unwrap())
                .unwrap();
        let risks = RiskTables::build(&combat);
        (combat, risks)
    });
    api::test_support::game_data_available().then(|| &*FACTS)
}

pub(super) fn tile(x: i32) -> WorldTile {
    WorldTile { x, z: 8, level: 0 }
}

pub(super) fn fixture(sites: &[(i32, i32)], linger: bool, end: i32) -> (NavWorld, Route) {
    fixture_with_envelopes(sites, linger, end, Vec::new())
}

fn fixture_with_envelopes(
    sites: &[(i32, i32)],
    linger: bool,
    end: i32,
    envelopes: Vec<ThreatEnvelope>,
) -> (NavWorld, Route) {
    let mut graph = TransportGraph::default();
    let mut kinds = Vec::<ZoneKind>::new();
    let zones = sites
        .iter()
        .map(|&(x, id)| {
            let kind = kinds
                .iter()
                .position(|kind| kind.npc_id == id)
                .unwrap_or_else(|| {
                    let index = kinds.len();
                    kinds.push(ZoneKind::new(
                        format!("npc-{id}"),
                        format!("NPC {id}"),
                        id,
                        0,
                        false,
                        false,
                    ));
                    index
                });
            Zone::npc(tile(x), 0, ZoneClass::Always, u16::MAX, kind as u16)
        })
        .collect();
    let origin = WorldTile {
        x: 0,
        z: 0,
        level: 0,
    };
    graph.zones = Some(
        ZoneTable::from_parts(
            zones,
            kinds,
            vec![],
            vec![],
            vec![],
            origin,
            512,
            16,
            &graph.wilderness,
        )
        .unwrap()
        .with_threat_envelopes(envelopes)
        .unwrap(),
    );
    let world = NavWorld::from_parts(
        WorldCollision {
            origin,
            width: 512,
            height: 16,
            walk: vec![0; 512 * 16 * 4],
            blocked: vec![0; 512 * 16 * 4 / 64],
            flags: None,
        },
        graph,
        vec![],
    );
    let tiles = if linger {
        (100..113)
            .map(tile)
            .chain((0..54).map(|step| tile(113 + step % 2)))
            .chain((115..=end).map(tile))
            .collect()
    } else {
        (100..=end).map(tile).collect()
    };
    (
        world,
        Route {
            legs: vec![Leg::Walk { tiles }],
            dest: tile(end),
            ticks: f64::from(end - 100) / 2.0,
        },
    )
}

#[test]
fn operate_holds_at_the_stand_then_exposes_every_walk_tile() {
    use nav_planner::transport::{OperateAction, StateVar, StateVarId};

    let (world, mut route) = fixture(&[], false, 104);
    let stand = tile(101);
    route.legs = vec![
        Leg::Walk {
            tiles: vec![tile(100), stand],
        },
        Leg::Operate {
            action: Box::new(OperateAction {
                loc_id: 44,
                option: 1,
                at: tile(99),
                layer: api::snapshot::LocLayer::Ground,
                stand,
                ticks: 3,
                var: StateVarId(0),
                spec: Arc::new(StateVar {
                    values: Box::new([]),
                }),
                from: 0,
                to: 1,
                life: 90,
            }),
        },
        Leg::Walk {
            tiles: (101..=104).map(tile).collect(),
        },
    ];
    let path = geometry::RoutePath::new(producer::route_view(&world, &route).unwrap()).unwrap();
    assert_eq!(path.len(), 5);
    let visited: Vec<_> = (0..5)
        .map(|index| path.point(index).unwrap().tile)
        .collect();
    assert_eq!(visited, (100..=104).map(tile).collect::<Vec<_>>());
    let point = path.point(1).unwrap();
    assert_eq!(point.hold_ticks, 3);
    assert_eq!(path.point(2).unwrap().tick, point.tick + point.duration);
    assert_eq!(path.exposure_ticks(1, 1).unwrap(), 5);
    assert_eq!(path.distance(1, 4).unwrap(), 6);
}

pub(super) fn input(poison: PoisonState) -> RiskInput {
    let mut input = RiskInput::default();
    input.tick = 1_000;
    input.pos = tile(100);
    input.hp = 99;
    input.hp_max = 99;
    input.defence = 99;
    input.prayer = 99;
    input.prayer_base = 99;
    input.combat = Some(80);
    input.poison = poison;
    input.set_missing_facts(false);
    input.set_unattributed(false);
    input.set_input_locked(false);
    input.set_overflow(false);
    input.set_map_members(true);
    input
}

pub(super) fn estimate<'a>(
    world: &'a NavWorld,
    combat: &'a CombatTables,
    risks: &'a RiskTables,
) -> Estimate<'a> {
    Estimate {
        zones: producer::zones_view(world).unwrap(),
        wilderness: producer::wilderness_view(world).unwrap(),
        multiway: MultiwayView::none(),
        risks,
        combat,
        allow: WalkAllow::default(),
        generation: 1,
        permitted: true,
    }
}

fn observe_walk(
    world: &NavWorld,
    route: &Route,
    assessment: &RouteAssessment,
    here: WorldTile,
    poison: i32,
    combat: &CombatTables,
) -> Option<walk_net::NetRisk> {
    use crate::combat::{frame::Frame, ThreatSet};

    let local = crate::quester::families::tests::local_player(here);
    let frame = Frame {
        here,
        combat_tab: None,
        tick: 1_001,
        stats: &[],
        inventory: &[],
        equipment: &[],
        npcs: &[],
        players: &[],
        local: &local,
        world: &Default::default(),
        projectiles: &[],
        hitmarks: [api::snapshot::HitmarkView {
            value: 0,
            kind: 0,
            cycle: 0,
        }; 4],
        loop_cycle: 0,
        prayers: [false; 15],
        varps: &[],
        in_combat: api::snapshot::CombatView {
            in_combat: false,
            target: None,
        },
        reach: None,
        wilderness: None,
    };
    walk_net::evaluate(
        Some(walk_net::NetRoute {
            path: producer::route_view(world, route).unwrap(),
            assessment,
            zones: producer::zones_view(world).unwrap().unwrap(),
            wilderness: producer::wilderness_view(world).unwrap(),
        }),
        &frame,
        &ThreatSet::default(),
        combat,
        poison,
        Some(0),
        Some(0),
    )
}

#[test]
fn off_path_approach_uses_crossings_after_the_display_limit() {
    let Some((combat, risks)) = facts() else {
        return;
    };
    let sites = std::array::from_fn::<_, 9, _>(|i| (113 + 20 * i as i32, 96));
    let (world, route) = fixture(&sites, false, 290);
    let assessment = assess(
        producer::route_view(&world, &route).unwrap(),
        &estimate(&world, combat, risks),
        input(PoisonState::Clear),
    );
    assert_eq!(assessment.crossings.len(), 8);
    assert_eq!(assessment.more, 1);
    let here = WorldTile {
        z: tile(271).z + 1,
        ..tile(271)
    };
    let risk = observe_walk(&world, &route, &assessment, here, 0, combat)
        .expect("an off-path approach must wake before acquisition");
    assert!(risk.top_up);
    assert_eq!(risk.pre_raise, Some(Style::Melee));

    let here = WorldTile { x: 273, ..here };
    let risk = observe_walk(&world, &route, &assessment, here, 0, combat)
        .expect("off-path envelope exposure needs no live attacker");
    let floor = risk
        .fire_floor
        .expect("price the observed tile as well as the route");
    assert!((2..100).contains(&floor));
    assert!((2..100).contains(&risk.eat_floor));
}

#[test]
fn a_retreat_inside_the_threat_mask_is_not_a_way_out_before_acquisition() {
    let Some((combat, risks)) = facts() else {
        return;
    };
    let (world, mut route) = fixture(&[(113, 96)], false, 117);
    let Leg::Walk { tiles } = &mut route.legs[0] else {
        unreachable!()
    };
    tiles.drain(..9);
    let mut condition = input(PoisonState::Clear);
    condition.pos = tile(109);
    let context = estimate(&world, combat, risks);
    let assessment = assess(
        producer::route_view(&world, &route).unwrap(),
        &context,
        condition,
    );
    let crossing = &assessment.plan.crossings[0];
    assert!(crossing.first > 0, "the origin is outside acquisition");
    assert!(
        !crossing.has_way_out(),
        "admission has no exit from this leg"
    );
    for here in [tile(113), WorldTile { z: 9, ..tile(113) }] {
        let risk = observe_walk(&world, &route, &assessment, here, 0, combat).unwrap();
        assert_eq!(risk.fire_floor, Some(i32::MAX), "position {here:?}");
        assert_eq!(risk.eat_floor, i32::MAX, "position {here:?}");
    }
}

#[test]
fn retreat_prices_a_crossed_mask_before_its_acquisition_index() {
    let Some((combat, risks)) = facts() else {
        return;
    };
    // The first wolf can acquire at x=103 without having an attack tile
    // there. Its mask clips the earlier approach at x=101 and meets the
    // path again at x=106. The second wolf makes standing or going
    // forward unsafe, so the only safe stop is the retreat to x=100.
    let mask = |zone, min_x, max_x, bits| ThreatEnvelope {
        zone,
        min_x,
        min_z: tile(min_x).z,
        max_x,
        max_z: tile(max_x).z,
        words: Box::new([bits]),
    };
    let (world, route) = fixture_with_envelopes(
        &[(103, 839), (102, 839)],
        false,
        106,
        vec![mask(0, 101, 106, 0b100001), mask(1, 102, 106, 0b11111)],
    );
    let context = estimate(&world, combat, risks);
    let assessment = assess(
        producer::route_view(&world, &route).unwrap(),
        &context,
        input(PoisonState::Clear),
    );
    let risk = observe_walk(&world, &route, &assessment, tile(103), 0, combat).unwrap();
    // From the second paced step (x=105), five tiles and launch lag
    // cost ten ticks: three 3-damage hits per wolf, plus a 3-HP reserve.
    assert_eq!(risk.fire_floor, Some(21));
}

#[test]
fn lost_cursor_checks_actual_envelope_and_indexed_acquisition() {
    let Some((combat, risks)) = facts() else {
        return;
    };
    let (world, mut route) = fixture(&[(113, 96)], false, 130);
    let context = estimate(&world, combat, risks);
    let assess_route = |route: &Route| {
        assess(
            producer::route_view(&world, route).unwrap(),
            &context,
            input(PoisonState::Clear),
        )
    };
    let assessment = assess_route(&route);
    let here = WorldTile { z: 13, ..tile(113) };
    assert!(context.zones.unwrap().containing(here).next().is_none());
    let risk = observe_walk(&world, &route, &assessment, here, 0, combat)
        .expect("the retained envelope still contains the observed tile");
    assert_eq!(risk.fire_floor, Some(i32::MAX)); // no corresponding foot corridor

    let outside = WorldTile { z: 15, ..here };
    assert!(observe_walk(&world, &route, &assessment, outside, 0, combat).is_none());
    assert_eq!(
        observe_walk(&world, &route, &assessment, outside, 6, combat)
            .unwrap()
            .fire_floor,
        Some(8)
    );

    // The off-route shortcut enters an acquisition tile which the route
    // assessment never visited. An empty plan must not hide that exposure.
    let Leg::Walk { tiles } = &mut route.legs[0] else {
        unreachable!()
    };
    for tile in tiles {
        tile.z = 13;
    }
    route.dest.z = 13;
    let assessment = assess_route(&route);
    assert!(assessment.plan.intervals.is_empty());
    let risk = observe_walk(&world, &route, &assessment, tile(113), 0, combat)
        .expect("actual-tile acquisition wakes outside the plan");
    assert_eq!(risk.fire_floor, Some(i32::MAX));
}

fn collected<'a>(
    path: RoutePath<'a>,
    plan: &RoutePlan,
    input: &RiskInput,
    combat: &CombatTables,
) -> Exposure<'a> {
    drive_synchronously(Exposure::collect(path, plan, input, combat, &mut || {
        std::future::ready(())
    }))
    .unwrap()
}

fn marks(exposure: &Exposure, account: u8) -> Charge {
    drive_synchronously(exposure.charge(account, 1, &mut || std::future::ready(()))).unwrap()
}

fn phase_replay(hits: &[Application], ends: &[u16], account: u8) -> Charge {
    drive_synchronously(poison::compose(
        hits,
        ends,
        ends[ends.len() - 1],
        account,
        false,
        &mut || std::future::ready(()),
    ))
    .unwrap()
}

fn mark_pairs(marks: &[Mark]) -> Vec<(u16, u8)> {
    marks.iter().map(|mark| (mark.tick, mark.amount)).collect()
}

// Advance independently one tick at a time: the normal queue passes before
// the timer. The timer can be cleared, rearmed by a hit, or deferred by a hold.
fn content_marks(
    hits: &[(u16, u16)],
    last: u16,
    first_fire: Option<u16>,
    rephase: Option<(u16, u16)>,
    hold: std::ops::Range<u16>,
) -> Vec<(u16, u8)> {
    let mut value = 0u16;
    let mut timer = first_fire;
    let mut queued = 0;
    let mut application = 0;
    let mut marks = Vec::new();
    let mut hits = hits.iter().peekable();
    for tick in 0..=last {
        if let Some((boundary, fire)) = rephase.filter(|(boundary, _)| *boundary == tick) {
            timer = Some(boundary + fire);
        }
        while hits.peek().is_some_and(|(at, _)| *at == tick) {
            application = application.max(hits.next().unwrap().1);
        }
        if hold.contains(&tick) {
            continue;
        }
        if queued != 0 {
            marks.push((tick, queued));
            queued = 0;
        }
        if application != 0 {
            value = value.max(application);
            application = 0;
            if timer.is_none() {
                timer = Some(tick + 30);
            }
        }
        if timer.is_some_and(|due| tick >= due) {
            if value == 0 {
                timer = None;
            } else {
                queued = value.div_ceil(5) as u8;
                value -= 1;
                timer = Some(tick + 30);
            }
        }
    }
    marks
}

fn total(marks: &[(u16, u8)]) -> u32 {
    marks.iter().map(|&(_, amount)| u32::from(amount)).sum()
}

#[test]
fn crossing_poison_charged_from_content() {
    let Some((combat, risks)) = facts() else {
        return;
    };
    let (world, route) = fixture(&[(113, SPIDER), (220, 125)], true, 261);
    let view = producer::route_view(&world, &route).unwrap();
    let path = RoutePath::new(view).unwrap();
    let context = estimate(&world, combat, risks);
    let mut input = input(PoisonState::Clear);
    let assessed = assess(view, &context, input);
    assert_eq!(
        assessed
            .crossings
            .iter()
            .map(|c| c.poison)
            .collect::<Vec<_>>(),
        [6, 0]
    );
    let exposure = collected(path, &assessed.plan, &input, combat);
    let charged = mark_pairs(&marks(&exposure, 0).marks);
    assert_eq!(charged.first(), Some(&(21, 6)));
    assert_eq!(charged.last(), Some(&(321, 5)));
    let hits: Vec<_> = (20..119).step_by(4).map(|tick| (tick, 27)).collect();
    let last = path.ticks() as u16;
    assert_eq!(last, 321);
    // Once the first hit lands the timer cannot run out during this crossing.
    // For each choice of first hit, landing every later hit dominates every
    // subset with that same first hit (refresh and decay are monotone).
    for start in 0..hits.len() {
        for fire in (0..30).map(Some).chain([None]) {
            let ordinary = content_marks(&hits[start..], last, fire, None, 0..0);
            assert!(
                total(&charged) >= total(&ordinary),
                "hit={start}, fire={fire:?}"
            );
            for &(mark, _) in &ordinary {
                let delayed = content_marks(&hits[start..], last, fire, None, mark..mark + 1);
                assert!(
                    total(&charged) >= total(&delayed),
                    "hit={start}, fire={fire:?}, sip={mark}"
                );
            }
        }
    }
    let no_refresh = phase_replay(&[Application::hit(0, 6, SPIDER)], &[180], 0);
    assert_eq!(
        mark_pairs(&no_refresh.marks),
        [(1, 6), (31, 6), (61, 6), (91, 6), (121, 6), (151, 5)]
    );
    assert_eq!(
        content_marks(&[(0, 27)], 180, Some(0), None, 0..0),
        [(1, 6), (31, 6), (61, 5), (91, 5), (121, 5), (151, 5)]
    );

    input.set_map_members(false);
    let free = assess(view, &context, input);
    assert_eq!(
        free.crossings.iter().map(|c| c.poison).collect::<Vec<_>>(),
        [0, 0]
    );
    assert!(marks(&collected(path, &free.plan, &input, combat), 0)
        .marks
        .is_empty());
    assert!(assessed.bound > free.bound);
}

#[test]
fn crossing_poison_refresh_after_decay() {
    let first = Application::hit(0, 6, SPIDER);
    let refreshed = phase_replay(&[first, Application::hit(200, 6, SPIDER)], &[205], 0);
    let unrefreshed = phase_replay(&[first], &[205], 0);
    assert_eq!(
        refreshed.marks.last().map(|mark| (mark.tick, mark.amount)),
        Some((201, 6))
    );
    assert_eq!(unrefreshed.marks.last().map(|mark| mark.amount), Some(5));
}

#[test]
fn crossing_poison_later_stronger_kind() {
    let charged = phase_replay(
        &[
            Application::hit(0, 3, SCORPION),
            Application::hit(40, 11, TRIBESMAN),
        ],
        &[45],
        0,
    );
    assert_eq!(mark_pairs(&charged.marks), [(11, 3), (41, 11)]);
}

#[test]
fn crossing_poison_protect_credit_does_not_delete_the_application() {
    let Some((combat, risks)) = facts() else {
        return;
    };
    let (world, route) = fixture(&[(113, SPIDER)], false, 134);
    let view = producer::route_view(&world, &route).unwrap();
    let path = RoutePath::new(view).unwrap();
    let mut context = estimate(&world, combat, risks);
    let input = input(PoisonState::Clear);
    context.allow.prayer = true;
    let assessed = assess(view, &context, input);
    assert!(assessed.crossings[0].protect_credited);
    assert_eq!(assessed.crossings[0].poison, 6);
    let mut damage = Vec::new();
    let result = replay(
        path,
        &assessed.plan,
        &input,
        combat,
        context.allow,
        None,
        |tick, _, _, landed, _| {
            if landed != 0 {
                damage.push((tick, landed));
            }
        },
    )
    .unwrap();
    assert!(result.passed);
    assert_eq!(damage.iter().find(|(tick, _)| *tick == 21), Some(&(21, 6)));
    assert!(!damage.iter().any(|(tick, _)| *tick == 24));

    let floor = estimated_floor(path, &assessed.plan, 16, &input, combat, context.allow)
        .unwrap()
        .unwrap();
    let mut free = input;
    free.set_map_members(false);
    let free_floor = estimated_floor(path, &assessed.plan, 16, &free, combat, context.allow)
        .unwrap()
        .unwrap();
    assert_eq!(floor - free_floor, 6);
}

#[test]
fn crossing_poison_immunity_expires_inside_the_crossing() {
    let Some((combat, risks)) = facts() else {
        return;
    };
    let (world, route) = fixture(&[(113, SPIDER)], true, 261);
    let view = producer::route_view(&world, &route).unwrap();
    let path = RoutePath::new(view).unwrap();
    let context = estimate(&world, combat, risks);
    let input = input(PoisonState::Immune { until_lower: 1_040 });
    let assessed = assess(view, &context, input);
    assert_eq!(assessed.crossings[0].poison, 6);
    assert_eq!(assessed.poison.first_hit, Some(44));
    assert!(assessed.poison.first_mark.is_some_and(|mark| mark > 44));
    let mut input = input;
    input.poison = PoisonState::Immune { until_lower: 1_120 };
    let immune = assess(view, &context, input);
    assert_eq!(immune.crossings[0].poison, 0);
    assert!(
        marks(&collected(path, &immune.plan, &immune.input, combat), 0)
            .marks
            .is_empty()
    );
}

#[test]
fn crossing_poison_under_poisoned_account_is_max_not_sum() {
    let Some((combat, risks)) = facts() else {
        return;
    };
    let (world, route) = fixture(&[(113, SPIDER)], false, 350);
    let view = producer::route_view(&world, &route).unwrap();
    let path = RoutePath::new(view).unwrap();
    let context = estimate(&world, combat, risks);
    let mut input = input(PoisonState::Poisoned {
        per_tick: 11,
        last_mark: 996,
        hit_since_mark: false,
    });
    let strong = assess(view, &context, input);
    assert_eq!(strong.crossings[0].poison, 6);
    let exposure = collected(path, &strong.plan, &input, combat);
    let strong_marks = marks(
        &exposure,
        replay::poison_pulse_now(input.poison, risks.poison_unknown_v),
    );
    assert_eq!(
        strong_marks.marks.len(),
        (path.ticks() as usize).div_ceil(30)
    );
    assert!(strong_marks.marks.iter().all(|mark| mark.amount == 11));
    input.poison = PoisonState::Poisoned {
        per_tick: 2,
        last_mark: 996,
        hit_since_mark: false,
    };
    let weak_marks = marks(
        &exposure,
        replay::poison_pulse_now(input.poison, risks.poison_unknown_v),
    );
    assert_eq!(
        weak_marks.marks.iter().map(|mark| mark.amount).max(),
        Some(6)
    );
    assert!(weak_marks.marks.iter().any(|mark| mark.amount == 5));
    assert!(weak_marks.marks.iter().any(|mark| mark.amount == 2));
}

#[test]
fn crossing_poison_onset_keeps_q_unknown() {
    let Some((combat, risks)) = facts() else {
        return;
    };
    let (world, route) = fixture(&[(113, SPIDER)], false, 160);
    let view = producer::route_view(&world, &route).unwrap();
    let path = RoutePath::new(view).unwrap();
    let input = input(PoisonState::Onset {
        since: 999,
        q: Some(3),
        hit_since_line: false,
    });
    let assessed = assess(view, &estimate(&world, combat, risks), input);
    // The worst content table pulse is eleven even though this onset latched three.
    assert_eq!(assessed.crossings[0].poison, 6);
    let charged = marks(
        &collected(path, &assessed.plan, &input, combat),
        replay::poison_pulse_now(input.poison, risks.poison_unknown_v),
    );
    assert!(!charged.marks.is_empty());
    assert!(charged.marks.iter().all(|mark| mark.amount == 11));
}

#[test]
fn crossing_poison_residual_reported() {
    let Some((combat, risks)) = facts() else {
        return;
    };
    let (world, route) = fixture(&[(113, SPIDER)], false, 128);
    let view = producer::route_view(&world, &route).unwrap();
    let assessed = assess(
        view,
        &estimate(&world, combat, risks),
        input(PoisonState::Clear),
    );
    assert!(assessed
        .supplies
        .contains(&SupplyNeed::Info(InfoNeed::Antipoison)));
    // A phase can keep the whole severity 30 at arrival, even though the
    // phase used for admission charges damage before arrival.
    assert!(
        assessed.reason.contains("up to 105 damage after arrival"),
        "{}",
        assessed.reason
    );
    assert_eq!(assessed.poison.first_mark, Some(21));
}

#[test]
fn whole_walk_poison_retains_locally_inferior_tribesman_phase() {
    let hits = [
        Application::hit(0, 11, TRIBESMAN),
        Application::hit(160, 11, TRIBESMAN),
    ];
    let true_hits = [(0, 55), (160, 55)];
    let local = phase_replay(&hits, &[170], 0);
    assert_eq!(total(&mark_pairs(&local.marks)), 66);
    let greedy = content_marks(&true_hits, 1850, Some(10), Some((170, 10)), 0..0);
    assert_eq!(total(&greedy), 66 + 319);
    let carried = content_marks(&true_hits, 1850, Some(0), Some((170, 10)), 0..0);
    assert_eq!(total(&carried), 65 + 330);
    let oracle = (0..30)
        .flat_map(|first| (0..30).map(move |second| (first, second)))
        .map(|(first, second)| {
            total(&content_marks(
                &true_hits,
                1850,
                Some(first),
                Some((170, second)),
                0..0,
            ))
        })
        .max()
        .unwrap();
    let whole = phase_replay(&hits, &[170, 1850], 0);
    assert_eq!(total(&mark_pairs(&whole.marks)), oracle);
    assert_eq!(oracle, 395);
}

#[test]
fn transport_preserves_queued_mark_and_covers_timer_deferral() {
    let hits = [
        Application::hit(29, 6, SPIDER),
        Application::hit(30, 11, TRIBESMAN),
    ];
    let chosen = phase_replay(&hits, &[30, 61], 0);
    assert_eq!(mark_pairs(&chosen.marks), [(30, 6), (31, 11), (61, 11)]);

    let hits: Vec<_> = (20..=116)
        .step_by(4)
        .map(|tick| Application::hit(tick, 6, SPIDER))
        .collect();
    let true_hits: Vec<_> = (20..=116).step_by(4).map(|tick| (tick, 27)).collect();
    for fire in (0..30).map(Some).chain([None]) {
        let unblocked = content_marks(&true_hits, 321, fire, None, 0..0);
        for (mark, _) in unblocked {
            for delay in 1..=30 {
                let end_hold = mark + delay;
                let charged = phase_replay(&hits, &[end_hold, 352], 0);
                let actual = content_marks(&true_hits, 352, fire, None, mark..end_hold);
                assert!(
                    total(&mark_pairs(&charged.marks)) >= total(&actual),
                    "fire={fire:?}, hold={mark}..{end_hold}"
                );
            }
        }
    }
}

#[test]
fn a_live_poison_kind_attacker_is_charged_not_refused() {
    let Some((combat, risks)) = facts() else {
        return;
    };
    let (world, route) = fixture(&[], false, 134);
    let view = producer::route_view(&world, &route).unwrap();
    let context = estimate(&world, combat, risks);
    let mut input = input(PoisonState::Unknown { since: 999 });
    input.hp = 14;
    input.live_len = 1;
    input.live[0] = LiveRow {
        actor: ActorRef {
            kind: ActorKind::Npc,
            index: 1,
        },
        ident: SPIDER,
        max_hit: risks.npc(SPIDER).unwrap().max_hit,
        rate: 4,
        due_tick: u16::MAX,
    };
    let assessed = assess(view, &context, input);
    assert!(!matches!(assessed.verdict, Verdict::Unknown(_)));
    assert!(assessed.crossings.is_empty());
    assert_eq!(
        (
            assessed.poison.pulse,
            assessed.poison.first_hit,
            assessed.poison.first_mark
        ),
        (6, Some(0), Some(1))
    );
    assert_eq!(assessed.poison_test, PoisonTest::NotNeeded);
    input.set_map_members(false);
    assert!(assessed.bound > assess(view, &context, input).bound);
}

#[test]
fn fire_bound_refuses_an_unidentified_threat_already_inside() {
    let Some((combat, risks)) = facts() else {
        return;
    };
    let (world, route) = fixture(&[(113, SPIDER)], false, 131);
    let view = producer::route_view(&world, &route).unwrap();
    let context = estimate(&world, combat, risks);
    let mut observed = input(PoisonState::Unknown { since: 999 });
    observed.pos = tile(113);
    observed.live_len = 1;
    observed.live[0] = LiveRow {
        actor: ActorRef {
            kind: ActorKind::Npc,
            index: 1,
        },
        ident: -1,
        max_hit: 3,
        rate: 4,
        due_tick: observed.tick + 1,
    };
    let assessed = assess(view, &context, observed);
    let candidate = fire_candidate(view, &context, &assessed, 60);
    assert_eq!(
        candidate.verdict,
        Verdict::Unknown(UnknownWhy::AlreadyEngaged)
    );
    assert_eq!(candidate.bounds, None);
}

#[test]
fn content_poison_preserves_account_marks_in_the_attack_tail() {
    let Some((combat, risks)) = facts() else {
        return;
    };
    let (world, route) = fixture(&[], false, 106);
    let view = producer::route_view(&world, &route).unwrap();
    let path = RoutePath::new(view).unwrap();
    let context = estimate(&world, combat, risks);
    let mut input = input(PoisonState::Poisoned {
        per_tick: 5,
        last_mark: 971,
        hit_since_mark: false,
    });
    input.hp = 20;
    input.live_len = 1;
    input.live[0] = LiveRow {
        actor: ActorRef {
            kind: ActorKind::Npc,
            index: 1,
        },
        ident: SCORPION,
        max_hit: risks.npc(SCORPION).unwrap().max_hit,
        rate: 4,
        due_tick: u16::MAX,
    };
    let known =
        timeline::known_poison_charge(input.poison, input.tick, risks.poison_unknown_v).unwrap();
    let assess_marks = |members| {
        let mut input = input;
        input.set_map_members(members);
        let assessed = assess(view, &context, input);
        let exposure = collected(path, &assessed.plan, &input, combat);
        let charge = drive_synchronously(exposure.charge(
            known.account_pulse(),
            known.first_account_mark(),
            &mut || std::future::ready(()),
        ))
        .unwrap();
        let marks = timeline::with_event_buffer(|events| {
            let summary = timeline::build_timeline(
                path,
                &assessed.plan,
                &input,
                combat,
                risks,
                &charge,
                events,
            )
            .unwrap();
            assert_eq!(summary.ticks, 32);
            events
                .events()
                .iter()
                .filter(|event| event.kind == odds::EventKind::Poison)
                .map(|event| (event.tick, event.amount))
                .collect::<Vec<_>>()
        });
        (assessed, marks)
    };
    assert_eq!(path.ticks(), 11);
    let (free, free_marks) = assess_marks(false);
    let (members, member_marks) = assess_marks(true);
    assert_eq!(free_marks, [(1, 5), (31, 5)]);
    assert!(
        member_marks
            .iter()
            .any(|&(tick, _)| tick > path.ticks() as u16),
        "{member_marks:?}"
    );
    assert!(
        total(&member_marks) >= total(&free_marks),
        "{member_marks:?}"
    );
    assert!(free.bound > 0.0 && members.bound >= free.bound);
}

#[test]
fn content_poison_can_apply_on_a_live_hit_after_arrival() {
    let Some((combat, risks)) = facts() else {
        return;
    };
    let (world, route) = fixture(&[], false, 106);
    let view = producer::route_view(&world, &route).unwrap();
    let context = estimate(&world, combat, risks);
    let mut input = input(PoisonState::Immune { until_lower: 1011 });
    input.hp = 20;
    input.live_len = 1;
    input.live[0] = LiveRow {
        actor: ActorRef {
            kind: ActorKind::Npc,
            index: 1,
        },
        ident: SCORPION,
        max_hit: risks.npc(SCORPION).unwrap().max_hit,
        rate: 4,
        due_tick: u16::MAX,
    };
    let assessed = assess(view, &context, input);
    assert_eq!(assessed.poison.first_hit, Some(12));
    assert_eq!(assessed.poison.first_mark, Some(13));
    input.set_map_members(false);
    assert!(assessed.bound > assess(view, &context, input).bound);
}

#[test]
fn poison_census_is_eleven_rows() {
    let Some((combat, risks)) = facts() else {
        return;
    };
    let rows = &combat.selected().npc_names().unwrap().rows;
    let census: Vec<_> = rows
        .iter()
        .filter(|npc| npc.poison_severity.is_some_and(|v| v > 0))
        .map(|npc| {
            let risk = risks.npc(npc.id).unwrap();
            (npc.id, risk.poison, risk.unknown_for())
        })
        .collect();
    use UnknownKind::Bespoke;
    assert_eq!(
        census,
        [
            (108, 3, None),
            (134, 6, None),
            (191, 11, None),
            (408, 2, None),
            (1154, 4, Some(Bespoke)),
            (1155, 6, Some(Bespoke)),
            (1157, 6, Some(Bespoke)),
            (1473, 2, Some(Bespoke)),
            (1477, 1, Some(Bespoke)),
            (1478, 1, Some(Bespoke)),
            (1479, 2, Some(Bespoke))
        ]
    );
}

#[test]
#[ignore = "whole-route poison replay timing"]
fn poison_replay_timing() {
    let hits: Vec<_> = (20..119)
        .step_by(4)
        .map(|tick| Application::hit(tick, 6, SPIDER))
        .collect();
    let tribesmen = [
        Application::hit(0, 11, TRIBESMAN),
        Application::hit(160, 11, TRIBESMAN),
    ];
    for (name, hits, ends) in [
        ("spider", hits.as_slice(), &[321][..]),
        ("tribesmen", &tribesmen[..], &[170, 1850][..]),
    ] {
        let mut samples = [0; 256];
        for sample in &mut samples {
            let start = Instant::now();
            let charged = phase_replay(std::hint::black_box(hits), ends, 0);
            std::hint::black_box(&charged);
            *sample = start.elapsed().as_nanos();
        }
        samples.sort_unstable();
        println!(
            "poison_replay {name}: n={} p50_ns={} p95_ns={}",
            samples.len(),
            samples[128],
            samples[243]
        );
    }
}

#[test]
#[ignore = "bounded armed-route allocation and timing measurements"]
fn u9_assessment_allocation_and_cpu_measurement() {
    let Some((combat, risks)) = facts() else {
        panic!("the measurement needs selected combat data");
    };
    let (wolf_world, wolf_route) = fixture(&[(113, 96)], false, 134);
    let (phase_world, phase_route) = fixture(&[(113, TRIBESMAN)], true, 210);
    // Overlapping poisonous rows cross the cap on modeled applications, not
    // merely a bad input flag. The part-1 input is otherwise complete.
    let dense_sites: Vec<_> = (100..=140).map(|x| (x, TRIBESMAN)).collect();
    let (dense_world, dense_route) = fixture(&dense_sites, true, 235);
    let initial = input(PoisonState::Clear);
    let mut refreshed = initial;
    refreshed.tick += 1;
    refreshed.hp = 40;
    refreshed.poison = PoisonState::Unknown {
        since: initial.tick,
    };

    for (name, world, route, observation) in [
        ("armed", &wolf_world, &wolf_route, initial),
        ("refreshed", &wolf_world, &wolf_route, refreshed),
        ("worst-phase", &phase_world, &phase_route, initial),
        ("overflow", &dense_world, &dense_route, initial),
    ] {
        let view = producer::route_view(world, route).unwrap();
        let context = estimate(world, combat, risks);
        let assess_and_compare = || {
            let base = assess(view, &context, observation);
            fire_candidate(view, &context, &base, 60)
        };
        let candidate = assess_and_compare();
        if name == "overflow" {
            assert_eq!(candidate.verdict, Verdict::Unknown(UnknownWhy::Overflow));
        } else {
            assert!(candidate.bounds.is_some(), "{candidate:?}");
        }
        let memory = allocation_counter::measure(|| {
            std::hint::black_box(assess_and_compare());
        });
        let mut samples = [0; 64];
        for ns in &mut samples {
            let start = Instant::now();
            std::hint::black_box(assess_and_compare());
            *ns = start.elapsed().as_nanos();
        }
        samples.sort_unstable();
        println!(
            "u9 {name}: visits={} worker_budget={FIRE_WORK_BUDGET} scratch_peak_bytes={} allocations={} alloc_bytes={} allocation_peak_bytes={} n={} p50_ns={} p95_ns={} verdict={:?}",
            candidate.visits,
            candidate.scratch_peak_bytes,
            memory.count_total,
            memory.bytes_total,
            memory.bytes_max,
            samples.len(),
            samples[samples.len() / 2],
            samples[samples.len() * 95 / 100],
            candidate.verdict,
        );
    }
}
