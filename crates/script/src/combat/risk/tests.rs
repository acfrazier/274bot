use super::replay::{candidate_cost, Estimate};
use super::*;
use crate::combat::tables::CombatTables;
use crate::native::WalkAllow;
use api::selected::ClientRevision;
use api::WorldTile;
use nav_planner::contract::{
    BoundZoneKey, MultiwayView, NavLease, RouteView, WildernessView, ZoneTableView,
};
use nav_planner::router::{Leg, Route};
use nav_planner::transport::{TransportEdge, TransportKind, WildernessRules, WildernessZone};
use nav_planner::zones::{Zone, ZoneClass, ZoneKind, ZoneTable};
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

/// A synthetic zone table and wilderness served through the contract views,
/// as the host serves the real pack. The lease comes from the one script
/// test site allowed to construct a world (`gatherer::select::tests`); the
/// fixture keeps a copy of the raw table only to name rows by index.
struct Fixture {
    lease: NavLease,
    table: ZoneTable,
}
impl Fixture {
    fn new(table: ZoneTable, wilderness: WildernessRules) -> Self {
        Self::with_multiway(table, wilderness, &[])
    }
    /// The same world with a multiway table. An empty list is a pack built
    /// without `maps/multiway.csv`: no single-way claim is ever made.
    fn with_multiway(
        table: ZoneTable,
        wilderness: WildernessRules,
        multiway: &[WorldTile],
    ) -> Self {
        let zones = table.clone();
        let keys: Box<[u32]> = nav_planner::pack::keys_from_tiles(multiway.iter().copied())
            .expect("multiway fixture cells pack");
        let lease = crate::gatherer::select::tests::test_nav_lease(move |world| {
            world.graph.zones = Some(zones);
            world.graph.wilderness = wilderness;
            world.graph.multiway = keys;
        });
        Self { lease, table }
    }
    /// No zones at all: route geometry alone.
    fn empty() -> Self {
        Self::new(
            zone_table(vec![], vec![], vec![], vec![], &WildernessRules::default()),
            WildernessRules::default(),
        )
    }
    fn pack(&self) -> PackId {
        self.lease.identity().pack()
    }
    fn zones(&self) -> ZoneTableView<'_> {
        self.lease
            .zones()
            .expect("the fixture world carries a zone table")
    }
    fn wilderness(&self) -> WildernessView<'_> {
        self.lease.wilderness()
    }
    fn multiway(&self) -> MultiwayView<'_> {
        self.lease.multiway()
    }
    fn route<'a>(&self, route: &'a Route) -> RouteView<'a> {
        nav_planner::producer::route_view(&self.lease, route).expect("the lease identity is minted")
    }
    fn path<'a>(&self, route: &'a Route) -> RoutePath<'a> {
        RoutePath::new(self.route(route)).unwrap()
    }
    /// Bind a raw key the way the pack would: a zone row is found through
    /// the tiles it contains, a group through its catalog id.
    fn bound(&self, key: ZoneKey) -> BoundZoneKey {
        let zones = self.zones();
        match key {
            ZoneKey::Zone(index) => {
                let zone = &self.table.zones()[usize::from(index)];
                let level = i32::from(zone.level);
                (zone.min_x..=zone.max_x)
                    .flat_map(|x| (zone.min_z..=zone.max_z).map(move |z| WorldTile { x, z, level }))
                    .flat_map(|tile| zones.containing(tile))
                    .map(|view| view.key())
                    .find(|bound| bound.key() == key)
                    .expect("a zone row contains at least one of its tiles")
            }
            ZoneKey::Group(index) => zones
                .resolve(self.table.groups()[usize::from(index)].id.as_ref())
                .expect("a group resolves by its id"),
        }
    }
}
fn tile(x: i32) -> WorldTile {
    WorldTile {
        x,
        z: 100,
        level: 0,
    }
}
fn tables() -> Arc<CombatTables> {
    CombatTables::build(api::game_data::for_revision(ClientRevision::R289).unwrap()).unwrap()
}
fn input(hp: u8, cap: u8, food: u8, tables: &CombatTables) -> RiskInput {
    let mut value = RiskInput::default();
    value.hp = hp;
    value.hp_max = cap;
    value.prayer = 1;
    value.prayer_base = 1;
    value.combat = Some(1);
    value.pos = tile(80);
    value.poison = PoisonState::Clear;
    value.set_missing_facts(false);
    value.set_input_locked(false);
    value.set_unattributed(false);
    value.set_overflow(false);
    value.food_len = 1;
    value.free_slots = 28 - food;
    value.food_ids[0] = tables.selected().item_by_alias("lobster").unwrap().id;
    value.food_counts[0] = food;
    value
}
fn route(first: i32, last: i32) -> Route {
    Route {
        legs: vec![Leg::Walk {
            tiles: (first..=last).map(tile).collect(),
        }],
        dest: tile(last),
        ticks: f64::from(last - first) / 2.0,
    }
}
fn zone_table(
    zones: Vec<Zone>,
    kinds: Vec<ZoneKind>,
    carves: Vec<(u16, nav_planner::router::AvoidRect)>,
    shapes: Vec<u64>,
    wilderness: &WildernessRules,
) -> ZoneTable {
    ZoneTable::from_parts(
        zones,
        kinds,
        vec![],
        carves,
        shapes,
        WorldTile {
            x: 0,
            z: 0,
            level: 0,
        },
        4096,
        4096,
        wilderness,
    )
    .unwrap()
}
fn known_kind(tables: &CombatTables) -> ZoneKind {
    let npc = tables.selected().npc_by_config("icewarrior").unwrap();
    ZoneKind::new("ice", "Ice warrior", npc.id, 57, false, false)
}
fn one_zone(tables: &CombatTables, spawn: i32, radius: u8) -> ZoneTable {
    zone_table(
        vec![Zone::npc(
            tile(spawn),
            radius,
            ZoneClass::Always,
            u16::MAX,
            0,
        )],
        vec![known_kind(tables)],
        vec![],
        vec![],
        &WildernessRules::default(),
    )
}

/// Real-content crossing shared by the bank-check acceptance tests.
pub(crate) fn provisioning_cross_fixture() -> (NavLease, String) {
    let tables = tables();
    let fixture = Fixture::new(one_zone(&tables, 100, 6), WildernessRules::default());
    let name = fixture
        .zones()
        .name(fixture.bound(ZoneKey::Zone(0)))
        .unwrap();
    (fixture.lease, name)
}

#[test]
fn mobile_without_a_threat_mask_keeps_the_full_conservative_square() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let risks = RiskTables::build(&tables);
    let radius = risks.npc(known_kind(&tables).npc_id).unwrap().r;
    let fixture = Fixture::new(one_zone(&tables, 100, 0), WildernessRules::default());
    for (dx, dz) in [
        (-1, -1),
        (-1, 0),
        (-1, 1),
        (0, -1),
        (0, 1),
        (1, -1),
        (1, 0),
        (1, 1),
    ] {
        let walk = Route {
            legs: vec![Leg::Walk {
                tiles: (0..=i32::from(radius) + 1)
                    .map(|step| WorldTile {
                        x: 100 + dx * step,
                        z: 100 + dz * step,
                        level: 0,
                    })
                    .collect(),
            }],
            dest: WorldTile {
                x: 100 + dx * (i32::from(radius) + 1),
                z: 100 + dz * (i32::from(radius) + 1),
                level: 0,
            },
            ticks: f64::from(radius + 1),
        };
        let plan = build_plan(
            fixture.path(&walk),
            fixture.zones(),
            &risks,
            fixture.wilderness(),
            &input(90, 90, 0, &tables),
        )
        .unwrap();
        assert_eq!(plan.intervals.len(), 1);
        let interval = &plan.intervals[0];
        assert_eq!((interval.a, interval.e), (0, 0));
        assert_eq!(
            (interval.b, interval.f),
            (u16::from(radius), u16::from(radius)),
            "the acquisition point must not shrink pursuit toward ({dx}, {dz})",
        );
    }
}

#[test]
fn geometry_uses_baked_wall_clipping_and_keeps_open_room_pursuit() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let risks = RiskTables::build(&tables);
    let walk = route(95, 110);
    for (wall, expected_last) in [(true, 8), (false, 15)] {
        let mask = nav_planner::zones::ThreatEnvelope {
            zone: 0,
            min_x: 95,
            min_z: 100,
            max_x: 110,
            max_z: 100,
            words: vec![if wall { (1 << 9) - 1 } else { (1 << 16) - 1 }].into_boxed_slice(),
        };
        let table = one_zone(&tables, 100, 1)
            .with_threat_envelopes(vec![mask])
            .unwrap();
        let fixture = Fixture::new(table, WildernessRules::default());
        let value = input(90, 90, 0, &tables);
        let plan = build_plan(
            fixture.path(&walk),
            fixture.zones(),
            &risks,
            fixture.wilderness(),
            &value,
        )
        .unwrap();
        assert_eq!(plan.intervals.len(), 1);
        assert_eq!(
            plan.intervals[0].a, 4,
            "acquisition stays distinct from pursuit"
        );
        assert_eq!(plan.intervals[0].b, expected_last, "wall={wall}");
        assert_eq!(plan.intervals[0].f, expected_last, "wall={wall}");
    }
}

#[test]
fn acquisition_before_attack_mask_retains_later_pursuit_exposure() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let risks = RiskTables::build(&tables);
    let point = |x, z| WorldTile { x, z, level: 0 };
    let origin = point(19, 24);
    let acquisition = point(20, 24);
    let attack = point(24, 31);
    let table = zone_table(
        vec![Zone::npc(point(24, 24), 4, ZoneClass::Always, u16::MAX, 0)],
        vec![known_kind(&tables)],
        vec![],
        vec![],
        &WildernessRules::default(),
    )
    .with_threat_envelopes(vec![nav_planner::zones::ThreatEnvelope {
        zone: 0,
        min_x: attack.x,
        min_z: attack.z,
        max_x: attack.x,
        max_z: attack.z,
        words: vec![1].into_boxed_slice(),
    }])
    .unwrap();
    let fixture = Fixture::new(table, WildernessRules::default());
    let tiles: Vec<_> = std::iter::once(origin)
        .chain((24..=30).map(|z| point(20, z)))
        .chain((21..=24).map(|x| point(x, 30)))
        .chain([attack])
        .collect();
    let last = u16::try_from(tiles.len() - 1).unwrap();
    let walk = Route {
        legs: vec![Leg::Walk { tiles }],
        dest: attack,
        ticks: 18.0,
    };
    let mut value = input(90, 90, 0, &tables);
    value.pos = origin;
    assert_eq!(fixture.table.at(origin).count(), 0);
    assert_eq!(fixture.table.at(acquisition).count(), 1);
    assert_eq!(fixture.table.threat_contains(0, acquisition), Some(false));
    assert_eq!(fixture.table.at(attack).count(), 0);
    let plan = build_plan(
        fixture.path(&walk),
        fixture.zones(),
        &risks,
        fixture.wilderness(),
        &value,
    )
    .unwrap();
    assert_eq!(plan.intervals.len(), 1);
    let interval = &plan.intervals[0];
    assert_eq!(
        interval.a, 1,
        "pursuit starts at the first acquisition X, not the first attack tile"
    );
    assert_eq!((interval.b, interval.e, interval.f), (last, last, last));
    let path = fixture.path(&walk);
    let crossing = plan.crossings[0];
    assert_eq!((crossing.first, crossing.env_first), (1, last));
    assert_eq!(crossing.retreat, last - 1);
    assert_eq!(candidate_cost(path, &plan, 1, false).unwrap(), Some(0));
    assert!(candidate_cost(path, &plan, last, false).unwrap().unwrap() > 0);
    let mut events = odds::EventBuf::new();
    let summary = timeline::build_timeline(
        path,
        &plan,
        &value,
        &tables,
        &risks,
        timeline::PoisonCharge::None,
        &mut events,
    )
    .unwrap();
    assert_eq!(summary.attacks + summary.fixed, 1);
    assert_eq!(
        events.events()[0].tick,
        path.point(last).unwrap().tick as u16
    );
    let assessment = assess(
        fixture.route(&walk),
        &context(&fixture, &risks, &tables),
        value,
    );
    assert!(assessment.plan.complete);
    assert_eq!(assessment.verdict, Verdict::Survivable);
    assert_eq!(assessment.bound, 0.0);
    assert_eq!(assessment.crossings[0].worst, u16::from(interval.max_hit));
    let hold = path.ticks() - path.point(interval.a).unwrap().tick;
    let required = u8::try_from((hold + 8) / 5 + 1).unwrap();
    let mut protected_context = context(&fixture, &risks, &tables);
    protected_context.allow.prayer = true;
    value.prayer_base = 99;
    value.prayer = required - 1;
    assert!(!assess(fixture.route(&walk), &protected_context, value).crossings[0].protect_credited);
    value.prayer = required;
    assert!(assess(fixture.route(&walk), &protected_context, value).crossings[0].protect_credited);
}
/// Effective one-attacker fixture for the S3 hand-worked ice examples. This
/// tests S2a replay arithmetic, not S3's unimplemented eligibility discount.
fn corridor_plan(fx: &Fixture, tables: &CombatTables, prefix: u16) -> RoutePlan {
    let ident = known_kind(tables).npc_id;
    RoutePlan {
        complete: true,
        pack: Some(fx.pack()),
        intervals: vec![ZoneInterval::new(
            fx.bound(ZoneKey::Zone(0)),
            ident,
            tile(120),
            prefix,
            prefix + 25,
            prefix,
            prefix + 25,
            13,
            1,
            6,
            4,
            Style::Melee,
            None,
            false,
            false,
        )
        .unwrap()]
        .into_boxed_slice(),
        crossings: vec![CrossingGeom {
            first: prefix,
            last: prefix + 25,
            env_first: prefix,
            env_last: prefix + 25,
            intervals: (0, 1),
            retreat: prefix - 1,
            forward: prefix + 26,
            leg: 0,
        }]
        .into_boxed_slice(),
    }
}
fn context<'a>(fx: &'a Fixture, risk: &'a RiskTables, tables: &'a CombatTables) -> Estimate<'a> {
    Estimate {
        zones: Some(fx.zones()),
        risks: risk,
        combat: tables,
        wilderness: fx.wilderness(),
        multiway: fx.multiway(),
        allow: WalkAllow::default(),
        generation: 7,
        permitted: false,
    }
}

fn poll_ready<F: Future>(future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    match future.as_mut().poll(&mut context) {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("ready checkpoint suspended"),
    }
}

fn assert_assessments_equal(expected: &RouteAssessment, actual: &RouteAssessment) {
    assert_eq!(expected.verdict, actual.verdict);
    assert_eq!(expected.plan.complete, actual.plan.complete);
    assert_eq!(expected.plan.pack, actual.plan.pack);
    assert_eq!(expected.plan.intervals, actual.plan.intervals);
    assert_eq!(expected.plan.crossings, actual.plan.crossings);
    assert_eq!(expected.crossings, actual.crossings);
    assert_eq!(expected.more, actual.more);
    assert_eq!(expected.supplies, actual.supplies);
    assert_eq!(expected.hp_after, actual.hp_after);
    assert_eq!(expected.volley, actual.volley);
    assert_eq!(expected.bound, actual.bound);
    assert_eq!(expected.poison_test, actual.poison_test);
    assert_eq!(expected.input, actual.input);
    assert_eq!(expected.generation, actual.generation);
    assert_eq!(expected.reason, actual.reason);
}

fn assert_assessment_equivalence(
    route: RouteView<'_>,
    estimate: &Estimate<'_>,
    input: RiskInput,
) -> Arc<RouteAssessment> {
    let synchronous = assess(route, estimate, input);
    let mut checkpoint = || std::future::ready(());
    let cooperative = poll_ready(assess_cooperative(route, estimate, input, &mut checkpoint));
    assert_assessments_equal(&synchronous, &cooperative);
    synchronous
}

struct DropProbe(Arc<AtomicUsize>);

impl Drop for DropProbe {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

struct YieldOnce {
    yielded: bool,
    probe: Option<DropProbe>,
}

impl Future for YieldOnce {
    type Output = ();

    fn poll(self: std::pin::Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        if this.yielded {
            this.probe.take();
            Poll::Ready(())
        } else {
            this.yielded = true;
            Poll::Pending
        }
    }
}

fn wolf_zone(tables: &CombatTables, spawns: &[i32], radius: u8) -> ZoneTable {
    let npc = tables.selected().npc_by_config("wolf").unwrap();
    zone_table(
        spawns
            .iter()
            .map(|spawn| Zone::npc(tile(*spawn), radius, ZoneClass::Always, u16::MAX, 0))
            .collect(),
        vec![ZoneKind::new("wolf", "Wolf", npc.id, 1, false, false)],
        vec![],
        vec![],
        &WildernessRules::default(),
    )
}

fn wolf_input(hp: u8, cap: u8, tables: &CombatTables) -> RiskInput {
    let mut value = input(hp, cap, 0, tables);
    value.defence = 40;
    value.worn_defence = [188, 202, 198, 190];
    value
}

fn schedule_interval(
    fx: &Fixture,
    zone: u16,
    ident: i32,
    spawn: i32,
    ticks: std::ops::RangeInclusive<u16>,
    max_hit: u8,
    rate: u8,
) -> ZoneInterval {
    ZoneInterval::new(
        fx.bound(ZoneKey::Zone(zone)),
        ident,
        tile(spawn),
        *ticks.start(),
        *ticks.end(),
        *ticks.start(),
        *ticks.end(),
        1,
        1,
        max_hit,
        rate,
        Style::Melee,
        None,
        false,
        false,
    )
    .unwrap()
}

fn schedule_plan(fx: &Fixture, intervals: Vec<ZoneInterval>) -> RoutePlan {
    RoutePlan {
        complete: true,
        pack: Some(fx.pack()),
        intervals: intervals.into_boxed_slice(),
        crossings: Vec::new().into_boxed_slice(),
    }
}

fn transport_entering_walk(first: i32, last: i32) -> Route {
    Route {
        legs: vec![
            Leg::Transport {
                edge: Box::new(edge(tile(80), tile(first), 5)),
            },
            Leg::Walk {
                tiles: (first..=last).map(tile).collect(),
            },
        ],
        dest: tile(last),
        ticks: 0.0,
    }
}

#[test]
fn timeline_counts_each_zone_once_per_own_rate() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let risk = RiskTables::build(&tables);
    let fx = Fixture::new(wolf_zone(&tables, &[100], 1), WildernessRules::default());
    let walk = route(100, 107);
    let plan = schedule_plan(
        &fx,
        vec![schedule_interval(
            &fx,
            0,
            tables.selected().npc_by_config("wolf").unwrap().id,
            100,
            0..=7,
            6,
            6,
        )],
    );
    let value = wolf_input(40, 40, &tables);
    let mut events = odds::EventBuf::new();
    let summary = timeline::build_timeline(
        fx.path(&walk),
        &plan,
        &value,
        &tables,
        &risk,
        timeline::PoisonCharge::None,
        &mut events,
    )
    .unwrap();

    // Old: one rounded window attack; new: own-rate ticks 0 and 6.
    assert_eq!(summary.attacks, 2);
    assert_eq!(
        events
            .events()
            .iter()
            .map(|event| event.tick)
            .collect::<Vec<_>>(),
        [0, 6],
        "12 ticks at rate 6 has two attacks, not one or three",
    );
}

#[test]
fn timeline_sums_every_exposed_zone() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let risk = RiskTables::build(&tables);
    let spawns: Vec<_> = (0..12).map(|index| 100 + index * 2).collect();
    let fx = Fixture::new(wolf_zone(&tables, &spawns, 1), WildernessRules::default());
    let ident = tables.selected().npc_by_config("wolf").unwrap().id;
    let plan = schedule_plan(
        &fx,
        (0..12)
            .map(|index| {
                schedule_interval(&fx, index, ident, spawns[usize::from(index)], 0..=1, 6, 4)
            })
            .collect(),
    );
    let walk = route(100, 101);
    let value = wolf_input(40, 40, &tables);
    let mut events = odds::EventBuf::new();
    let summary = timeline::build_timeline(
        fx.path(&walk),
        &plan,
        &value,
        &tables,
        &risk,
        timeline::PoisonCharge::None,
        &mut events,
    )
    .unwrap();

    // Old: a four-attacker cap discarded rows; new: all 12 zone events sum.
    assert_eq!(summary.attacks, 12, "no per-window attacker cap");
    assert_eq!(events.events().len(), 12);
    assert!(events.events().iter().all(|event| event.tick == 0));
}

#[test]
fn timeline_charges_unknown_and_npc_poison_pulses_both() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let npc = tables.selected().npc_by_config("poisonspider").unwrap();
    let fx = Fixture::new(
        zone_table(
            vec![Zone::npc(tile(100), 1, ZoneClass::Always, u16::MAX, 0)],
            vec![ZoneKind::new(
                "poisonspider",
                "Poison spider",
                npc.id,
                1,
                npc.ap_attack,
                false,
            )],
            vec![],
            vec![],
            &WildernessRules::default(),
        ),
        WildernessRules::default(),
    );
    let risks = RiskTables::build(&tables);
    let kind = risks.npc(npc.id).unwrap();
    assert_eq!(kind.unknown_for(), None);
    assert!(kind.poison > 0);
    let walk = route(80, 124);
    let row = ZoneInterval::new(
        fx.bound(ZoneKey::Zone(0)),
        npc.id,
        tile(100),
        0,
        44,
        0,
        44,
        kind.r,
        kind.reach,
        kind.max_hit,
        kind.rate,
        kind.style,
        None,
        kind.ap(),
        false,
    )
    .unwrap();
    let plan = schedule_plan(&fx, vec![row]);
    let mut value = input(90, 90, 0, &tables);
    value.set_map_members(true);
    value.poison = PoisonState::Unknown { since: 0 };
    let mut events = odds::EventBuf::new();

    timeline::build_timeline(
        fx.path(&walk),
        &plan,
        &value,
        &tables,
        &risks,
        timeline::PoisonCharge::Unknown {
            q: risks.poison_unknown_v,
        },
        &mut events,
    )
    .unwrap();

    let pulses: Vec<_> = events
        .events()
        .iter()
        .filter(|event| event.kind == odds::EventKind::Poison)
        .map(|event| (event.tick, event.amount))
        .collect();
    let npc_pulse = (0, kind.poison);
    let unknown_pulse = (0, risks.poison_unknown_v);
    // Old: Unknown charge replaced active NPC poison; new: both sources pulse.
    assert_eq!(
        pulses,
        [
            npc_pulse,
            (30, kind.poison),
            (60, kind.poison),
            unknown_pulse,
            (30, risks.poison_unknown_v),
            (60, risks.poison_unknown_v),
        ],
        "the NPC onset and Unknown-state charge are both deterministic sources",
    );

    let delayed = ZoneInterval { a: 1, e: 20, ..row };
    let delayed_plan = schedule_plan(&fx, vec![delayed]);
    timeline::build_timeline(
        fx.path(&walk),
        &delayed_plan,
        &value,
        &tables,
        &risks,
        timeline::PoisonCharge::Unknown {
            q: risks.poison_unknown_v,
        },
        &mut events,
    )
    .unwrap();
    let delayed_pulses: Vec<_> = events
        .events()
        .iter()
        .filter(|event| event.kind == odds::EventKind::Poison)
        .map(|event| (event.tick, event.amount))
        .collect();
    assert_eq!(
        delayed_pulses,
        [
            (30, kind.poison),
            (60, kind.poison),
            unknown_pulse,
            (30, risks.poison_unknown_v),
            (60, risks.poison_unknown_v),
        ],
        "NPC poison starts at attack exposure; pre-existing poison does not wait",
    );
    assert!(events
        .events()
        .iter()
        .filter(|event| event.kind != odds::EventKind::Poison)
        .all(|event| event.tick >= 30));
}

#[test]
fn poison_charge_includes_tick_zero() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let risk = RiskTables::build(&tables);
    let fx = Fixture::empty();
    let plan = schedule_plan(&fx, Vec::new());
    let mut value = input(90, 90, 0, &tables);
    value.poison = PoisonState::Unknown { since: 0 };

    // Old: the first pulse waited a period; new: charge starts at route tick 0.
    for (walk, expected_ticks) in [(route(10, 28), vec![0]), (route(10, 29), vec![0, 30])] {
        let mut events = odds::EventBuf::new();
        timeline::build_timeline(
            fx.path(&walk),
            &plan,
            &value,
            &tables,
            &risk,
            timeline::PoisonCharge::Unknown { q: 11 },
            &mut events,
        )
        .unwrap();
        assert_eq!(
            events
                .events()
                .iter()
                .filter(|event| event.kind == odds::EventKind::Poison)
                .map(|event| event.tick)
                .collect::<Vec<_>>(),
            expected_ticks,
        );
    }
}

#[test]
fn admission_wolf_crossing_admits_at_base_40_without_food() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(wolf_zone(&tables, &[100], 1), WildernessRules::default());
    let risk = RiskTables::build(&tables);
    let walk = route(90, 108);
    let cx = context(&fx, &risk, &tables);
    let assessment =
        assert_assessment_equivalence(fx.route(&walk), &cx, wolf_input(40, 40, &tables));

    // Old: this route required a food fix; new: its no-food bound admits.
    assert_eq!(
        assessment.verdict,
        Verdict::Survivable,
        "{}",
        assessment.reason
    );
    assert_eq!(assessment.input.food_counts[0], 0);
    assert!(assessment.bound <= consts::DEATH_BOUND);
    assert_eq!(assessment.hp_after, 40);
}

#[test]
fn admission_no_grants_passes_through_estimate() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(wolf_zone(&tables, &[100], 1), WildernessRules::default());
    let risk = RiskTables::build(&tables);
    let cx = context(&fx, &risk, &tables);
    assert!(!cx.permitted);

    let walk = route(90, 108);
    let assessment = assess(fx.route(&walk), &cx, wolf_input(40, 40, &tables));
    // Old: no grant value was carried; new: None keeps the full risk check.
    assert_eq!(assessment.verdict, Verdict::Survivable);
    assert!(assessment.plan.complete);
}

#[test]
fn admission_granted_unsurvivable_crossing_is_refused() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(wolf_zone(&tables, &[100], 1), WildernessRules::default());
    let risk = RiskTables::build(&tables);
    let walk = route(90, 108);
    let mut cx = context(&fx, &risk, &tables);
    cx.permitted = true;

    // Permission never bypasses the death bound; it only waives NoWayOut.
    let assessment = assess(fx.route(&walk), &cx, input(1, 1, 0, &tables));
    assert_eq!(assessment.verdict, Verdict::Unsurvivable);
    assert!(assessment.bound > consts::DEATH_BOUND);
}

#[test]
fn admission_declared_no_way_out_endpoint_is_judged_on_the_walk() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(one_zone(&tables, 100, 1), WildernessRules::default());
    let risk = RiskTables::build(&tables);
    let walk = transport_entering_walk(100, 101);
    let assessment = assess(
        fx.route(&walk),
        &context(&fx, &risk, &tables),
        input(90, 90, 0, &tables),
    );

    // Old: endpoint arrival could bypass the crossing; new: judge the walk.
    assert_eq!(assessment.plan.crossings.len(), 1);
    assert!(!assessment.plan.crossings[0].has_way_out());
    assert_eq!(assessment.verdict, Verdict::Unsurvivable);
    assert!(assessment.reason.contains("NoWayOut"));
}

#[test]
fn admission_permitted_walk_waives_no_way_out_but_not_the_death_bound() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(one_zone(&tables, 100, 1), WildernessRules::default());
    let risk = RiskTables::build(&tables);
    let walk = transport_entering_walk(100, 101);
    let mut cx = context(&fx, &risk, &tables);
    cx.permitted = true;

    let covered = assess(fx.route(&walk), &cx, input(90, 90, 0, &tables));
    assert_eq!(covered.plan.crossings.len(), 1);
    assert!(!covered.plan.crossings[0].has_way_out());
    assert_eq!(covered.verdict, Verdict::Survivable, "{}", covered.reason);
    assert!(!covered.reason.contains("NoWayOut"));

    let lethal = assess(fx.route(&walk), &cx, input(1, 1, 0, &tables));
    assert_eq!(lethal.verdict, Verdict::Unsurvivable);
    assert!(lethal.bound > consts::DEATH_BOUND);
    assert!(!lethal.reason.contains("NoWayOut"));
}

#[test]
fn admission_permission_never_bypasses_unknown_facts() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let missing_id = (0..=i32::from(i16::MAX))
        .find(|id| tables.npc(*id).is_none())
        .expect("the selected table has an unused compact NPC id");
    let w = WildernessRules::default();
    let fx = Fixture::new(
        zone_table(
            vec![Zone::npc(tile(100), 1, ZoneClass::Always, u16::MAX, 0)],
            vec![ZoneKind::new(
                "missing",
                "Missing combat facts",
                missing_id,
                1,
                false,
                false,
            )],
            vec![],
            vec![],
            &w,
        ),
        w,
    );
    let risk = RiskTables::build(&tables);
    let mut cx = context(&fx, &risk, &tables);
    cx.permitted = true;
    let walk = transport_entering_walk(100, 101);
    let assessment = assess(fx.route(&walk), &cx, input(90, 90, 0, &tables));

    // Permission only waives NoWayOut; unknown facts still refuse.
    assert_eq!(
        assessment.verdict,
        Verdict::Unknown(UnknownWhy::MissingFacts)
    );
    assert!(!assessment.reason.contains("NoWayOut"));
}

#[test]
fn admission_credits_no_protect() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(wolf_zone(&tables, &[100], 1), WildernessRules::default());
    let risk = RiskTables::build(&tables);
    let walk = route(90, 108);
    let cx = context(&fx, &risk, &tables);
    let unprotected = assess(fx.route(&walk), &cx, wolf_input(40, 40, &tables));
    let mut protected_input = wolf_input(40, 40, &tables);
    protected_input.active_protect = Style::Melee;
    let protected = assess(fx.route(&walk), &cx, protected_input);

    // Old: active Protect lowered risk; new: the bound is unchanged.
    assert_eq!(unprotected.verdict, protected.verdict);
    assert_eq!(unprotected.bound, protected.bound);
}

#[test]
fn crossing_display_volley_saturates_u8() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(
        wolf_zone(&tables, &[100, 101], 1),
        WildernessRules::default(),
    );
    let mut risk = RiskTables::build(&tables);
    let wolf = tables.selected().npc_by_config("wolf").unwrap().id;
    risk.npc_mut(wolf).unwrap().max_hit = 200;
    let walk = route(90, 108);
    let assessment = assess(
        fx.route(&walk),
        &context(&fx, &risk, &tables),
        wolf_input(40, 40, &tables),
    );

    // Old: display overflow became Unknown(Overflow); new: u8 output saturates.
    assert_eq!(assessment.plan.intervals.len(), 2);
    assert_eq!(assessment.crossings[0].volley, u8::MAX);
    assert_eq!(assessment.volley, u8::MAX);
}

#[test]
fn admission_reason_states_an_upper_bound() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(wolf_zone(&tables, &[100], 1), WildernessRules::default());
    let risk = RiskTables::build(&tables);
    let walk = route(90, 108);
    let assessment = assess(
        fx.route(&walk),
        &context(&fx, &risk, &tables),
        input(1, 1, 0, &tables),
    );

    // Old: the reason claimed a lower bound; new: state the conservative upper bound.
    assert_eq!(assessment.verdict, Verdict::Unsurvivable);
    assert!(assessment.reason.contains("upper bound"));
    assert!(!assessment.reason.contains("at least"));
}

#[test]
fn verdict_fixable_with_is_gone() {
    // Exhaustive matching is intentional: the old FixableWith verdict has no
    // remaining risk-core or host-admission representation.
    let is_terminal = |verdict| match verdict {
        Verdict::Survivable | Verdict::Unsurvivable | Verdict::Unknown(_) => true,
    };
    assert!(is_terminal(Verdict::Survivable));
}

#[test]
fn poison_charged_pass_admits_at_once() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(wolf_zone(&tables, &[100], 1), WildernessRules::default());
    let risk = RiskTables::build(&tables);
    let walk = route(90, 108);
    let mut value = wolf_input(40, 40, &tables);
    value.poison = PoisonState::Unknown { since: 0 };
    let assessment = assess(fx.route(&walk), &context(&fx, &risk, &tables), value);

    // Old: Unknown always started a hold; new: a passing charged bound admits now.
    assert_eq!(
        assessment.verdict,
        Verdict::Survivable,
        "{}",
        assessment.reason
    );
    assert!(matches!(
        assessment.poison_test,
        PoisonTest::PassesCharged { charged } if charged <= consts::DEATH_BOUND
    ));
}

#[test]
fn poison_charged_fail_clear_pass_holds_at_retreat() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(one_zone(&tables, 100, 1), WildernessRules::default());
    let risk = RiskTables::build(&tables);
    let walk = route(80, 252);
    let mut value = input(90, 90, 0, &tables);
    value.poison = PoisonState::Unknown { since: 0 };
    let assessment = assess(fx.route(&walk), &context(&fx, &risk, &tables), value);

    // Old: Unknown was refused before reassessment; new: wait at the safe retreat.
    assert_eq!(
        assessment.verdict,
        Verdict::Survivable,
        "{}",
        assessment.reason
    );
    let retreat = assessment.plan.crossings[0].retreat;
    assert_ne!(retreat, CrossingGeom::NONE);
    assert!(assessment.bound <= consts::DEATH_BOUND);
    assert!(matches!(
        assessment.poison_test,
        PoisonTest::WaitForClear {
            charged,
            until_index,
        } if charged > consts::DEATH_BOUND && until_index == retreat
    ));
}

#[test]
fn poison_no_safe_tile_admits_on_clear_bound() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(one_zone(&tables, 100, 1), WildernessRules::default());
    let risk = RiskTables::build(&tables);
    let walk = transport_entering_walk(100, 300);
    let mut value = input(90, 90, 0, &tables);
    value.poison = PoisonState::Unknown { since: 0 };
    let assessment = assess(fx.route(&walk), &context(&fx, &risk, &tables), value);

    // Old: Unknown alone refused a no-retreat route; new: admit on the clear bound.
    assert_eq!(
        assessment.verdict,
        Verdict::Survivable,
        "{}",
        assessment.reason
    );
    assert_eq!(assessment.plan.crossings[0].retreat, CrossingGeom::NONE);
    assert!(assessment.bound <= consts::DEATH_BOUND);
    assert!(matches!(
        assessment.poison_test,
        PoisonTest::NoSafeTile { charged } if charged > consts::DEATH_BOUND
    ));
    assert!(assessment.reason.contains("no tile to wait on"));
    let mut low_hp = input(1, 1, 0, &tables);
    low_hp.poison = PoisonState::Unknown { since: 0 };
    let refused = assess(fx.route(&walk), &context(&fx, &risk, &tables), low_hp);
    // Old: Unknown itself determined the refusal; new: the clear bound must fail.
    assert_eq!(refused.verdict, Verdict::Unsurvivable);
    assert!(refused.bound > consts::DEATH_BOUND);
    assert_eq!(refused.poison_test, PoisonTest::NotNeeded);
    assert!(!refused.reason.contains("no tile to wait on"));
}

#[test]
fn poison_facts_missing_is_unknown() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(one_zone(&tables, 100, 1), WildernessRules::default());
    let mut risk = RiskTables::build(&tables);
    risk.poison_unknown_v = u8::MAX;
    let walk = route(88, 112);
    let mut value = input(90, 90, 0, &tables);
    value.poison = PoisonState::Unknown { since: 0 };
    let assessment = assess(fx.route(&walk), &context(&fx, &risk, &tables), value);

    // Old: missing poison data could understate risk; new: invalid q fails closed.
    assert_eq!(assessment.verdict, Verdict::Unknown(UnknownWhy::Poison));
}

#[test]
fn poison_zero_crossings_never_waits() {
    if !api::test_support::game_data_available() {
        return;
    }
    let assessment = assess_poison_state(PoisonState::Unknown { since: 0 }, false);

    // Old: Unknown alone blocked all routes; new: zero crossings need no hold.
    assert!(assessment.plan.crossings.is_empty());
    assert_eq!(assessment.verdict, Verdict::Survivable);
    assert_eq!(assessment.poison_test, PoisonTest::NotNeeded);
}

pub(super) fn assess_poison_state(poison: PoisonState, crossing: bool) -> Arc<RouteAssessment> {
    let tables = tables();
    let fx = Fixture::new(one_zone(&tables, 100, 1), WildernessRules::default());
    let risks = RiskTables::build(&tables);
    let mut value = input(90, 90, 0, &tables);
    value.poison = poison;
    let walk = if crossing {
        route(88, 112)
    } else {
        route(10, 20)
    };
    assess(fx.route(&walk), &context(&fx, &risks, &tables), value)
}

fn unattributed_onset() -> PoisonState {
    PoisonState::Onset {
        since: 0,
        q: None,
        hit_since_line: false,
    }
}

#[test]
fn replay_onset_charges_unknown_pulse() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::empty();
    let walk = route(10, 20);
    let mut value = input(90, 90, 0, &tables);
    value.poison = unattributed_onset();

    let result = super::replay::replay(
        fx.path(&walk),
        &RoutePlan::default(),
        &value,
        &tables,
        WalkAllow::default(),
        None,
        |_, _, _, _, _| {},
    )
    .unwrap();
    assert_eq!(result.hp_after, 79);
}

#[test]
fn replay_hits_charges_onset_per_period() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::empty();
    let walk = route(10, 132);
    let mut value = input(90, 90, 0, &tables);
    value.poison = unattributed_onset();

    let result = super::replay::replay(
        fx.path(&walk),
        &RoutePlan::default(),
        &value,
        &tables,
        WalkAllow::default(),
        None,
        |_, _, _, _, _| {},
    )
    .unwrap();
    // 123 tiles take 185 bounded replay ticks: fires at 0, 30, ..., 180.
    assert!(result.passed);
    assert_eq!(result.hp_after, 90 - 7 * 11);
}

#[test]
fn replay_early_pass_refuses_onset() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::empty();
    let walk = route(10, 20);
    let mut value = input(5, 5, 0, &tables);
    value.poison = unattributed_onset();

    let result = super::replay::replay(
        fx.path(&walk),
        &RoutePlan::default(),
        &value,
        &tables,
        WalkAllow::default(),
        None,
        |_, _, _, _, _| {},
    )
    .unwrap();
    assert!(!result.passed);
    assert_eq!(result.failed_tick, Some(0));
}

/// A no-crossing route skips only the Unknown-poison wait, not lethal observed Onset damage.
#[test]
fn replay_no_crossing_walk_refuses_lethal_onset_without_food_credit() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::empty();
    let risks = RiskTables::build(&tables);
    let estimate = context(&fx, &risks, &tables);
    let short_walk = route(10, 20);
    let mut no_food = input(5, 5, 0, &tables);
    no_food.poison = unattributed_onset();
    let assessment = assess(fx.route(&short_walk), &estimate, no_food);
    assert!(assessment.plan.crossings.is_empty());
    assert_eq!(assessment.verdict, Verdict::Survivable);

    let long_walk = route(10, 252);
    let mut food_is_not_credited = input(20, 30, 1, &tables);
    food_is_not_credited.poison = unattributed_onset();
    let assessment = assess(fx.route(&long_walk), &estimate, food_is_not_credited);
    assert!(assessment.plan.crossings.is_empty());
    // Old: Survivable from a no-crossing exemption. New: Onset is known, so its lethal pulses count.
    assert_eq!(assessment.verdict, Verdict::Unsurvivable);
    assert!(assessment.bound > consts::DEATH_BOUND);
    assert_eq!(assessment.hp_after, 20);
    assert!(assessment
        .supplies
        .iter()
        .all(|need| !matches!(need, SupplyNeed::Food { .. })));
}

#[test]
fn replay_refreshed_poisoned_charges_max_pulse() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::empty();
    let walk = route(10, 20);
    let mut value = input(90, 90, 0, &tables);
    value.poison = PoisonState::Poisoned {
        per_tick: 3,
        last_mark: 0,
        hit_since_mark: true,
    };

    let result = super::replay::replay(
        fx.path(&walk),
        &RoutePlan::default(),
        &value,
        &tables,
        WalkAllow::default(),
        None,
        |_, _, _, _, _| {},
    )
    .unwrap();
    assert_eq!(result.hp_after, 79);
    assert_eq!(
        eat_line(
            fx.path(&walk),
            &RoutePlan::default(),
            0,
            &value,
            &tables,
            WalkAllow::default()
        ),
        Ok(23),
        "a refreshed no-crossing floor uses the strongest pulse"
    );
}

#[test]
fn u9_compact_layout_and_limit_round_trips() {
    if !api::test_support::game_data_available() {
        return;
    }
    assert!(std::mem::size_of::<RiskInput>() <= 128);
    assert!(std::mem::size_of::<PoisonState>() <= 8);
    assert!(std::mem::size_of::<KindRisk>() <= 12);
    // T5.1: the retained zone identity is a pack-bound key (16 bytes), so a
    // row is 40 bytes, up from 24.
    assert!(std::mem::size_of::<ZoneInterval>() <= 40);
    assert!(std::mem::size_of::<Crossing>() <= 32);
    let fx = Fixture::new(one_zone(&tables(), 100, 1), WildernessRules::default());
    let zone = fx.bound(ZoneKey::Zone(0));
    for x in [0, 16383] {
        for z in [0, 16383] {
            for level in [0, 3] {
                let point = WorldTile { x, z, level };
                assert_eq!(PackedTile::new(point).unwrap().tile(), point);
                for ident in [-1, i32::from(i16::MAX)] {
                    let row = ZoneInterval::new(
                        zone,
                        ident,
                        point,
                        u16::MAX,
                        u16::MAX,
                        u16::MAX,
                        u16::MAX,
                        255,
                        255,
                        255,
                        255,
                        Style::Unknown,
                        Some(UnknownKind::Overflow),
                        true,
                        true,
                    )
                    .unwrap();
                    assert_eq!(row.ident(), ident);
                    assert_eq!(row.a, u16::MAX);
                    assert_eq!(row.spawn.tile(), point);
                }
            }
        }
    }
    for point in [
        WorldTile {
            x: -1,
            z: 0,
            level: 0,
        },
        WorldTile {
            x: 16384,
            z: 0,
            level: 0,
        },
        WorldTile {
            x: 0,
            z: 16384,
            level: 0,
        },
        WorldTile {
            x: 0,
            z: 0,
            level: 4,
        },
    ] {
        assert_eq!(PackedTile::new(point), Err(UnknownWhy::Overflow));
    }
    assert_eq!(
        ZoneInterval::new(
            zone,
            32768,
            tile(1),
            0,
            0,
            0,
            0,
            1,
            1,
            1,
            1,
            Style::Melee,
            None,
            false,
            false
        ),
        Err(UnknownWhy::Overflow)
    );
    assert_eq!(
        ZoneInterval::new(
            zone,
            -2,
            tile(1),
            0,
            0,
            0,
            0,
            1,
            1,
            1,
            1,
            Style::Melee,
            None,
            false,
            false
        ),
        Err(UnknownWhy::Overflow)
    );
    assert_eq!(
        ZoneInterval::new(
            zone,
            1,
            tile(1),
            2,
            1,
            0,
            3,
            1,
            1,
            1,
            1,
            Style::Melee,
            None,
            false,
            false
        ),
        Err(UnknownWhy::Overflow)
    );
    for (a, b, e, f, valid) in [
        (1, 3, 2, 3, true),
        (1, 3, 0, 3, true),
        (0, 3, 0, 3, true),
        (0, 3, 1, 3, false),
        (1, 2, 3, 3, false),
        (1, 3, 2, 2, false),
    ] {
        let row = ZoneInterval::new(
            zone,
            1,
            tile(1),
            a,
            b,
            e,
            f,
            1,
            1,
            1,
            1,
            Style::Melee,
            None,
            false,
            false,
        );
        assert_eq!(row.is_ok(), valid, "a={a}, b={b}, e={e}, f={f}");
    }
}

#[test]
fn r1_m3_scene_counts_cannot_reduce_the_uncapped_union() {
    for (live, estimate, nearby) in [(1, 2, 1), (4, 300, 255), (1, 1, 0), (2, 3, 3)] {
        assert!(
            live + estimate > nearby,
            "nearby count is incomplete evidence"
        );
        assert_eq!(attacker_count(live, estimate).unwrap(), live + estimate);
    }
    assert_eq!(attacker_count(u16::MAX, 1), Err(UnknownWhy::Overflow));
}

#[test]
fn u2_unknown_classes_fail_closed_through_the_real_assessment() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let wilderness = WildernessRules::default();
    for (config, class) in [
        ("shadow_spider", UnknownKind::Bespoke),
        ("red_dragon", UnknownKind::Dragonfire),
        ("trail_hard2", UnknownKind::CounterProtect),
        ("ikov_firewarrior", UnknownKind::Magic),
        ("wizard", UnknownKind::Mixed),
    ] {
        let npc = tables.selected().npc_by_config(config).unwrap();
        let fx = Fixture::new(
            zone_table(
                vec![Zone::npc(tile(100), 2, ZoneClass::Always, u16::MAX, 0)],
                vec![ZoneKind::new(
                    config,
                    config,
                    npc.id,
                    1,
                    npc.ap_attack,
                    false,
                )],
                vec![],
                vec![],
                &wilderness,
            ),
            wilderness.clone(),
        );
        let risks = RiskTables::build(&tables);
        let value = input(90, 90, 10, &tables);
        let assessment = assess(
            fx.route(&route(88, 112)),
            &context(&fx, &risks, &tables),
            value,
        );
        assert_eq!(
            assessment.verdict,
            Verdict::Unknown(UnknownWhy::Kind(class)),
            "{config}"
        );
        assert!(assessment.reason.contains(config), "{config}");
        assert!(
            assessment.reason.contains(&format!("{class:?}")),
            "{config}"
        );
    }
    let poison = tables.selected().npc_by_config("poisonspider").unwrap();
    let poison_risk = KindRisk::from_npc(poison, &tables);
    assert_eq!(poison_risk.unknown, UnknownKind::Known);
    assert_eq!(poison_risk.unknown_for(), None);

    // No strength= line: the engine default is 1 (NpcType.ts:106). Max hit 1
    // is select.rs:204 at strength 1 and strengthbonus 0. No packed 289 row
    // still lacks the stat after that default, so this test no longer has a
    // real-table MissingStat row.
    let man = tables.selected().npc_by_config("man").unwrap();
    assert_eq!(man.strength, Some(1));
    let man_risk = KindRisk::from_npc(man, &tables);
    assert_eq!(man_risk.unknown, UnknownKind::Known);
    assert_eq!(man_risk.max_hit, 1);
    assert_eq!(crate::combat::select::facts::npc_max_hit(man), Some(1));
}

/// T5.1 representation closure: risk reads each zone's facts through that
/// zone's facade kind view, keyed by NPC id, never through the pack's kind
/// rows or their order. Here kind rows are stored in an order unrelated to
/// their zones, one kind serves three zones, and NPC, magic, mixed,
/// curated-hazard, uncurated-hazard and missing-facts kinds all appear, so a
/// lookup by any other row or kind index misclassifies some zone.
#[test]
fn t5_1_each_zone_classifies_as_the_kind_its_pack_row_names() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let npc = |config: &str| tables.selected().npc_by_config(config).unwrap();
    let kind = |id: &str, npc_id: i32| ZoneKind::new(id, id, npc_id, 1, false, false);
    let hazard = |max_hit, unknown| {
        KindRisk::new(
            max_hit,
            1,
            0,
            0,
            Style::Unknown,
            unknown,
            0,
            0,
            false,
            false,
            false,
            true,
        )
    };
    let ice = KindRisk::from_npc(npc("icewarrior"), &tables);
    let magic = KindRisk::from_npc(npc("ikov_firewarrior"), &tables);
    let wizard = KindRisk::from_npc(npc("wizard"), &tables);
    let missing = KindRisk::new(
        0,
        0,
        0,
        0,
        Style::Unknown,
        UnknownKind::MissingFacts,
        0,
        0,
        false,
        false,
        false,
        false,
    );
    let kinds = vec![
        kind("ikov-firewarrior", npc("ikov_firewarrior").id),
        kind("ikov-lava-bridge", -1),
        kind("uncurated-hazard", -1),
        kind("wizard", npc("wizard").id),
        kind("missing-facts", i32::from(i16::MAX)),
        known_kind(&tables),
    ];
    // (kind row of zone row i, its class and facts)
    let rows = [
        (5, None, ice),
        (0, Some(UnknownKind::Magic), magic),
        (5, None, ice),
        (3, Some(UnknownKind::Mixed), wizard),
        (1, None, hazard(20, UnknownKind::Known)),
        (
            2,
            Some(UnknownKind::HazardDamage),
            hazard(0, UnknownKind::HazardDamage),
        ),
        (4, Some(UnknownKind::MissingFacts), missing),
        (5, None, ice),
    ];
    let w = WildernessRules::default();
    let fx = Fixture::new(
        zone_table(
            rows.iter()
                .enumerate()
                .map(|(row, (kind, _, _))| {
                    Zone::npc(
                        tile(10 + 30 * row as i32),
                        1,
                        ZoneClass::Always,
                        u16::MAX,
                        *kind,
                    )
                })
                .collect(),
            kinds,
            vec![],
            vec![],
            &w,
        ),
        w,
    );
    let risks = RiskTables::build(&tables);
    let zones = fx.zones();
    for (row, (kind, class, facts)) in rows.iter().enumerate() {
        let view = zones.zone(fx.bound(ZoneKey::Zone(row as u16))).unwrap();
        assert_eq!(
            view.kind().id(),
            fx.table.kinds()[usize::from(*kind)].id.as_ref()
        );
        let read = risks.zone_kind(view.kind());
        assert_eq!(read, *facts, "zone row {row}");
        assert_eq!(read.unknown_for(), *class, "zone row {row}");
    }

    let walk = route(0, 10 + 30 * rows.len() as i32);
    let mut value = input(99, 99, 0, &tables);
    value.set_map_members(true);
    let plan = build_plan(fx.path(&walk), zones, &risks, fx.wilderness(), &value).unwrap();
    let mut seen = [false; 8];
    for interval in plan.intervals.iter() {
        let ZoneKey::Zone(row) = interval.zone.key() else {
            panic!("an interval names a zone row");
        };
        let (_, class, facts) = rows[usize::from(row)];
        assert_eq!(interval.unknown_kind(), class, "zone row {row}");
        assert_eq!(
            (
                interval.max_hit,
                interval.rate,
                interval.r,
                interval.reach,
                interval.style,
                interval.ap(),
                interval.hazard(),
            ),
            (
                facts.max_hit,
                facts.rate,
                facts.r,
                facts.reach,
                facts.style,
                facts.ap(),
                facts.hazard(),
            ),
            "zone row {row}"
        );
        seen[usize::from(row)] = true;
    }
    assert!(seen.iter().all(|seen| *seen), "every zone is crossed");

    let cx = context(&fx, &risks, &tables);
    let assessment = assess(fx.route(&walk), &cx, value);
    assert_eq!(
        assessment.verdict,
        Verdict::Unknown(UnknownWhy::Kind(UnknownKind::Magic)),
        "the first unsupported zone on the walk is the magic firewarrior"
    );
    assert!(
        assessment
            .reason
            .contains("Route crosses Ice warrior at 10,100"),
        "{}",
        assessment.reason
    );
}

#[test]
fn u3_c4_real_assessment_sums_live_and_estimated_rows_without_scene_coverage() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let wilderness = WildernessRules::default();
    // Scene readiness/count is deliberately not an assessment input. These
    // cases encode beyond-view, count-limited, absent-retained and disjoint
    // scenarios at the real assessment seam, not just n(k) arithmetic.
    for (case, live, estimated) in [
        ("horizon beyond distance 15", 1, 2),
        ("more than 255 nearby NPCs", 4, 300),
        ("retained row absent from current view", 1, 1),
        ("disjoint live and estimated actors", 2, 3),
    ] {
        let fx = Fixture::new(
            zone_table(
                (0..estimated)
                    .map(|index| {
                        let spawn = if estimated > 255 {
                            WorldTile {
                                x: 100 + (index % 20) as i32,
                                z: 93 + (index / 20) as i32,
                                level: 0,
                            }
                        } else {
                            tile(100 + index as i32)
                        };
                        Zone::npc(
                            spawn,
                            if estimated > 255 { 8 } else { 1 },
                            ZoneClass::Always,
                            u16::MAX,
                            0,
                        )
                    })
                    .collect(),
                vec![known_kind(&tables)],
                vec![],
                vec![],
                &wilderness,
            ),
            wilderness.clone(),
        );
        let mut risks = RiskTables::build(&tables);
        if estimated > 255 {
            // A synthetic broad tether makes all 300 distinct spawns persist
            // beyond the 255-row view, without invalid acquisition geometry.
            risks.npc_mut(known_kind(&tables).npc_id).unwrap().r = 64;
        }
        let mut value = input(99, 99, 0, &tables);
        value.free_slots = 0;
        value.live_len = live;
        for (index, row) in value.live.iter_mut().take(usize::from(live)).enumerate() {
            *row = LiveRow {
                actor: crate::combat::ActorRef {
                    kind: crate::combat::ActorKind::Npc,
                    index: 1000 + index as u16,
                },
                ident: known_kind(&tables).npc_id,
                max_hit: 6,
                rate: 4,
                due_tick: u16::MAX,
            };
        }
        let assessment = assess(
            // Start outside the synthetic 64-tile tether so this remains
            // an entering-overflow probe, not an origin-escape admission.
            fx.route(&route(if estimated > 255 { 10 } else { 80 }, 120)),
            &context(&fx, &risks, &tables),
            value,
        );
        if estimated > 255 {
            assert_eq!(
                assessment.verdict,
                Verdict::Unknown(UnknownWhy::Overflow),
                "{case}"
            );
        } else {
            assert_eq!(assessment.plan.intervals.len(), estimated, "{case}");
            assert_eq!(assessment.volley, 6 * (live + estimated as u8), "{case}");
            assert_eq!(
                assessment.crossings[0].worst,
                24 * u16::from(live) + 18 * estimated as u16,
                "{case}: every live row and every spawn contributes"
            );
        }
    }
}

#[test]
fn u3_floor_staircase_and_mixed_rate_uncapped_damage() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(one_zone(&tables, 120, 1), WildernessRules::default());
    let route = route(80, 108);
    let path = fx.path(&route);
    let plan = corridor_plan(&fx, &tables, 1);
    let input = input(40, 40, 0, &tables);
    for (j, expected) in [
        (0, 18),
        (3, 18),
        (4, 24),
        (7, 24),
        (8, 30),
        (15, 30),
        (16, 24),
        (19, 24),
        (20, 18),
        (23, 18),
        (24, 12),
        (25, 12),
    ] {
        assert_eq!(
            estimated_floor(path, &plan, j + 1, &input, &tables, WalkAllow::default()).unwrap(),
            Some(expected),
            "j={j}"
        );
    }
    let mut mixed = plan;
    let original = mixed.intervals[0];
    mixed.intervals = [1, 4, 5, 8]
        .into_iter()
        .map(|rate| ZoneInterval { rate, ..original })
        .collect();
    mixed.crossings[0].intervals = (0, 4);
    // Midpoint distance=13, latency=2; independently sum 6*ceil(15/r).
    assert_eq!(
        candidate_cost(path, &mixed, 13, false).unwrap(),
        Some(6 * (15 + 4 + 3 + 2))
    );
}

/// An independent straight-line content simulation. No production cost,
/// line, food, clock or replay helper is used. The hand-worked ice lines are
/// the design's external oracle, and foods apply at delayed server phases.
fn simulate_ice(
    start_hp: i32,
    cap: i32,
    lobsters: u8,
    prefix: u16,
    shrimp: u8,
) -> (bool, i32, u16, Vec<i32>) {
    let mut hp = start_hp;
    let mut left = [lobsters, shrimp];
    let heals = [12, 3];
    let mut bites = 0;
    let mut due: Option<(i32, i32)> = None;
    let mut ready = 0;
    let mut clicks = Vec::new();
    let crossing_start = (i32::from(prefix) * 3 + 1) / 2;
    for t in 0..crossing_start + 39 {
        let j = if t >= crossing_start {
            ((t - crossing_start) * 2 / 3) as usize
        } else {
            usize::MAX
        };
        let floor = if j < 26 {
            [
                18, 18, 18, 18, 24, 24, 24, 24, 30, 30, 30, 30, 30, 30, 30, 30, 24, 24, 24, 24, 18,
                18, 18, 18, 12, 12,
            ][j]
        } else {
            0
        };
        if t == crossing_start && hp <= floor {
            return (false, hp, bites, clicks);
        }
        if j < 26 && (t - crossing_start) % 4 == 0 {
            hp -= 6;
        }
        if hp <= 0 || hp <= floor && j < 26 {
            return (false, hp, bites, clicks);
        }
        if let Some((at, heal)) = due {
            if at == t {
                hp = (hp + heal).min(cap);
                due = None;
            }
        }
        let line = if j < 26 {
            [
                30, 30, 36, 36, 36, 36, 36, 36, 36, 36, 36, 36, 36, 36, 36, 30, 30, 30, 30, 24, 24,
                24, 24, 18, 18, 13,
            ][j]
        } else {
            0
        };
        let smallest = (0..2).filter(|i| left[*i] > 0).min_by_key(|i| heals[*i]);
        let topup = t < crossing_start
            && crossing_start - t <= 30
            && smallest.is_some_and(|i| hp + heals[i] <= cap);
        // The two-tier rule by hand. The one attacker hits 6 every 4 ticks
        // from `crossing_start` for 39 ticks, so the ticks `t + 1..=t + 2`
        // (a bite's delay) hold at most one of its hits: the critical floor
        // is 6 + 1 while the attacker is in reach of the window, 1 outside.
        let attacker_in_window = t + 2 >= crossing_start && t + 1 < crossing_start + 39;
        let critical = if attacker_in_window { 6 + 1 } else { 1 };
        if due.is_none() && t >= ready && (topup || hp <= line) {
            let fitting = (0..2)
                .filter(|i| left[*i] > 0 && hp + heals[*i] <= cap)
                .max_by_key(|i| heals[*i]);
            // Above the critical floor only a food that fits is eaten; at or
            // below it the best fit is eaten even when it overheals.
            let choice = if hp > critical {
                fitting
            } else {
                fitting.or(smallest)
            };
            if let Some(food) = choice {
                left[food] -= 1;
                bites += 1;
                due = Some((t + 2, heals[food]));
                ready = t + 3;
                clicks.push(t);
            }
        }
    }
    (true, hp, bites, clicks)
}
#[test]
fn u4_u5_c6_independent_ice_replay_and_exact_food_counts() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(one_zone(&tables, 120, 1), WildernessRules::default());
    let route = route(80, 127);
    let path = fx.path(&route);
    let plan = corridor_plan(&fx, &tables, 20);
    // The replay eats as the real eater does: above its critical floor (one
    // hit of 6, plus 1, is 7) only a lobster that fits (`hp + 12 <= cap`) is
    // eaten, so no bite overheals. The route floor reaches 30. At cap 40 a
    // lobster fits only at HP 28 or below, under that floor, and the
    // critical floor (7) is far below it: no food count holds HP above 30,
    // so every cap-40 row refuses and `needed` is `None`. At cap 45 a
    // lobster fits at 33 or below, above the floor, so each bite lands
    // inside the band: 45 -> 39 -> 33 -> bite -> 45, and the counts are
    // the bites the crossing needs.
    // (hp, cap, lobsters, passes, hp after, least extra lobsters or None)
    for (hp, cap, food, pass, after, needed) in [
        (40, 40, 0, false, 22, None),
        (40, 40, 5, false, 28, None),
        (45, 45, 0, false, 21, Some(3)),
        (45, 45, 2, false, 21, Some(1)),
        (45, 45, 3, true, 21, None),
        (45, 45, 6, true, 21, None),
        (50, 50, 1, false, 26, Some(1)),
        (60, 60, 1, false, 24, Some(1)),
        (20, 40, 0, false, 14, None),
        (20, 40, 8, false, 26, None),
    ] {
        let input = input(hp, cap, food, &tables);
        let mut clicks = Vec::new();
        let actual = replay(
            path,
            &plan,
            &input,
            &tables,
            WalkAllow::default(),
            None,
            |tick, _, _, _, bite| {
                if bite.is_some() {
                    clicks.push(tick);
                }
            },
        )
        .unwrap();
        let independent = simulate_ice(i32::from(hp), i32::from(cap), food, 20, 0);
        assert_eq!(
            (actual.passed, actual.hp_after, actual.bites),
            (independent.0, independent.1, independent.2),
            "hp={hp},food={food}"
        );
        assert_eq!(clicks, independent.3, "hp={hp},food={food}");
        assert_eq!((actual.passed, actual.hp_after), (pass, after));
        if pass {
            assert_eq!(needed, None);
            continue;
        }
        let tried = needed.unwrap_or(12);
        for extra in 1..=tried {
            let fixed = replay(
                path,
                &plan,
                &input,
                &tables,
                WalkAllow::default(),
                Some((input.food_ids[0], extra)),
                |_, _, _, _, _| {},
            )
            .unwrap();
            assert_eq!(
                fixed.passed,
                needed == Some(extra),
                "least additional count, hp={hp},food={food},extra={extra}"
            );
        }
    }
}

#[test]
fn u4_prayer_credit_all_conditions_and_one_raw_volley() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(one_zone(&tables, 100, 1), WildernessRules::default());
    let risk = RiskTables::build(&tables);
    let route = route(88, 112);
    let cx = context(&fx, &risk, &tables);
    let mut good = input(90, 90, 0, &tables);
    good.prayer_base = 99;
    good.prayer = 99;
    let protected = assess(fx.route(&route), &cx, good);
    assert!(protected.crossings[0].protect_credited);
    assert_eq!(protected.hp_after, 90);
    for which in 0..5 {
        let mut changed = good;
        let mut allow = WalkAllow::default();
        match which {
            0 => allow.prayer = false,
            1 => changed.prayer_base = 1,
            2 => changed.prayer = 1,
            3 => changed.set_other_prayers_on(true),
            _ => changed.set_off_debt(true),
        }
        let c = Estimate { allow, ..cx };
        let actual = assess(fx.route(&route), &c, changed);
        assert!(!actual.crossings[0].protect_credited, "condition {which}");
    }
    let required = (fx.path(&route).ticks()
        - fx.path(&route)
            .point(protected.plan.crossings[0].env_first)
            .unwrap()
            .tick
        + 8)
        / 5
        + 1;
    good.prayer = (required - 1) as u8;
    good.doses_prayer = 20;
    assert!(
        !assess(fx.route(&route), &cx, good).crossings[0].protect_credited,
        "potions never substitute for a missing current point"
    );
}

#[test]
fn u4_u14_poison_through_safe_gap_and_no_crossing_exemption() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(one_zone(&tables, 120, 1), WildernessRules::default());
    let risk = RiskTables::build(&tables);
    let cx = context(&fx, &risk, &tables);
    let route = route(80, 145);
    let path = fx.path(&route);
    let plan = build_plan(
        path,
        fx.zones(),
        &risk,
        fx.wilderness(),
        &input(90, 90, 0, &tables),
    )
    .unwrap();
    let mut poisoned = input(90, 90, 0, &tables);
    poisoned.poison = PoisonState::Poisoned {
        per_tick: 1,
        last_mark: 0,
        hit_since_mark: false,
    };
    let mut ticks = Vec::new();
    replay(
        path,
        &plan,
        &poisoned,
        &tables,
        WalkAllow::default(),
        None,
        |tick, _, _, damage, _| {
            if damage > 0 && tick % 30 == 0 {
                ticks.push(tick);
            }
        },
    )
    .unwrap();
    assert!(ticks.contains(&0));
    assert!(ticks.contains(&30));
    assert!(ticks.contains(&90));
    let safe = self::route(10, 20);
    let mut unknown = poisoned;
    unknown.poison = PoisonState::Unknown { since: 0 };
    let safe_unknown = assert_assessment_equivalence(fx.route(&safe), &cx, unknown);
    assert_eq!(safe_unknown.verdict, Verdict::Survivable);
    let unknown_assessment = assert_assessment_equivalence(fx.route(&route), &cx, unknown);
    assert_eq!(unknown_assessment.verdict, Verdict::Survivable);
    assert!(matches!(
        unknown_assessment.poison_test,
        PoisonTest::PassesCharged { charged } if charged <= consts::DEATH_BOUND
    ));
    assert!(unknown_assessment
        .reason
        .contains("unknown poison charged bound"));
    let poisoned_assessment = assert_assessment_equivalence(fx.route(&safe), &cx, poisoned);
    assert_eq!(poisoned_assessment.input.poison, poisoned.poison);
}

#[test]
fn u4_u14_no_crossing_poison_refuses_lethal_bound() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(one_zone(&tables, 120, 1), WildernessRules::default());
    let risks = RiskTables::build(&tables);
    let cx = context(&fx, &risks, &tables);
    let safe = route(10, 30);
    let mut poisoned = input(10, 40, 0, &tables);
    poisoned.poison = PoisonState::Poisoned {
        per_tick: 11,
        last_mark: 0,
        hit_since_mark: false,
    };
    let assessment = assess(fx.route(&safe), &cx, poisoned);
    assert!(assessment.plan.crossings.is_empty());
    // An empty crossing list cannot turn a lethal poison bound into safety.
    assert_eq!(assessment.verdict, Verdict::Unsurvivable);
    assert_eq!(assessment.hp_after, poisoned.hp);
    assert!(assessment.bound > consts::DEATH_BOUND);
    assert_eq!(assessment.input.poison, poisoned.poison);
    assert!(assessment
        .supplies
        .contains(&SupplyNeed::Info(InfoNeed::Antipoison)));
    assert!(!assessment
        .supplies
        .iter()
        .any(|need| matches!(need, SupplyNeed::Food { .. })));
}

#[test]
fn u3_c4_origin_rows_and_pending_damage_survive_an_empty_plan_endpoint() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(one_zone(&tables, 120, 1), WildernessRules::default());
    let risks = RiskTables::build(&tables);
    let cx = context(&fx, &risks, &tables);
    let short = route(10, 10);
    let mut value = input(90, 90, 0, &tables);
    value.pos = tile(10);
    value.prayer = 99;
    value.prayer_base = 99;
    value.live_len = 1;
    value.live[0] = LiveRow {
        actor: crate::combat::ActorRef {
            kind: crate::combat::ActorKind::Npc,
            index: 7,
        },
        ident: known_kind(&tables).npc_id,
        max_hit: 6,
        rate: 4,
        due_tick: 4,
    };
    let assessment = assess(fx.route(&short), &cx, value);
    assert!(assessment.plan.crossings.is_empty());
    assert_eq!(
        (assessment.verdict, assessment.hp_after, assessment.volley),
        (Verdict::Survivable, 90, 6),
        "assessment retains HP input and reports origin volley",
    );
    let mut hits = Vec::new();
    replay(
        fx.path(&short),
        &assessment.plan,
        &value,
        &tables,
        WalkAllow::default(),
        None,
        |tick, _, _, damage, _| {
            if damage > 0 {
                hits.push((tick, damage));
            }
        },
    )
    .unwrap();
    assert_eq!(hits, [(0, 6), (4, 12), (8, 6), (12, 6)]);
    let mut low_hp = value;
    low_hp.hp = 20;
    low_hp.hp_max = 40;
    let low_hp_assessment = assess(fx.route(&short), &cx, low_hp);
    assert_eq!(low_hp_assessment.verdict, Verdict::Unsurvivable);
    assert_eq!(low_hp_assessment.hp_after, 20);
    assert!(low_hp_assessment.bound > consts::DEATH_BOUND);
}

fn edge(at: WorldTile, to: WorldTile, ticks: i32) -> TransportEdge {
    TransportEdge {
        kind: TransportKind::Ladder,
        at,
        to,
        takeoff: None,
        player_delta: None,
        loc_id: 1,
        option: 1,
        ticks,
        dir: None,
        open_loc_id: None,
        skill_req: vec![],
        item_req: vec![],
        consumed_req: vec![],
        item_returns: vec![],
        quest_req: vec![],
        varp_req: vec![],
        worn_req: vec![],
        worn_all_req: vec![],
        forbidden_held: Vec::new(),
        forbidden_worn: Vec::new(),
        members_req: false,
        wildy_cap: None,
        quest_gates: None,
    }
}

#[test]
fn r1_m2_mid_crossing_transport_only_credits_food_outside_the_hold() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(one_zone(&tables, 100, 6), WildernessRules::default());
    let risks = RiskTables::build(&tables);
    let walk = Route {
        legs: vec![
            Leg::Walk {
                tiles: (85..=98).map(tile).collect(),
            },
            Leg::Transport {
                edge: Box::new(edge(tile(98), tile(99), 9)),
            },
            Leg::Walk {
                tiles: (99..=125).map(tile).collect(),
            },
        ],
        dest: tile(125),
        ticks: 0.0,
    };
    let path = fx.path(&walk);
    let mut value = input(40, 40, 6, &tables);
    value.pos = tile(85);
    let cx = context(&fx, &risks, &tables);
    let assessment = assess(fx.route(&walk), &cx, value);
    let mut no_food = input(40, 40, 0, &tables);
    no_food.pos = tile(85);
    let no_food_assessment = assess(fx.route(&walk), &cx, no_food);
    let mut hold_bites = Vec::new();
    let mut hold_damage = 0;
    let baseline = replay(
        path,
        &assessment.plan,
        &value,
        &tables,
        WalkAllow::default(),
        None,
        |tick, _, _, damage, bite| {
            if (21..30).contains(&tick) {
                hold_damage += damage;
                if let Some(id) = bite {
                    hold_bites.push((tick, id));
                }
            }
        },
    )
    .unwrap();
    assert_eq!(hold_damage, 12, "hits still land during the delay");
    assert!(
        hold_bites.is_empty(),
        "server drops hold bites: {hold_bites:?}"
    );
    assert!(
        !baseline.passed,
        "the max-hit replay still fails despite the probabilistic no-food admission"
    );
    assert!(
        assessment.bound < no_food_assessment.bound,
        "ordinary bites outside the transport lock receive food credit"
    );
    assert_eq!(assessment.verdict, Verdict::Survivable);
}

#[test]
fn r1_m2_pending_heal_waits_until_the_transport_delay_ends() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(one_zone(&tables, 500, 1), WildernessRules::default());
    let risks = RiskTables::build(&tables);
    let walk = Route {
        legs: vec![
            Leg::Walk {
                tiles: vec![tile(80)],
            },
            Leg::Transport {
                edge: Box::new(edge(tile(80), tile(81), 9)),
            },
            Leg::Walk {
                tiles: vec![tile(81), tile(82)],
            },
        ],
        dest: tile(82),
        ticks: 0.0,
    };
    let path = fx.path(&walk);
    let mut value = input(10, 40, 2, &tables);
    value.poison = PoisonState::Poisoned {
        per_tick: 5,
        last_mark: 0,
        hit_since_mark: false,
    };
    let plan = build_plan(path, fx.zones(), &risks, fx.wilderness(), &value).unwrap();
    let mut trace = Vec::new();
    replay(
        path,
        &plan,
        &value,
        &tables,
        WalkAllow::default(),
        None,
        |tick, _, hp, _, bite| trace.push((tick, hp, bite)),
    )
    .unwrap();
    assert!(trace[0].2.is_some(), "click before the hold is available");
    for (tick, hp, bite) in trace.iter().filter(|(tick, ..)| (2..11).contains(tick)) {
        assert_eq!(*hp, 5, "pending heal cannot land during delay at {tick}");
        assert!(bite.is_none(), "input is locked at {tick}");
    }
    assert_eq!(
        trace[11].1, 17,
        "the pending heal lands once access returns"
    );
}
#[test]
fn u1_geometry_activation_carves_origin_envelope_transport_and_nine_crossings() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let kinds = vec![known_kind(&tables)];
    let wilderness = WildernessRules {
        zones: vec![WildernessZone {
            x1: 100,
            z1: 90,
            x2: 110,
            z2: 110,
            level1: 0,
            level2: 0,
            origin_z: 90,
        }],
        divisor: 8,
        offset: 1,
    };
    let mut zone = Zone::npc(tile(100), 2, ZoneClass::LevelRule, 114, 0);
    zone.wild = true;
    let carve = nav_planner::router::AvoidRect {
        min_x: 98,
        max_x: 99,
        min_z: 98,
        max_z: 102,
        level: Some(0),
    };
    let fx = Fixture::new(
        zone_table(vec![zone], kinds, vec![(0, carve)], vec![], &wilderness),
        wilderness,
    );
    let risk = RiskTables::build(&tables);
    let mut value = input(90, 90, 0, &tables);
    value.combat = Some(126);
    let route = route(90, 115);
    let shaped_assessment =
        assert_assessment_equivalence(fx.route(&route), &context(&fx, &risk, &tables), value);
    assert!(shaped_assessment.plan.complete);
    let path = fx.path(&route);
    let plan = build_plan(path, fx.zones(), &risk, fx.wilderness(), &value).unwrap();
    assert_eq!(
        plan.intervals[0].a, 10,
        "high combat acquires only on wild tile100, never carved98/99"
    );
    assert!(
        plan.intervals[0].b > 12,
        "deactivation outside acquisition does not drop pursuit"
    );
    assert!(plan.intervals[0].e < plan.intervals[0].a);
    let envelope_only = self::route(90, 97);
    assert!(build_plan(
        fx.path(&envelope_only),
        fx.zones(),
        &risk,
        fx.wilderness(),
        &value
    )
    .unwrap()
    .intervals
    .is_empty());
    let origin = self::route(100, 115);
    let plan = build_plan(fx.path(&origin), fx.zones(), &risk, fx.wilderness(), &value).unwrap();
    assert!(plan.complete);
    assert!(
        plan.crossings.is_empty(),
        "origin-to-exit is escape exposure"
    );
    assert!(plan.intervals.iter().any(|row| row.escaping()));
    let fx = Fixture::new(one_zone(&tables, 100, 1), WildernessRules::default());
    let r = RiskTables::build(&tables);
    let ladder = Route {
        legs: vec![
            Leg::Transport {
                edge: Box::new(edge(tile(50), tile(100), 7)),
            },
            Leg::Walk {
                tiles: vec![tile(100), tile(101)],
            },
        ],
        dest: tile(101),
        ticks: 8.0,
    };
    let assessed = assert_assessment_equivalence(
        fx.route(&ladder),
        &context(&fx, &r, &tables),
        input(90, 90, 0, &tables),
    );
    assert_eq!(assessed.verdict, Verdict::Unsurvivable);
    assert!(assessed.reason.contains("NoWayOut"));
    let taking_off = Route {
        legs: vec![
            Leg::Walk {
                tiles: vec![tile(100)],
            },
            Leg::Transport {
                edge: Box::new(edge(tile(100), tile(200), 7)),
            },
            Leg::Walk {
                tiles: vec![tile(200)],
            },
        ],
        dest: tile(200),
        ticks: 8.0,
    };
    assert_eq!(fx.path(&taking_off).point(0).unwrap().duration, 9);
    let fx = Fixture::new(
        zone_table(
            (0..9)
                .map(|i| Zone::npc(tile(100 + i * 40), 1, ZoneClass::Always, u16::MAX, 0))
                .collect(),
            vec![known_kind(&tables)],
            vec![],
            vec![],
            &WildernessRules::default(),
        ),
        WildernessRules::default(),
    );
    let risk = RiskTables::build(&tables);
    let route = self::route(80, 450);
    let mut value = input(99, 99, 0, &tables);
    value.prayer_base = 99;
    value.prayer = 255;
    let assessed =
        assert_assessment_equivalence(fx.route(&route), &context(&fx, &risk, &tables), value);
    assert_eq!(assessed.plan.crossings.len(), 9);
    assert_eq!(assessed.crossings.len(), 8);
    assert_eq!(assessed.more, 1);
}

#[test]
fn u1_u3_four_zone_crossing_keeps_distinct_ranges_rates_and_summed_hits() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let w = WildernessRules::default();
    let kinds = [
        "icewarrior",
        "zombie_armed",
        "giantspider2",
        "pirate_aggressive",
    ]
    .into_iter()
    .map(|config| {
        let npc = tables.selected().npc_by_config(config).unwrap();
        ZoneKind::new(config, config, npc.id, 1, false, false)
    })
    .collect();
    let fx = Fixture::new(
        zone_table(
            (0..4)
                .map(|i| Zone::npc(tile(100 + i), 1, ZoneClass::Always, u16::MAX, i as u16))
                .collect(),
            kinds,
            vec![],
            vec![],
            &w,
        ),
        w.clone(),
    );
    let mut risk = RiskTables::build(&tables);
    for (i, (hit, rate)) in [(2, 1), (3, 4), (4, 5), (5, 5)].into_iter().enumerate() {
        *risk.npc_mut(fx.table.kinds()[i].npc_id).unwrap() = KindRisk::new(
            hit,
            rate,
            6 + i as u8,
            1 + i as u8,
            Style::Melee,
            UnknownKind::Known,
            0,
            640,
            true,
            false,
            false,
            false,
        );
    }
    let walk = route(90, 115);
    let path = fx.path(&walk);
    let value = input(99, 99, 0, &tables);
    let plan = build_plan(path, fx.zones(), &risk, fx.wilderness(), &value).unwrap();
    assert_eq!(plan.crossings.len(), 1);
    assert_eq!(
        plan.crossings[0],
        CrossingGeom {
            first: 9,
            last: 22,
            env_first: 4,
            env_last: 22,
            intervals: (0, 4),
            retreat: 3,
            forward: 23,
            leg: 0
        }
    );
    let actual: Vec<_> = plan
        .intervals
        .iter()
        .map(|row| {
            (
                row.a,
                row.b,
                row.e,
                row.f,
                row.r,
                row.reach,
                row.rate,
                path.exposure_ticks(row.a, row.b).unwrap(),
            )
        })
        .collect();
    assert_eq!(
        actual,
        [
            (9, 16, 4, 16, 6, 1, 1, 12),
            (10, 18, 4, 18, 7, 2, 4, 14),
            (11, 20, 4, 20, 8, 3, 5, 15),
            (12, 22, 4, 22, 9, 4, 5, 17)
        ]
    );
    // Independent integer arithmetic: d=9, lag=2, then the pace-ahead
    // midpoint raises d to 10. No scene or single-way cap erases any row.
    assert_eq!(candidate_cost(path, &plan, 12, false).unwrap(), Some(58));
    assert_eq!(
        estimated_floor(path, &plan, 12, &value, &tables, WalkAllow::default()).unwrap(),
        Some(65)
    );
    let mut damage = 0;
    replay(
        path,
        &plan,
        &value,
        &tables,
        WalkAllow::default(),
        None,
        |_, _, _, hit, _| damage += hit,
    )
    .unwrap();
    assert_eq!(
        damage, 37,
        "replay stops at the crossing floor; the full own-rate bound remains 68"
    );
    let assessed =
        assert_assessment_equivalence(fx.route(&walk), &context(&fx, &risk, &tables), value);
    assert_eq!(
        (assessed.verdict, assessed.hp_after),
        (Verdict::Survivable, 99)
    );
    assert_eq!(
        (assessed.crossings[0].worst, assessed.crossings[0].volley),
        (68, 14)
    );
    assert!(!assessed.crossings[0].single);
}
#[test]
fn u5_witnesses_unknown_overflow_and_multi_burst() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(one_zone(&tables, 100, 1), WildernessRules::default());
    let risk = RiskTables::build(&tables);
    let w = WildernessRules::default();
    let cx = context(&fx, &risk, &tables);
    let route = route(88, 112);
    let missing = Estimate { zones: None, ..cx };
    let missing_result =
        assert_assessment_equivalence(fx.route(&route), &missing, input(40, 40, 0, &tables));
    assert_eq!(
        missing_result.verdict,
        Verdict::Unknown(UnknownWhy::NoZoneTable)
    );
    let mut bad = input(40, 40, 0, &tables);
    bad.set_unattributed(true);
    let bad_result = assert_assessment_equivalence(fx.route(&route), &cx, bad);
    assert_eq!(
        bad_result.verdict,
        Verdict::Unknown(UnknownWhy::AlreadyEngaged)
    );
    let huge = Route {
        legs: vec![Leg::Walk {
            tiles: vec![tile(100); 65537],
        }],
        dest: tile(100),
        ticks: 0.0,
    };
    assert_eq!(
        assert_assessment_equivalence(fx.route(&huge), &cx, input(40, 40, 0, &tables)).verdict,
        Verdict::Unknown(UnknownWhy::Overflow)
    );
    let burst = Fixture::new(
        zone_table(
            (0..8)
                .map(|i| Zone::npc(tile(97 + i), 1, ZoneClass::Always, u16::MAX, 0))
                .collect(),
            vec![known_kind(&tables)],
            vec![],
            vec![],
            &w,
        ),
        w.clone(),
    );
    let risk = RiskTables::build(&tables);
    let burst_assessment = assert_assessment_equivalence(
        burst.route(&route),
        &context(&burst, &risk, &tables),
        input(20, 40, 0, &tables),
    );
    assert_eq!(burst_assessment.verdict, Verdict::Unsurvivable);
    assert!(
        burst_assessment.reason.contains("max HP"),
        "{}",
        burst_assessment.reason
    );
    let overflow = Fixture::new(
        zone_table(
            (0..44)
                .map(|i| {
                    Zone::npc(
                        WorldTile {
                            x: 97 + i % 7,
                            z: 97 + i / 7,
                            level: 0,
                        },
                        6,
                        ZoneClass::Always,
                        u16::MAX,
                        0,
                    )
                })
                .collect(),
            vec![known_kind(&tables)],
            vec![],
            vec![],
            &w,
        ),
        w,
    );
    let risk = RiskTables::build(&tables);
    let display_overflow_assessment = assert_assessment_equivalence(
        overflow.route(&route),
        &context(&overflow, &risk, &tables),
        input(90, 90, 0, &tables),
    );
    assert_eq!(
        display_overflow_assessment.verdict,
        Verdict::Unsurvivable,
        "display saturation must not replace numeric death classification"
    );
    assert_eq!(display_overflow_assessment.crossings[0].volley, u8::MAX);
    assert_eq!(display_overflow_assessment.volley, u8::MAX);
    assert!(display_overflow_assessment.bound > consts::DEATH_BOUND);
}

#[test]
fn u9_assessment_allocation_and_cpu_measurement() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let start = std::time::Instant::now();
    let risks = RiskTables::build(&tables);
    eprintln!(
        "P1-C RiskTables warm-combat build {:?}, KindRisk={} RiskInput={} Poison={} ZoneInterval={} Crossing={} Assessment={} EventBuf={} Event={}",
        start.elapsed(),
        std::mem::size_of::<KindRisk>(),
        std::mem::size_of::<RiskInput>(),
        std::mem::size_of::<PoisonState>(),
        std::mem::size_of::<ZoneInterval>(),
        std::mem::size_of::<Crossing>(),
        std::mem::size_of::<RouteAssessment>(),
        std::mem::size_of::<odds::EventBuf>(),
        std::mem::size_of::<odds::Event>(),
    );

    let fx = Fixture::new(one_zone(&tables, 100, 1), WildernessRules::default());
    let cx = context(&fx, &risks, &tables);
    let wolf_fx = Fixture::new(wolf_zone(&tables, &[100], 1), WildernessRules::default());
    let wolf_cx = context(&wolf_fx, &risks, &tables);
    let wwm_rows = tables.selected().npc_names().unwrap().rows.iter();
    let mut wwm_npcs: Vec<_> = wwm_rows
        .filter(|npc| {
            matches!(
                npc.damagetype.as_deref(),
                Some(
                    "^damagetype_stab"
                        | "^stab_style"
                        | "^damagetype_slash"
                        | "^slash_style"
                        | "^damagetype_crush"
                        | "^crush_style"
                        | "^damagetype_ranged"
                        | "^ranged_style"
                        | "^damagetype_melee"
                )
            ) && KindRisk::from_npc(npc, &tables).attack_roll > 0
        })
        .collect();
    wwm_npcs.sort_unstable_by_key(|npc| npc.id);
    assert!(
        wwm_npcs.len() >= 20,
        "the selected table needs 20 distinct supported kinds"
    );
    let mut wwm_zones = Vec::with_capacity(20);
    let mut wwm_kinds = Vec::with_capacity(20);
    let mut wwm_ids = Vec::with_capacity(20);
    for (index, npc) in wwm_npcs.into_iter().take(20).enumerate() {
        let kind = u16::try_from(index).expect("20 kinds fit the zone-kind index");
        wwm_zones.push(Zone::npc(
            tile(100 + i32::try_from(index).expect("20 zones fit tile arithmetic")),
            1,
            ZoneClass::Always,
            u16::MAX,
            kind,
        ));
        wwm_kinds.push(ZoneKind::new(
            npc.id.to_string(),
            npc.config.as_str(),
            npc.id,
            1,
            false,
            false,
        ));
        wwm_ids.push(npc.id);
    }
    let wwm_fx = Fixture::new(
        zone_table(
            wwm_zones,
            wwm_kinds,
            vec![],
            vec![],
            &WildernessRules::default(),
        ),
        WildernessRules::default(),
    );
    let mut wwm_risks = RiskTables::build(&tables);
    for ident in &wwm_ids {
        let fact = *wwm_risks.npc(*ident).expect("selected NPC fact");
        // Extend each synthetic exposure, keeping the rate-4 cadence.
        *wwm_risks.npc_mut(*ident).expect("selected NPC fact") = KindRisk::new(
            6,
            4,
            11,
            1,
            Style::Melee,
            UnknownKind::Known,
            0,
            fact.attack_roll,
            true,
            false,
            false,
            false,
        );
    }
    let wwm_cx = context(&wwm_fx, &wwm_risks, &tables);
    let wwm_route = route(80, 140);
    let wwm_input = input(40, 40, 0, &tables);
    let wwm_plan = build_plan(
        wwm_fx.path(&wwm_route),
        wwm_fx.zones(),
        &wwm_risks,
        wwm_fx.wilderness(),
        &wwm_input,
    )
    .unwrap();
    assert_eq!(wwm_plan.intervals.len(), 20);
    let mut wwm_events = odds::EventBuf::new();
    let wwm_schedule = timeline::build_timeline(
        wwm_fx.path(&wwm_route),
        &wwm_plan,
        &wwm_input,
        &tables,
        &wwm_risks,
        timeline::PoisonCharge::None,
        &mut wwm_events,
    )
    .unwrap();
    assert!(
        wwm_schedule.attacks >= 100,
        "summed distinct-kind workload: {wwm_schedule:?}"
    );

    let stall_fx = Fixture::new(wolf_zone(&tables, &[100], 1), WildernessRules::default());
    let stall_cx = context(&stall_fx, &risks, &tables);
    let stall_route = Route {
        legs: vec![
            Leg::Walk {
                tiles: (80..=100).map(tile).collect(),
            },
            Leg::Transport {
                edge: Box::new(edge(tile(100), tile(101), 120)),
            },
            Leg::Walk {
                tiles: (101..=120).map(tile).collect(),
            },
        ],
        dest: tile(120),
        ticks: 0.0,
    };

    let wolf_27_route = route(90, 107);
    assert_eq!(
        RoutePath::new(wolf_fx.route(&wolf_27_route))
            .unwrap()
            .ticks(),
        27
    );

    let three_fx = Fixture::new(
        wolf_zone(&tables, &[200, 500, 800], 1),
        WildernessRules::default(),
    );
    let three_cx = context(&three_fx, &risks, &tables);
    let three_route = route(10, 1009);
    let three_input = input(90, 90, 0, &tables);
    assert_eq!(
        RoutePath::new(three_fx.route(&three_route))
            .unwrap()
            .ticks(),
        1500
    );
    let three_plan = build_plan(
        three_fx.path(&three_route),
        three_fx.zones(),
        &risks,
        three_fx.wilderness(),
        &three_input,
    )
    .unwrap();
    assert_eq!(three_plan.crossings.len(), 3);
    let mut poison_input = input(90, 90, 0, &tables);
    poison_input.poison = PoisonState::Unknown { since: 0 };
    let poison_fx = Fixture::new(wolf_zone(&tables, &[100], 1), WildernessRules::default());
    let poison_cx = context(&poison_fx, &risks, &tables);
    let poison_route = route(80, 124);

    let mut timings = Vec::with_capacity(100);
    let cases = [
        ("safe", &fx, &cx, route(10, 30), input(40, 40, 0, &tables)),
        (
            "crossing",
            &fx,
            &cx,
            route(88, 112),
            input(90, 90, 0, &tables),
        ),
        (
            "unsurvivable",
            &fx,
            &cx,
            route(88, 112),
            input(20, 40, 0, &tables),
        ),
        (
            "wolf_27",
            &wolf_fx,
            &wolf_cx,
            wolf_27_route,
            wolf_input(40, 40, &tables),
        ),
        ("wwm_summed", &wwm_fx, &wwm_cx, wwm_route, wwm_input),
        (
            "wolf_stall_120",
            &stall_fx,
            &stall_cx,
            stall_route,
            wolf_input(40, 40, &tables),
        ),
        (
            "route_1500_ticks_three_crossings",
            &three_fx,
            &three_cx,
            three_route,
            three_input,
        ),
        (
            "poison_two_bounds",
            &poison_fx,
            &poison_cx,
            poison_route,
            poison_input,
        ),
    ];
    for (name, fixture, context, route, input) in cases {
        let allocations = allocation_counter::measure(|| {
            let assessment = assess(fixture.route(&route), context, input);
            std::hint::black_box(assessment);
        });
        eprintln!(
            "P1-C {name}: allocations={}, bytes={}",
            allocations.count_total, allocations.bytes_total
        );
        assert!(allocations.count_total <= 6, "{name}: {allocations:?}");
        timings.clear();
        for _ in 0..100 {
            let start = std::time::Instant::now();
            std::hint::black_box(assess(fixture.route(&route), context, input));
            timings.push(start.elapsed().as_nanos());
        }
        timings.sort_unstable();
        eprintln!("P1-C {name}: p50={}ns p95={}ns", timings[50], timings[95]);
    }
}

#[test]
fn u1_shaped_and_ap_exposure_uses_local_ceiling_and_takeoff_hold() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let w = WildernessRules::default();
    let npc = known_kind(&tables);
    let fx = Fixture::new(
        zone_table(
            vec![Zone::shaped_npc(
                tile(100),
                1,
                1,
                ZoneClass::Always,
                u16::MAX,
                0,
                0,
            )],
            vec![npc],
            vec![],
            vec![0b010101010],
            &w,
        ),
        w.clone(),
    );
    let mut risk = RiskTables::build(&tables);
    let npc = fx.table.kinds()[0].npc_id;
    let fact = *risk.npc(npc).unwrap();
    *risk.npc_mut(npc).unwrap() = KindRisk::new(
        fact.max_hit,
        fact.rate,
        fact.r,
        fact.reach,
        fact.style,
        fact.unknown,
        fact.poison,
        fact.attack_roll,
        fact.shared_attack(),
        fact.forcemulti(),
        true,
        fact.hazard(),
    );
    let shaped = Route {
        legs: vec![Leg::Walk {
            tiles: vec![
                tile(98),
                tile(99),
                WorldTile {
                    x: 99,
                    z: 99,
                    level: 0,
                },
                WorldTile {
                    x: 100,
                    z: 99,
                    level: 0,
                },
                WorldTile {
                    x: 101,
                    z: 99,
                    level: 0,
                },
                tile(101),
                tile(102),
            ],
        }],
        dest: tile(102),
        ticks: 7.0,
    };
    let path = fx.path(&shaped);
    let plan = build_plan(
        path,
        fx.zones(),
        &risk,
        fx.wilderness(),
        &input(90, 90, 0, &tables),
    )
    .unwrap();
    let row = plan.intervals[0];
    assert_eq!((row.a, row.b, row.e, row.f), (1, 5, 1, 5));
    // Local ceil(5 * 1.5), not a subtraction of globally rounded tile times.
    assert_eq!(path.exposure_ticks(row.a, row.b).unwrap(), 8);
    let mut landed = Vec::new();
    replay(
        path,
        &plan,
        &input(90, 90, 0, &tables),
        &tables,
        WalkAllow::default(),
        None,
        |tick, _, _, damage, _| {
            if damage > 0 {
                landed.push(tick)
            }
        },
    )
    .unwrap();
    assert_eq!(landed, vec![2, 6, 10]); // 8 + AP's 3-tick tail, rate 4.
    let mut transport = edge(tile(101), tile(120), 11);
    transport.takeoff = Some(tile(101));
    let held = Route {
        legs: vec![
            Leg::Walk {
                tiles: vec![tile(99), tile(100), tile(101)],
            },
            Leg::Transport {
                edge: Box::new(transport),
            },
            Leg::Walk {
                tiles: vec![tile(120)],
            },
        ],
        dest: tile(120),
        ticks: 0.0,
    };
    assert_eq!(fx.path(&held).exposure_ticks(1, 2).unwrap(), 14);
}

#[test]
fn u4_mixed_food_topup_windows_exclusions_and_exact_threshold() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(one_zone(&tables, 120, 1), WildernessRules::default());
    let risks = RiskTables::build(&tables);
    let cx = context(&fx, &risks, &tables);
    let shrimp = tables.selected().item_by_alias("shrimp").unwrap().id;
    let lobster = tables.selected().item_by_alias("lobster").unwrap().id;
    let delayed = tables
        .selected()
        .item_by_alias("tbwt_cooked_karambwan")
        .unwrap()
        .id;
    let mut value = input(20, 40, 1, &tables);
    value.food_ids[1] = shrimp;
    value.food_counts[1] = 6;
    value.food_len = 2;
    let walk = route(100, 150);
    let path = fx.path(&walk);
    let plan = corridor_plan(&fx, &tables, 20);
    let mut bites = Vec::new();
    let actual = replay(
        path,
        &plan,
        &value,
        &tables,
        WalkAllow::default(),
        None,
        |tick, _, hp, _, bite| {
            if let Some(id) = bite {
                bites.push((tick, hp, id))
            }
        },
    )
    .unwrap();
    assert_eq!(bites[0], (0, 20, lobster));
    assert_eq!(bites[1], (3, 32, shrimp));
    assert_eq!(bites[2], (6, 35, shrimp));
    assert_eq!(bites[3], (33, 32, shrimp));
    assert!(bites.windows(2).all(|pair| pair[1].0 - pair[0].0 >= 3));
    let independent = simulate_ice(20, 40, 1, 20, 6);
    assert_eq!(
        (actual.passed, actual.hp_after, actual.bites),
        (independent.0, independent.1, independent.2)
    );
    assert_eq!(
        bites.iter().map(|(tick, _, _)| *tick).collect::<Vec<_>>(),
        independent.3
    );
    let false_allow = WalkAllow {
        food: false,
        ..WalkAllow::default()
    };
    assert_eq!(
        replay(
            path,
            &plan,
            &value,
            &tables,
            false_allow,
            None,
            |_, _, _, _, _| {}
        )
        .unwrap()
        .bites,
        0
    );
    value.food_ids = [delayed, -1, -1, -1, -1, -1];
    value.food_counts = [10, 0, 0, 0, 0, 0];
    value.set_more_food(true);
    value.food_len = 1;
    let assessed = assess(fx.route(&walk), &cx, value);
    assert_eq!(assessed.hp_after, value.hp);
    assert!(
        !assessed.reason.contains("karambwan"),
        "{}",
        assessed.reason
    );
    assert!(assessed
        .supplies
        .iter()
        .all(|need| !matches!(need, SupplyNeed::Food { .. })));
    assert_eq!(
        replay(
            path,
            &plan,
            &value,
            &tables,
            WalkAllow::default(),
            None,
            |_, _, _, _, _| {}
        )
        .unwrap()
        .bites,
        0
    );
    // Top-up is awake only within thirty walking ticks; no deficit-free top-up.
    let far_walk = route(100, 180);
    let far = fx.path(&far_walk);
    let far_plan = corridor_plan(&fx, &tables, 40);
    let mut first = None;
    replay(
        far,
        &far_plan,
        &input(20, 40, 10, &tables),
        &tables,
        WalkAllow::default(),
        None,
        |tick, i, _, _, bite| {
            if first.is_none() && bite.is_some() {
                first = Some((tick, i))
            }
        },
    )
    .unwrap();
    assert_eq!(first, Some((15, 10)));
    let short_walk = route(100, 150);
    let short = fx.path(&short_walk);
    let short_plan = corridor_plan(&fx, &tables, 2);
    let mut first = None;
    replay(
        short,
        &short_plan,
        &input(20, 40, 10, &tables),
        &tables,
        WalkAllow::default(),
        None,
        |tick, i, _, _, bite| {
            if first.is_none() && bite.is_some() {
                first = Some((tick, i))
            }
        },
    )
    .unwrap();
    assert_eq!(first, Some((0, 0)));
    let line = eat_line(
        path,
        &plan,
        31,
        &input(90, 90, 1, &tables),
        &tables,
        WalkAllow::default(),
    )
    .unwrap();
    assert_eq!(line, 36);
    let mut at_boundary = input(37, 90, 1, &tables);
    at_boundary.pos = tile(131);
    // Rebase the tested position to the origin, suppressing the pre-entry top-up.
    let mut boundary = corridor_plan(&fx, &tables, 20);
    boundary.intervals[0].a = 0;
    boundary.intervals[0].b = 25;
    boundary.intervals[0].e = 0;
    boundary.intervals[0].f = 25;
    boundary.crossings[0].first = 0;
    boundary.crossings[0].last = 25;
    boundary.crossings[0].env_first = 0;
    boundary.crossings[0].env_last = 25;
    boundary.crossings[0].retreat = CrossingGeom::NONE;
    boundary.crossings[0].forward = 26;
    let mut actual = Vec::new();
    replay(
        path,
        &boundary,
        &at_boundary,
        &tables,
        WalkAllow::default(),
        None,
        |tick, i, hp, _, bite| {
            if let Some(id) = bite {
                actual.push((tick, i, hp, id))
            }
        },
    )
    .unwrap();
    assert!(actual.iter().all(|(_, i, hp, _)| *hp
        <= eat_line(
            path,
            &boundary,
            *i,
            &at_boundary,
            &tables,
            WalkAllow::default()
        )
        .unwrap()));
}

#[test]
fn u5_b1_b3_live_classification_multi_and_input_limits() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(one_zone(&tables, 100, 1), WildernessRules::default());
    let risks = RiskTables::build(&tables);
    let cx = context(&fx, &risks, &tables);
    let walk = route(88, 112);
    let mut locked = input(90, 90, 0, &tables);
    locked.set_input_locked(true);
    assert_eq!(
        assess(fx.route(&walk), &cx, locked).verdict,
        Verdict::Unknown(UnknownWhy::InputLock)
    );
    let mut overflow = input(90, 90, 0, &tables);
    overflow.set_overflow(true);
    assert_eq!(
        assess(fx.route(&walk), &cx, overflow).verdict,
        Verdict::Unknown(UnknownWhy::Overflow)
    );
    let mut live = input(90, 90, 0, &tables);
    live.live_len = 1;
    live.live[0] = LiveRow {
        actor: crate::combat::ActorRef {
            kind: crate::combat::ActorKind::Npc,
            index: 7,
        },
        ident: tables.selected().npc_by_config("icewarrior").unwrap().id,
        max_hit: 6,
        rate: 4,
        due_tick: u16::MAX,
    };
    assert!(!matches!(
        assess(fx.route(&walk), &cx, live).verdict,
        Verdict::Unknown(_)
    ));
    live.live[0].ident = tables.selected().npc_by_config("poisonspider").unwrap().id;
    live.set_map_members(true);
    // Poison is a numeric fact, not an unsupported live-attacker class.
    assert!(!matches!(
        assess(fx.route(&walk), &cx, live).verdict,
        Verdict::Unknown(_)
    ));
    let path = fx.path(&walk);
    let ident = known_kind(&tables).npc_id;
    let weak = RoutePlan {
        complete: true,
        pack: Some(fx.pack()),
        intervals: vec![ZoneInterval::new(
            fx.bound(ZoneKey::Zone(0)),
            ident,
            tile(100),
            1,
            2,
            1,
            2,
            8,
            1,
            3,
            5,
            Style::Melee,
            None,
            false,
            false,
        )
        .unwrap()]
        .into_boxed_slice(),
        crossings: vec![CrossingGeom {
            first: 1,
            last: 2,
            env_first: 1,
            env_last: 2,
            intervals: (0, 1),
            retreat: 0,
            forward: 3,
            leg: 0,
        }]
        .into_boxed_slice(),
    };
    assert_eq!(
        replay(
            path,
            &weak,
            &input(10, 40, 0, &tables),
            &tables,
            WalkAllow::default(),
            None,
            |_, _, _, _, _| {}
        )
        .unwrap()
        .hp_after,
        7
    );
    let mut poisoned = input(10, 40, 0, &tables);
    poisoned.poison = PoisonState::Poisoned {
        per_tick: 6,
        last_mark: 0,
        hit_since_mark: false,
    };
    assert!(
        estimated_floor(path, &weak, 1, &poisoned, &tables, WalkAllow::default())
            .unwrap()
            .unwrap()
            >= 12
    );
    assert!(
        !replay(
            path,
            &weak,
            &poisoned,
            &tables,
            WalkAllow::default(),
            None,
            |_, _, _, _, _| {}
        )
        .unwrap()
        .passed
    );
    let multi = RoutePlan {
        complete: true,
        pack: Some(fx.pack()),
        // Four attackers of the one fixture zone; replay reads the rows'
        // physics, never their zone identity.
        intervals: (0..4)
            .map(|_| {
                ZoneInterval::new(
                    fx.bound(ZoneKey::Zone(0)),
                    ident,
                    tile(100),
                    1,
                    26,
                    1,
                    26,
                    8,
                    1,
                    6,
                    4,
                    Style::Melee,
                    None,
                    false,
                    false,
                )
                .unwrap()
            })
            .collect::<Vec<_>>()
            .into_boxed_slice(),
        crossings: vec![CrossingGeom {
            first: 1,
            last: 26,
            env_first: 1,
            env_last: 26,
            intervals: (0, 4),
            retreat: 0,
            forward: 27,
            leg: 0,
        }]
        .into_boxed_slice(),
    };
    let long = route(80, 120);
    let long = fx.path(&long);
    assert!(
        estimated_floor(
            long,
            &multi,
            13,
            &input(45, 45, 28, &tables),
            &tables,
            WalkAllow::default()
        )
        .unwrap()
        .unwrap()
            > 45
    );
    assert!(
        !replay(
            long,
            &multi,
            &input(45, 45, 28, &tables),
            &tables,
            WalkAllow::default(),
            None,
            |_, _, _, _, _| {}
        )
        .unwrap()
        .passed
    );
    let enormous = Route {
        legs: vec![
            Leg::Transport {
                edge: Box::new(edge(tile(50), tile(100), i32::MAX)),
            },
            Leg::Walk {
                tiles: vec![tile(100)],
            },
        ],
        dest: tile(100),
        ticks: 0.0,
    };
    let enormous_result =
        assert_assessment_equivalence(fx.route(&enormous), &cx, input(90, 90, 0, &tables));
    assert_eq!(
        enormous_result.verdict,
        Verdict::Unknown(UnknownWhy::Overflow)
    );
}

#[test]
fn u9_cold_shared_tables_and_kind_build_measurement() {
    if !api::test_support::game_data_available() {
        return;
    }
    let start = std::time::Instant::now();
    let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
    let selected_elapsed = start.elapsed();
    let start = std::time::Instant::now();
    let combat = CombatTables::build(selected).unwrap();
    let combat_elapsed = start.elapsed();
    let kinds: Vec<_> = combat
        .selected()
        .npc_names()
        .unwrap()
        .rows
        .iter()
        .filter(|npc| npc.ops.iter().any(|op| op.eq_ignore_ascii_case("attack")))
        .take(250)
        .map(|npc| {
            ZoneKind::new(
                npc.config.as_str(),
                npc.config.as_str(),
                npc.id,
                1,
                false,
                false,
            )
        })
        .collect();
    let fx = Fixture::new(
        zone_table(
            (0..kinds.len())
                .map(|i| {
                    Zone::npc(
                        WorldTile {
                            x: 100 + (i % 20) as i32 * 20,
                            z: 100 + (i / 20) as i32 * 20,
                            level: 0,
                        },
                        1,
                        ZoneClass::Always,
                        u16::MAX,
                        i as u16,
                    )
                })
                .collect(),
            kinds,
            vec![],
            vec![],
            &WildernessRules::default(),
        ),
        WildernessRules::default(),
    );
    let start = std::time::Instant::now();
    let mut payload = None;
    let allocations = allocation_counter::measure(|| payload = Some(RiskTables::build(&combat)));
    let elapsed = start.elapsed();
    eprintln!("S2a first build selected={selected_elapsed:?} combat={combat_elapsed:?} risk={elapsed:?}; RiskTables allocations={} payload={}B retained={}B; npcs={} zoned kinds={}",
        allocations.count_total,allocations.bytes_total,allocations.bytes_current,combat.selected().npc_names().unwrap().rows.len(),fx.table.kinds().len());
    let payload = payload.unwrap();
    assert!(facts::build_count_for_test() > 0);
    for kind in fx.table.kinds() {
        assert!(payload.npc(kind.npc_id).is_some(), "{}", kind.id);
    }
}

#[test]
#[ignore = "isolated cold construction-count probe; run explicitly"]
fn u9_risk_assessment_reuses_one_immutable_table() {
    assert_eq!(facts::build_count_for_test(), 0);
    let tables = tables();
    let fx = Fixture::new(one_zone(&tables, 100, 1), WildernessRules::default());
    let risk = RiskTables::build(&tables);
    assert_eq!(facts::build_count_for_test(), 1);
    assess(
        fx.route(&route(88, 112)),
        &context(&fx, &risk, &tables),
        input(90, 90, 0, &tables),
    );
    assert_eq!(
        facts::build_count_for_test(),
        1,
        "assessment must reuse the immutable table"
    );
}

#[test]
fn assessment_does_not_credit_food_when_the_guard_cannot_eat() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(one_zone(&tables, 100, 1), WildernessRules::default());
    let risk = RiskTables::build(&tables);
    let walk = route(88, 112);
    let mut cx = context(&fx, &risk, &tables);
    cx.allow.food = false;
    let mut no_food = input(40, 40, 0, &tables);
    no_food.pos = tile(88);
    let mut carried_food = input(40, 40, 5, &tables);
    carried_food.pos = no_food.pos;

    let without = assert_assessment_equivalence(fx.route(&walk), &cx, no_food);
    let with = assess(fx.route(&walk), &cx, carried_food);
    assert_eq!(without.verdict, with.verdict);
    assert_eq!(without.bound, with.bound);
    assert_eq!(without.hp_after, 40);
    assert_eq!(with.hp_after, 40);
    assert!(without
        .supplies
        .iter()
        .chain(with.supplies.iter())
        .all(|need| !matches!(need, SupplyNeed::Food { .. })));
}

#[test]
fn assessment_crossing_passes_with_computed_carried_food() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(one_zone(&tables, 100, 6), WildernessRules::default());
    let risks = RiskTables::build(&tables);
    let walk = route(85, 125);
    let mut bare = input(20, 40, 0, &tables);
    bare.pos = tile(85);
    let cx = context(&fx, &risks, &tables);
    let without = assess(fx.route(&walk), &cx, bare);
    assert_eq!(without.verdict, Verdict::Unsurvivable, "{}", without.reason);
    let ident = known_kind(&tables).npc_id;
    let exposure = SupplyExposure {
        ident,
        kind: *risks.npc(ident).unwrap(),
        ticks: 70,
    };
    let heal = tables.food(bare.food_ids[0]).unwrap().heal as u8;
    let count = (1..=28)
        .find(|&count| {
            supply_bound(
                &[exposure],
                &bare,
                &tables,
                Food {
                    item: bare.food_ids[0],
                    heal,
                    count,
                },
            )
            .unwrap()
            .admits(consts::DEATH_BOUND)
        })
        .expect("ordinary content food can cover this exposure");
    let mut carried = bare;
    carried.food_counts[0] = count;
    let with = assert_assessment_equivalence(fx.route(&walk), &cx, carried);
    assert_eq!(with.verdict, Verdict::Survivable, "{}", with.reason);
    assert!(with.bound < consts::DEATH_BOUND);
    assert!(without.bound > consts::DEATH_BOUND);
}

#[test]
fn assessment_content_lethal_opening_is_refused_even_with_food() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(one_zone(&tables, 100, 6), WildernessRules::default());
    let risks = RiskTables::build(&tables);
    let walk = route(85, 125);
    let mut carried = input(1, 40, 28, &tables);
    carried.pos = tile(85);
    let result = assess(fx.route(&walk), &context(&fx, &risks, &tables), carried);
    assert_eq!(result.verdict, Verdict::Unsurvivable, "{}", result.reason);
    assert!(result.bound > consts::DEATH_BOUND);
}

#[test]
fn u5_origin_volley_and_raw_pending_launch_are_not_prayer_credited() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(one_zone(&tables, 100, 1), WildernessRules::default());
    let risk = RiskTables::build(&tables);
    let cx = context(&fx, &risk, &tables);
    let walk = route(88, 112);
    let mut value = input(90, 90, 0, &tables);
    value.prayer = 99;
    value.prayer_base = 99;
    value.live_len = 1;
    value.live[0] = LiveRow {
        actor: crate::combat::ActorRef {
            kind: crate::combat::ActorKind::Npc,
            index: 7,
        },
        ident: known_kind(&tables).npc_id,
        max_hit: 6,
        rate: 4,
        due_tick: 2,
    };
    let assessed = assess(fx.route(&walk), &cx, value);
    assert!(assessed.crossings[0].protect_credited);
    assert_eq!(assessed.crossings[0].volley, 12);
    assert_eq!(assessed.volley, 12);
    let path = fx.path(&walk);
    let mut damage_at_due = None;
    replay(
        path,
        &assessed.plan,
        &value,
        &tables,
        WalkAllow::default(),
        None,
        |tick, _, _, damage, _| {
            if tick == 2 {
                damage_at_due = Some(damage)
            }
        },
    )
    .unwrap();
    assert_eq!(
        damage_at_due,
        Some(6),
        "already-launched raw damage survives admission credit"
    );
}

#[test]
fn u1_ap_single_tile_at_an_odd_route_index_keeps_the_final_flight() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let w = WildernessRules::default();
    let mut kind = known_kind(&tables);
    kind.ap = true;
    let fx = Fixture::new(
        zone_table(
            vec![Zone::shaped_npc(
                tile(100),
                1,
                1,
                ZoneClass::Always,
                u16::MAX,
                0,
                0,
            )],
            vec![kind],
            vec![],
            vec![1 << 3],
            &w,
        ),
        w.clone(),
    );
    let mut risk = RiskTables::build(&tables);
    let npc = fx.table.kinds()[0].npc_id;
    let fact = *risk.npc(npc).unwrap();
    assert!(!fact.ap(), "selected NPC facts override the zone ap hint");
    *risk.npc_mut(npc).unwrap() = KindRisk::new(
        fact.max_hit,
        fact.rate,
        fact.r,
        fact.reach,
        fact.style,
        fact.unknown,
        fact.poison,
        fact.attack_roll,
        fact.shared_attack(),
        fact.forcemulti(),
        true,
        fact.hazard(),
    );
    let walk = Route {
        legs: vec![Leg::Walk {
            tiles: vec![tile(98), tile(99), tile(98), tile(97), tile(96)],
        }],
        dest: tile(96),
        ticks: 0.0,
    };
    let path = fx.path(&walk);
    let plan = build_plan(
        path,
        fx.zones(),
        &risk,
        fx.wilderness(),
        &input(90, 90, 0, &tables),
    )
    .unwrap();
    assert_eq!((plan.intervals[0].a, plan.intervals[0].b), (1, 1));
    let mut hits = Vec::new();
    replay(
        path,
        &plan,
        &input(90, 90, 0, &tables),
        &tables,
        WalkAllow::default(),
        None,
        |tick, _, _, damage, _| {
            if damage > 0 {
                hits.push(tick)
            }
        },
    )
    .unwrap();
    assert_eq!(hits, vec![2, 6]);
}

#[test]
fn u1_admission_does_not_credit_a_teleport_as_an_on_foot_exit() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(one_zone(&tables, 100, 1), WildernessRules::default());
    let risk = RiskTables::build(&tables);
    let mut teleport = edge(tile(100), tile(200), 5);
    teleport.kind = TransportKind::Teleport;
    let walk = Route {
        legs: vec![
            Leg::Walk {
                tiles: vec![tile(80)],
            },
            // Enter by transport, so neither a same-leg retreat nor the
            // following teleport can supply an on-foot exit.
            Leg::Transport {
                edge: Box::new(edge(tile(80), tile(100), 5)),
            },
            Leg::Transport {
                edge: Box::new(teleport),
            },
            Leg::Walk {
                tiles: vec![tile(200)],
            },
        ],
        dest: tile(200),
        ticks: 0.0,
    };
    let result = assess(
        fx.route(&walk),
        &context(&fx, &risk, &tables),
        input(90, 90, 0, &tables),
    );
    assert_eq!(
        result.plan.crossings.len(),
        1,
        "this probe enters before teleporting"
    );
    assert_eq!(result.verdict, Verdict::Unsurvivable);
    assert!(result.reason.contains("NoWayOut"));
}

#[test]
fn u1_transport_input_hold_boundaries_cover_attached_and_standalone_legs() {
    let fx = Fixture::empty();
    for (legs, first, start, end) in [
        (
            vec![
                Leg::Walk {
                    tiles: vec![tile(80)],
                },
                Leg::Transport {
                    edge: Box::new(edge(tile(80), tile(81), 9)),
                },
                Leg::Walk {
                    tiles: vec![tile(81)],
                },
            ],
            0,
            2,
            11,
        ),
        (
            vec![
                Leg::Transport {
                    edge: Box::new(edge(tile(80), tile(81), 9)),
                },
                Leg::Walk {
                    tiles: vec![tile(81)],
                },
            ],
            0,
            0,
            9,
        ),
    ] {
        let route = Route {
            legs,
            dest: tile(81),
            ticks: 0.0,
        };
        let point = fx.path(&route).point(first).unwrap();
        assert!(!point.input_held(start - 1));
        assert!(point.input_held(start));
        assert!(point.input_held(end - 1));
        assert!(!point.input_held(end));
    }
    let walk = route(80, 81);
    assert!(!fx.path(&walk).point(0).unwrap().input_held(0));
}

/// S2b R3 M-A: an escape starts only from an engaged origin (inside A_z and
/// active). A fringe origin inside E_z but outside A_z that walks into A_z
/// enters the zone and is a crossing.
#[test]
fn r3_fringe_origin_entering_the_acquisition_set_is_a_crossing() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(one_zone(&tables, 100, 0), WildernessRules::default());
    let risk = RiskTables::build(&tables);
    let r = i32::from(risk.npc(known_kind(&tables).npc_id).unwrap().r);
    assert!(r > 0, "the envelope must be wider than the radius-0 rect");
    let value = input(99, 99, 0, &tables);
    let plan_from = |first: i32| {
        let walk = route(first, 100 + r + 5);
        build_plan(fx.path(&walk), fx.zones(), &risk, fx.wilderness(), &value).unwrap()
    };
    let fringe = plan_from(100 - r);
    assert_eq!(fringe.intervals.len(), 1);
    assert_eq!(i32::from(fringe.intervals[0].a), r, "acquired at the spawn");
    assert_eq!(fringe.intervals[0].e, 0, "the origin is exposed");
    assert!(!fringe.intervals[0].escaping());
    assert_eq!(fringe.crossings.len(), 1, "walking into A_z is entry");
    let engaged = plan_from(100);
    assert_eq!(engaged.intervals.len(), 1);
    assert!(engaged.intervals[0].escaping());
    assert!(engaged.crossings.is_empty(), "leaving A_z is escape");
}

/// S2b R3 N1 (reviewer probe `partition_point_skips_a_non_escaping_origin_row`):
/// an engaged origin outside its own envelope (rect wider than spawn ± R)
/// would be a non-escaping `a = 0` row and break the escaping-prefix
/// partition. `ZoneInterval::new` rejects `a = 0, e > 0`, so the plan fails
/// closed as `Unknown(Overflow)`, never as a misfiled escape or crossing.
#[test]
fn r3_engaged_origin_outside_its_envelope_fails_closed() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let r = i32::from(
        RiskTables::build(&tables)
            .npc(known_kind(&tables).npc_id)
            .unwrap()
            .r,
    );
    let at = |x: i32, z: i32| WorldTile { x, z, level: 0 };
    let origin = at(300, 300);
    // P's rect (radius 2R) covers the origin; its envelope ends at z = 299.
    let wide = Zone::npc(
        at(300, 299 - r),
        u8::try_from(2 * r).unwrap(),
        ZoneClass::Always,
        u16::MAX,
        0,
    );
    let local = Zone::npc(origin, 0, ZoneClass::Always, u16::MAX, 0);
    let fx = Fixture::new(
        zone_table(
            vec![wide, local],
            vec![known_kind(&tables)],
            vec![],
            vec![],
            &WildernessRules::default(),
        ),
        WildernessRules::default(),
    );
    let risk = RiskTables::build(&tables);
    let mut tiles = vec![origin, at(300, 299), origin];
    tiles.extend((301..=300 + r + 3).map(|x| at(x, 300)));
    let walk = Route {
        dest: *tiles.last().unwrap(),
        legs: vec![Leg::Walk { tiles }],
        ticks: 10.0,
    };
    let mut value = input(99, 99, 0, &tables);
    value.pos = origin;
    assert_eq!(
        build_plan(fx.path(&walk), fx.zones(), &risk, fx.wilderness(), &value).unwrap_err(),
        UnknownWhy::Overflow
    );
    let assessment = assess(fx.route(&walk), &context(&fx, &risk, &tables), value);
    assert_eq!(assessment.verdict, Verdict::Unknown(UnknownWhy::Overflow));
    assert!(!assessment.plan.complete);
}

/// A complete but lethal crossing cannot mask a separate geometry failure.
#[test]
fn r3_incomplete_plan_stays_unknown() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let risk = RiskTables::build(&tables);
    // Enter the wide zone's envelope after starting inside its acquisition
    // rectangle. This makes e > a rather than omitting that zone entirely.
    let mut tiles = vec![tile(80), WorldTile { z: 99, ..tile(80) }, tile(80)];
    tiles.extend((81..=170).map(tile));
    let walk = Route {
        dest: tile(170),
        legs: vec![Leg::Walk { tiles }],
        ticks: 92.0,
    };
    let mut value = input(99, 99, 0, &tables);
    value.pos = tile(80);
    let make_dangerous_zones = || {
        (100..=140)
            .map(|x| Zone::npc(tile(x), 0, ZoneClass::Always, u16::MAX, 0))
            .collect::<Vec<_>>()
    };

    let valid_fx = Fixture::new(
        zone_table(
            make_dangerous_zones(),
            vec![known_kind(&tables)],
            vec![],
            vec![],
            &WildernessRules::default(),
        ),
        WildernessRules::default(),
    );
    let valid_plan = build_plan(
        valid_fx.path(&walk),
        valid_fx.zones(),
        &risk,
        valid_fx.wilderness(),
        &value,
    )
    .unwrap();
    assert!(valid_plan.complete);
    assert!(!valid_plan.crossings.is_empty());
    let valid_assessment = assert_assessment_equivalence(
        valid_fx.route(&walk),
        &context(&valid_fx, &risk, &tables),
        value,
    );
    assert_eq!(valid_assessment.verdict, Verdict::Unsurvivable);
    assert!(valid_assessment.bound > consts::DEATH_BOUND);

    let radius = i32::from(risk.npc(known_kind(&tables).npc_id).unwrap().r);
    assert!(radius > 0);
    let origin = WorldTile {
        x: 80,
        z: 100,
        level: 0,
    };
    let mut malformed_zones = make_dangerous_zones();
    malformed_zones.push(Zone::npc(
        WorldTile {
            x: origin.x,
            z: 99 - radius,
            level: 0,
        },
        u8::try_from(2 * radius).unwrap(),
        ZoneClass::Always,
        u16::MAX,
        0,
    ));
    let malformed_fx = Fixture::new(
        zone_table(
            malformed_zones,
            vec![known_kind(&tables)],
            vec![],
            vec![],
            &WildernessRules::default(),
        ),
        WildernessRules::default(),
    );
    assert_eq!(
        build_plan(
            malformed_fx.path(&walk),
            malformed_fx.zones(),
            &risk,
            malformed_fx.wilderness(),
            &value,
        )
        .unwrap_err(),
        UnknownWhy::Overflow
    );
    let assessment = assert_assessment_equivalence(
        malformed_fx.route(&walk),
        &context(&malformed_fx, &risk, &tables),
        value,
    );
    assert_eq!(assessment.verdict, Verdict::Unknown(UnknownWhy::Overflow));
    assert!(!assessment.plan.complete);
    assert!(assessment.plan.crossings.is_empty());
}

/// T5.1: routes, plans and explicit grants retain their pack identity.
#[test]
fn t5_1_assessment_refuses_another_pack() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(one_zone(&tables, 100, 1), WildernessRules::default());
    let other = Fixture::new(one_zone(&tables, 100, 1), WildernessRules::default());
    assert_ne!(fx.pack(), other.pack(), "two worlds, two identities");
    let risk = RiskTables::build(&tables);
    let walk = route(88, 112);
    let value = input(90, 90, 0, &tables);

    // The route view of another pack cannot build this pack's plan.
    assert_eq!(
        build_plan(
            other.path(&walk),
            fx.zones(),
            &risk,
            fx.wilderness(),
            &value
        )
        .unwrap_err(),
        UnknownWhy::NavIdentity
    );
    let foreign = assess(other.route(&walk), &context(&fx, &risk, &tables), value);
    assert_eq!(foreign.verdict, Verdict::Unknown(UnknownWhy::NavIdentity));
    assert!(!foreign.plan.complete);
    assert!(foreign.reason.contains("NavIdentity"));

    // A plan built on this pack is judged only against this pack.
    let assessment = assess(fx.route(&walk), &context(&fx, &risk, &tables), value);
    assert!(assessment.plan.complete);
    assert_eq!(assessment.plan.pack, Some(fx.pack()));
    assert_eq!(assessment.plan.intervals.len(), 1);
    assert_eq!(assessment.plan.intervals[0].zone.pack(), fx.pack());
    assert_eq!(
        fx.zones()
            .kind(assessment.plan.intervals[0].zone)
            .unwrap()
            .npc_id(),
        Some(fx.table.kinds()[0].npc_id)
    );
    assert_eq!(
        other.zones().kind(assessment.plan.intervals[0].zone).err(),
        Some(nav_planner::contract::ContractError::PackMismatch)
    );
    assert_eq!(
        assessment.plan.intervals[0].key(fx.zones()),
        Ok(ZoneKey::Zone(0))
    );
    assert_eq!(
        assessment.plan.intervals[0].key(other.zones()),
        Err(UnknownWhy::NavIdentity)
    );
}
fn yielding_checkpoint(
    calls: Arc<AtomicUsize>,
    drops: Arc<AtomicUsize>,
) -> impl FnMut() -> YieldOnce {
    move || {
        calls.fetch_add(1, Ordering::Relaxed);
        YieldOnce {
            yielded: false,
            probe: Some(DropProbe(Arc::clone(&drops))),
        }
    }
}

#[test]
fn t5w_assessment_yields_and_drops_geometry_and_timeline_state() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let risk = RiskTables::build(&tables);
    let walk = route(80, 139);
    let fx = Fixture::new(one_zone(&tables, 100, 1), WildernessRules::default());
    let estimate = context(&fx, &risk, &tables);
    let value = input(99, 99, 0, &tables);
    let calls = Arc::new(AtomicUsize::new(0));
    let drops = Arc::new(AtomicUsize::new(0));
    let mut checkpoint = yielding_checkpoint(Arc::clone(&calls), Arc::clone(&drops));
    let route_view = fx.route(&walk);
    let mut future = Box::pin(assess_cooperative(
        route_view,
        &estimate,
        value,
        &mut checkpoint,
    ));
    let mut task_context = Context::from_waker(Waker::noop());

    assert!(future.as_mut().poll(&mut task_context).is_pending());
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(drops.load(Ordering::Relaxed), 0);
    assert!(future.as_mut().poll(&mut task_context).is_pending());
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    drop(future);
    assert_eq!(
        calls.load(Ordering::Relaxed),
        2,
        "drop schedules no more work"
    );
    assert_eq!(
        drops.load(Ordering::Relaxed),
        2,
        "suspended state is released"
    );

    let fx = Fixture::empty();
    let walk = route(90, 119);
    let mut estimate = context(&fx, &risk, &tables);
    estimate.allow = WalkAllow {
        prayer: false,
        food: false,
        escape: false,
    };
    let route_view = fx.route(&walk);
    let mut clear = input(99, 99, 0, &tables);
    clear.food_len = 0;
    let baseline_calls = Arc::new(AtomicUsize::new(0));
    let mut immediate = {
        let baseline_calls = Arc::clone(&baseline_calls);
        move || {
            baseline_calls.fetch_add(1, Ordering::Relaxed);
            std::future::ready(())
        }
    };
    let _ = poll_ready(assess_cooperative(
        route_view,
        &estimate,
        clear,
        &mut immediate,
    ));
    let clear_baseline_units = baseline_calls.load(Ordering::Relaxed);

    let mut poisoned = clear;
    poisoned.poison = PoisonState::Poisoned {
        per_tick: 1,
        last_mark: 0,
        hit_since_mark: false,
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let drops = Arc::new(AtomicUsize::new(0));
    let mut checkpoint = yielding_checkpoint(Arc::clone(&calls), Arc::clone(&drops));
    let mut future = Box::pin(assess_cooperative(
        route_view,
        &estimate,
        poisoned,
        &mut checkpoint,
    ));
    let mut task_context = Context::from_waker(Waker::noop());
    // A clear and a poisoned empty-plan case both have one timeline-bound pass.
    // This baseline includes the final post-boundary checkpoint.
    for _ in 0..clear_baseline_units {
        assert!(future.as_mut().poll(&mut task_context).is_pending());
    }
    assert_eq!(calls.load(Ordering::Relaxed), clear_baseline_units);
    drop(future);
    assert_eq!(
        calls.load(Ordering::Relaxed),
        clear_baseline_units,
        "cancelled assessment cannot continue"
    );
    assert_eq!(
        drops.load(Ordering::Relaxed),
        clear_baseline_units,
        "geometry/timeline checkpoint futures are dropped"
    );
}

#[test]
fn t5w_heap_bound_covers_one_assessment_without_projection() {
    let bounds = assessment_heap_bounds().expect("risk heap bound is representable");
    assert_eq!(
        bounds.peak_bytes,
        bounds.retained_bytes + supplies::SCRATCH_HEAP_BYTES
    );
    assert_eq!(admission_peak_heap_bytes(), Some(bounds.peak_bytes));
}

// ---- Single-way combat (content `npc_combat.rs2:372-389`) ----

fn knight_zones(tables: &CombatTables, spawns: &[i32]) -> ZoneTable {
    let npc = tables
        .selected()
        .npc_by_config("aggressive_black_knight")
        .unwrap();
    zone_table(
        spawns
            .iter()
            .map(|spawn| Zone::npc(tile(*spawn), 5, ZoneClass::Always, u16::MAX, 0))
            .collect(),
        vec![ZoneKind::new(
            "knight",
            "Black Knight",
            npc.id,
            33,
            false,
            false,
        )],
        vec![],
        vec![],
        &WildernessRules::default(),
    )
}

/// A Base40 account: 40 hitpoints and 40 defence, no armour bonus. It never
/// hit and has no cannon, so the single-way precondition holds
/// (`RiskInput::own_damage_clear`).
fn base40_input(tables: &CombatTables) -> RiskInput {
    let mut value = input(40, 40, 0, tables);
    value.defence = 40;
    value.set_own_damage_clear(true);
    value
}

const KNIGHT_SPAWNS: [i32; 7] = [92, 95, 98, 100, 102, 104, 106];

/// A cell far from the route: the pack carries a multiway table, the route
/// is not in it.
fn far_multiway() -> [WorldTile; 1] {
    [WorldTile {
        x: 4000,
        z: 4000,
        level: 0,
    }]
}

fn assess_knights(fx: &Fixture, tables: &CombatTables, input: RiskInput) -> Arc<RouteAssessment> {
    let risk = RiskTables::build(tables);
    let walk = route(90, 108);
    let mut cx = context(fx, &risk, tables);
    cx.permitted = true;
    assess(fx.route(&walk), &cx, input)
}

#[test]
fn single_way_delayed_attack_masks_keep_the_earliest_exposure() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::with_multiway(
        knight_zones(&tables, &[100, 102]),
        WildernessRules::default(),
        &far_multiway(),
    );
    let risks = RiskTables::build(&tables);
    let ident = tables
        .selected()
        .npc_by_config("aggressive_black_knight")
        .unwrap()
        .id;
    let kind = risks.npc(ident).unwrap();
    let delayed = |index, a, e| ZoneInterval {
        e,
        ..schedule_interval(&fx, index, ident, 100, a..=18, kind.max_hit, kind.rate)
    };
    let walk = route(90, 108);
    let value = base40_input(&tables);
    // Acquisition is ordered, but the second NPC can attack first.
    for rows in [
        vec![delayed(0, 1, 10)],
        vec![delayed(0, 1, 10), delayed(1, 2, 4)],
    ] {
        let expected_first = if rows.len() == 1 { 10 } else { 4 };
        let plan = schedule_plan(&fx, rows);
        let mut events = odds::EventBuf::new();
        let summary = timeline::build_single_way_timeline(
            timeline::TimelineInputs::new(
                fx.path(&walk),
                &plan,
                &value,
                &tables,
                &risks,
                fx.multiway(),
            ),
            timeline::PoisonCharge::None,
            &mut events,
        )
        .unwrap();
        assert!(summary.attacks > 0);
        assert_eq!(
            events.events()[0].tick,
            fx.path(&walk).point(expected_first).unwrap().tick as u16
        );
        assert!(events
            .events()
            .iter()
            .all(|event| event.tick >= events.events()[0].tick));
    }
}

#[test]
fn single_way_walk_past_seven_black_knights_is_admitted_for_a_base_40_account() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let table = knight_zones(&tables, &KNIGHT_SPAWNS);
    let single = Fixture::with_multiway(table.clone(), WildernessRules::default(), &far_multiway());
    let admitted = assess_knights(&single, &tables, base40_input(&tables));
    // Seven zones, one attacker at a time: at most one attack per 5 ticks
    // over the route, 4 damage at most each, below 40 hitpoints.
    assert_eq!(admitted.plan.intervals.len(), 7, "{}", admitted.reason);
    assert_eq!(admitted.verdict, Verdict::Survivable, "{}", admitted.reason);
    assert!(admitted.bound <= consts::DEATH_BOUND, "{}", admitted.reason);

    // Without a multiway table nothing is claimed: all seven attack.
    let unknown = Fixture::new(table, WildernessRules::default());
    let summed = assess_knights(&unknown, &tables, base40_input(&tables));
    assert_eq!(summed.verdict, Verdict::Unsurvivable, "{}", summed.reason);
    assert!(
        summed.bound > consts::DEATH_BOUND,
        "summed bound {}",
        summed.bound
    );
}

#[test]
fn single_way_bound_never_exceeds_the_summed_bound() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let table = knight_zones(&tables, &KNIGHT_SPAWNS);
    let summed_fx = Fixture::new(table.clone(), WildernessRules::default());
    let single_fx = Fixture::with_multiway(table, WildernessRules::default(), &far_multiway());
    for hp in [1u8, 4, 8, 12, 20, 40] {
        let mut input = base40_input(&tables);
        input.hp = hp;
        input.hp_max = hp.max(40);
        let summed = assess_knights(&summed_fx, &tables, input);
        let single = assess_knights(&single_fx, &tables, input);
        assert!(
            single.bound <= summed.bound,
            "hp {hp}: single {} summed {}",
            single.bound,
            summed.bound
        );
    }
}

#[test]
fn single_way_lethal_walk_is_still_refused() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let table = knight_zones(&tables, &KNIGHT_SPAWNS);
    let single = Fixture::with_multiway(table, WildernessRules::default(), &far_multiway());
    // A single attacker for the whole walk still beats 6 hitpoints.
    let mut weak = base40_input(&tables);
    weak.hp = 6;
    weak.hp_max = 40;
    let refused = assess_knights(&single, &tables, weak);
    assert_eq!(refused.verdict, Verdict::Unsurvivable, "{}", refused.reason);
    assert!(refused.bound > consts::DEATH_BOUND);
    assert!(
        refused.bound < 1.0,
        "the bound counts one attacker, not seven: {}",
        refused.bound
    );
}

#[test]
fn a_multiway_cell_on_the_route_keeps_every_attacker_summed() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let table = knight_zones(&tables, &KNIGHT_SPAWNS);
    let on_route = WorldTile {
        x: 96,
        z: 96,
        level: 0,
    };
    let multiway = Fixture::with_multiway(
        table.clone(),
        WildernessRules::default(),
        &[on_route, far_multiway()[0]],
    );
    let summed = Fixture::new(table, WildernessRules::default());
    let with_cell = assess_knights(&multiway, &tables, base40_input(&tables));
    let without = assess_knights(&summed, &tables, base40_input(&tables));
    assert_eq!(
        with_cell.verdict,
        Verdict::Unsurvivable,
        "{}",
        with_cell.reason
    );
    assert_eq!(with_cell.bound.to_bits(), without.bound.to_bits());
}

#[test]
fn single_way_does_not_collapse_an_npc_with_forcemulti() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let table = knight_zones(&tables, &KNIGHT_SPAWNS);
    let fx = Fixture::with_multiway(table, WildernessRules::default(), &far_multiway());
    let mut risk = RiskTables::build(&tables);
    let id = tables
        .selected()
        .npc_by_config("aggressive_black_knight")
        .unwrap()
        .id;
    let fact = *risk.npc(id).unwrap();
    *risk.npc_mut(id).unwrap() = KindRisk::new(
        fact.max_hit,
        fact.rate,
        fact.r,
        fact.reach,
        fact.style,
        fact.unknown,
        fact.poison,
        fact.attack_roll,
        true,
        true,
        false,
        false,
    );
    let walk = route(90, 108);
    let mut cx = context(&fx, &risk, &tables);
    cx.permitted = true;
    let forced = assess(fx.route(&walk), &cx, base40_input(&tables));
    assert_eq!(forced.verdict, Verdict::Unsurvivable, "{}", forced.reason);
}

#[test]
fn single_way_cluster_of_an_on_hit_only_npc_rolls_every_slot() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let table = knight_zones(&tables, &KNIGHT_SPAWNS);
    let fx = Fixture::with_multiway(table, WildernessRules::default(), &far_multiway());
    let id = tables
        .selected()
        .npc_by_config("aggressive_black_knight")
        .unwrap()
        .id;
    let plain = RiskTables::build(&tables);
    let mut gated = RiskTables::build(&tables);
    let fact = *gated.npc(id).unwrap();
    *gated.npc_mut(id).unwrap() = fact.with_on_hit_only(true);
    let walk = route(90, 108);
    let mut input = base40_input(&tables);
    input.hp = 12;
    let run = |risk: &RiskTables| {
        let mut cx = context(&fx, risk, &tables);
        cx.permitted = true;
        assess(fx.route(&walk), &cx, input)
    };
    let one_at_a_time = run(&plain);
    let leaky = run(&gated);
    // A hit-only recorder may let a second NPC attack after misses, so its
    // cluster rolls damage on every slot: never a lower bound than the
    // ordinary cluster, never above the summed schedule.
    assert!(leaky.bound >= one_at_a_time.bound);
    let summed = Fixture::new(
        knight_zones(&tables, &KNIGHT_SPAWNS),
        WildernessRules::default(),
    );
    let all = assess_knights(&summed, &tables, input);
    assert!(leaky.bound <= all.bound);
}

#[test]
fn single_way_counts_one_attacker_across_different_kinds() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let knight = tables
        .selected()
        .npc_by_config("aggressive_black_knight")
        .unwrap()
        .id;
    let ice = tables.selected().npc_by_config("icewarrior").unwrap().id;
    let spawns = [92, 95, 98, 100, 102, 104, 106];
    let zones: Vec<Zone> = spawns
        .iter()
        .enumerate()
        .map(|(index, spawn)| {
            Zone::npc(
                tile(*spawn),
                5,
                ZoneClass::Always,
                u16::MAX,
                u16::from(index % 2 == 1),
            )
        })
        .collect();
    let table = zone_table(
        zones,
        vec![
            ZoneKind::new("knight", "Black Knight", knight, 33, false, false),
            ZoneKind::new("ice", "Ice warrior", ice, 57, false, false),
        ],
        vec![],
        vec![],
        &WildernessRules::default(),
    );
    let single = Fixture::with_multiway(table.clone(), WildernessRules::default(), &far_multiway());
    let summed = Fixture::new(table, WildernessRules::default());
    let one = assess_knights(&single, &tables, base40_input(&tables));
    let all = assess_knights(&summed, &tables, base40_input(&tables));
    // Four knights (4, every 5 ticks) and three ice warriors (6, every 4
    // ticks) take turns: at most one attack per 4 ticks, 6 damage at most.
    assert_eq!(one.plan.intervals.len(), 7, "{}", one.reason);
    assert_eq!(one.verdict, Verdict::Survivable, "{}", one.reason);
    assert!(one.bound <= all.bound);
    assert_eq!(all.verdict, Verdict::Unsurvivable, "{}", all.reason);
}

/// Whether the shared eat choice picks a bite for a bot holding five
/// lobsters, given the danger and burst the model read from its plan.
fn model_bites(tables: &CombatTables, danger: i32, burst: i32, hp: i32, hp_max: i32) -> bool {
    use crate::combat::frame::Frame;
    use crate::combat::policy;
    use crate::combat::schedule::Schedule;
    use api::obj_names::ItemDefView;
    use api::snapshot::{
        ActorView, CombatView, HitmarkView, ItemActionFamily, ItemContainer, ItemView,
        LocalPlayerView, PlayerView, WorldStateView,
    };
    let lobster = tables.selected().item_by_alias("lobster").unwrap().id;
    let world = WorldStateView::default();
    let local = LocalPlayerView {
        player: PlayerView {
            index: 0,
            actor: ActorView {
                name: None,
                actions: Vec::new(),
                tile: tile(80),
                distance: 0,
                animation: -1,
                animation_frame: -1,
                pose_animation: -1,
                orientation: 0,
                target_orientation: 0,
                overhead_text: None,
                spot_animation: -1,
                spot_animation_stamp: -1,
                health: 0,
                total_health: 0,
                face_entity: -1,
                target: None,
                moving: false,
                running: false,
                in_combat: false,
            },
            network: tile(80),
            combat_level: 1,
            skill_level: 0,
            headicons: 0,
            weapon: None,
        },
        energy: 0,
        weight: 0,
        animation_update: None,
    };
    let inventory = [ItemView {
        def: ItemDefView {
            id: lobster,
            name: None,
            stackable: false,
            members: false,
            base_value: 0,
            noted: false,
            certificate_link: -1,
            certificate_template: -1,
        },
        container: ItemContainer::Inventory,
        action_family: ItemActionFamily::Held,
        slot: 0,
        count: 5,
        actions: Vec::new(),
        component_id: 0,
    }];
    let frame = Frame {
        here: tile(80),
        combat_tab: None,
        tick: 5,
        stats: &[],
        inventory: &inventory,
        equipment: &[],
        npcs: &[],
        players: &[],
        local: &local,
        world: &world,
        projectiles: &[],
        hitmarks: [HitmarkView {
            value: 0,
            kind: 0,
            cycle: 0,
        }; 4],
        loop_cycle: 0,
        prayers: [false; 15],
        varps: &[],
        in_combat: CombatView {
            in_combat: false,
            target: None,
        },
        reach: None,
        wilderness: None,
    };
    policy::eat_choice_excluding(
        &frame,
        tables,
        &Schedule::default(),
        policy::EatInputs {
            danger: Some(danger),
            burst: Some(burst),
            poison_fire: 0,
            hp,
            hp_max,
            tick: 5,
            eat_floor: 0,
        },
        &[],
    )
    .and_then(|choice| choice.ordinary)
    .is_some()
}

/// The route model's side of the cases the real eater (`guard.rs`,
/// `the_real_eater_decides_the_shared_cases`) decides the same way: the
/// plan's own window damage feeds the one shared eat choice.
#[test]
fn the_route_model_decides_the_shared_cases() {
    use crate::combat::policy::shared_cases::CASES;
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(one_zone(&tables, 120, 1), WildernessRules::default());
    let route = route(80, 127);
    let path = fx.path(&route);
    for case in CASES {
        // Each attacker's hit and rate are the content's own, as the real
        // eater's threat rows read them.
        let intervals: Vec<ZoneInterval> = case
            .attackers
            .iter()
            .map(|id| {
                let fact = tables.npc(*id).expect("a shared case names a content NPC");
                let hit = crate::combat::select::facts::npc_max_hit(fact)
                    .expect("a known-damage attacker");
                ZoneInterval::new(
                    fx.bound(ZoneKey::Zone(0)),
                    *id,
                    tile(120),
                    0,
                    46,
                    0,
                    46,
                    13,
                    1,
                    hit,
                    tables.npc_rate(fact),
                    Style::Melee,
                    None,
                    false,
                    false,
                )
                .unwrap()
            })
            .collect();
        let plan = RoutePlan {
            complete: true,
            pack: Some(fx.pack()),
            intervals: intervals.into_boxed_slice(),
            crossings: Vec::new().into_boxed_slice(),
        };
        let mut checkpoint = || std::future::ready(());
        let (danger, burst) = poll_ready(replay::window_damage(
            path,
            &plan,
            5,
            &input(case.hp as u8, case.hp_max as u8, 5, &tables),
            &tables,
            WalkAllow::default(),
            &mut checkpoint,
        ))
        .unwrap();
        assert_eq!(
            model_bites(&tables, danger, burst, case.hp, case.hp_max),
            case.bite,
            "{}: danger {danger}, burst {burst}",
            case.label
        );
    }
}

/// The burst, not the danger, sets the critical floor: an attacker of 6 that
/// attacks every tick lands two hits before a bite does, so a 13/20 account
/// is critical (burst 12, floor 13) and overheals its lobster; the same hit
/// every fourth tick is one hit (burst 6, floor 7), and the account waits.
#[test]
fn a_rate_one_attacker_raises_the_critical_floor_through_its_burst() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    assert!(model_bites(&tables, 6, 12, 13, 20));
    assert!(!model_bites(&tables, 6, 12, 14, 20));
    assert!(!model_bites(&tables, 6, 6, 13, 20));
    assert!(model_bites(&tables, 6, 6, 7, 20));
}

/// A rate-one attacker lands two hits inside the bite delay; a slower one
/// lands one. The window damage counts both, and a hazard or a row that has
/// ended or has not begun counts once or not at all.
#[test]
fn window_damage_counts_hits_inside_the_bite_delay() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let fx = Fixture::new(one_zone(&tables, 120, 1), WildernessRules::default());
    let route = route(80, 127);
    let path = fx.path(&route);
    let row = |a: u16, b: u16, hit: u8, rate: u8, hazard: bool| {
        ZoneInterval::new(
            fx.bound(ZoneKey::Zone(0)),
            known_kind(&tables).npc_id,
            tile(120),
            a,
            b,
            a,
            b,
            13,
            1,
            hit,
            rate,
            Style::Melee,
            None,
            false,
            hazard,
        )
        .unwrap()
    };
    let at = |rows: Vec<ZoneInterval>, tick: i32| {
        let plan = RoutePlan {
            complete: true,
            pack: Some(fx.pack()),
            intervals: rows.into_boxed_slice(),
            crossings: Vec::new().into_boxed_slice(),
        };
        let mut checkpoint = || std::future::ready(());
        poll_ready(replay::window_damage(
            path,
            &plan,
            tick,
            &input(40, 40, 5, &tables),
            &tables,
            WalkAllow::default(),
            &mut checkpoint,
        ))
        .unwrap()
    };
    // Rate 1: two hits of 7. Rate 2 and 4: one.
    assert_eq!(at(vec![row(0, 46, 7, 1, false)], 5), (7, 14));
    assert_eq!(at(vec![row(0, 46, 7, 2, false)], 5), (7, 7));
    assert_eq!(at(vec![row(0, 46, 7, 4, false)], 5), (7, 7));
    // Two attackers add; a strong one is not a weak one doubled.
    assert_eq!(
        at(vec![row(0, 46, 9, 4, false), row(0, 46, 4, 1, false)], 5),
        (13, 17)
    );
    // The row has not begun: it starts after the window (path tick of index
    // 30 is 45) and its first hit is out of reach at tick 5.
    assert_eq!(at(vec![row(30, 46, 7, 1, false)], 5), (0, 0));
    // A hazard hits once, only when its start falls in the window.
    let start = path.point(10).unwrap().tick;
    assert_eq!(at(vec![row(10, 46, 8, 1, true)], start - 1), (8, 8));
    assert_eq!(at(vec![row(10, 46, 8, 1, true)], start - 3), (0, 0));
    assert_eq!(at(vec![row(10, 46, 8, 1, true)], start), (0, 0));
}

fn ice_zones(tables: &CombatTables, spawns: &[i32], radius: u8) -> ZoneTable {
    zone_table(
        spawns
            .iter()
            .map(|spawn| Zone::npc(tile(*spawn), radius, ZoneClass::Always, u16::MAX, 0))
            .collect(),
        vec![known_kind(tables)],
        vec![],
        vec![],
        &WildernessRules::default(),
    )
}

/// The supply planner's bite at one observation: one lobster-sized food, one
/// lethal hit at tick 3 that only a bite at tick 0 (healed at tick 2) can
/// outlive. The guard's observation is the same on every tick, so the planner
/// survives exactly when it bites.
fn planner_bites(danger: i32, burst: i32, hp: i32, hp_max: i32, heal: u8, fire: i32) -> bool {
    let events = [odds::Event {
        tick: 3,
        kind: odds::EventKind::Certain,
        amount: u8::try_from(hp).unwrap(),
        hit: odds::HitChance::ceil_from(0.0),
    }];
    guarded_bound(
        &events,
        u8::try_from(hp).unwrap(),
        u8::try_from(hp_max).unwrap(),
        Food {
            item: 100,
            heal,
            count: 1,
        },
        |_| GuardTick {
            danger: Some(danger),
            burst: Some(burst),
            poison_fire: fire,
            input_locked: false,
        },
    )
    .unwrap()
    .bound
        == 0.0
}

/// The supply planner's side of the cases the real eater and the route model
/// decide (`guard.rs`, `the_route_model_decides_the_shared_cases`): the same
/// table, the same bite-or-not answers, because all three use `policy::bite_tier`.
#[test]
fn the_supply_planner_decides_the_shared_cases() {
    use crate::combat::policy::{self, shared_cases::CASES};
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let lobster = tables
        .food(tables.selected().item_by_alias("lobster").unwrap().id)
        .unwrap();
    let heal = u8::try_from(lobster.heal).unwrap();
    for case in CASES {
        let (mut danger, mut burst) = (0, 0);
        for id in case.attackers {
            let fact = tables.npc(*id).expect("a shared case names a content NPC");
            let hit = i32::from(
                crate::combat::select::facts::npc_max_hit(fact).expect("a known-damage attacker"),
            );
            danger += hit;
            burst += hit * policy::hits_before_bite(tables.npc_rate(fact));
        }
        assert_eq!(
            planner_bites(danger, burst, case.hp, case.hp_max, heal, 0),
            case.bite,
            "{}: danger {danger}, burst {burst}",
            case.label
        );
    }
}

/// The planner's critical floor follows the burst, as the real eater's does:
/// a rate-one attacker of 6 (burst 12) makes a 13/20 account critical, so the
/// planner overheals; the same hit every fourth tick (burst 6) does not. The
/// poison fire raises the floor too.
#[test]
fn the_supply_planner_critical_floor_follows_the_burst_and_the_fire() {
    assert!(planner_bites(6, 12, 13, 20, 12, 0));
    assert!(!planner_bites(6, 12, 14, 20, 12, 0));
    assert!(!planner_bites(6, 6, 13, 20, 12, 0));
    assert!(planner_bites(6, 6, 7, 20, 12, 0));
    // A fire of 3 lifts the floor from 7 to 10 and the eat line from 13 to 16.
    assert!(planner_bites(6, 6, 10, 20, 12, 3));
    assert!(!planner_bites(6, 6, 11, 20, 12, 3));
    // Caution tier: the heal fits at 8/20 (8 + 12), not at 9/20.
    assert!(planner_bites(6, 6, 8, 20, 12, 0));
    assert!(!planner_bites(6, 6, 9, 20, 12, 0));
}

/// Production admission of the ice corridor (two 20-tick crossings of one
/// ice warrior, 6 every 4 ticks, the same exposure as the hand-built replay
/// corridor), a 40-point account. The planner eats at the guard's own line
/// (`2 * 6 + 1 = 13`); every HP from 1 to 13 fits a 12-point lobster at cap
/// 40, so the two tiers change nothing here and the account is admitted
/// with one lobster, as before. The replay's floor-30 failure rule is not a
/// production gate (`replay()` has no production caller).
#[test]
fn production_admits_the_ice_corridor_with_one_lobster() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let risks = RiskTables::build(&tables);
    let fx = Fixture::new(
        ice_zones(&tables, &[100, 118], 6),
        WildernessRules::default(),
    );
    let cx = context(&fx, &risks, &tables);
    let walk = route(70, 160);
    let at = |hp: u8, cap: u8, food: u8| {
        let mut value = input(hp, cap, food, &tables);
        value.pos = tile(70);
        assess(fx.route(&walk), &cx, value)
    };
    let refused = at(40, 40, 0);
    assert_eq!(refused.verdict, Verdict::Unsurvivable, "{}", refused.reason);
    assert!(refused.bound > consts::DEATH_BOUND);
    for food in [1, 2, 5, 12] {
        let admitted = at(40, 40, food);
        assert_eq!(admitted.verdict, Verdict::Survivable, "{}", admitted.reason);
        assert!(admitted.bound < consts::DEATH_BOUND, "lobsters {food}");
    }
    // The planner asks for the least count that admits: one.
    let ident = known_kind(&tables).npc_id;
    let exposure = SupplyExposure {
        ident,
        kind: *risks.npc(ident).unwrap(),
        ticks: 39,
    };
    let start = input(40, 40, 0, &tables);
    let heal = tables.food(start.food_ids[0]).unwrap().heal as u8;
    let least = (0..=28)
        .find(|&count| {
            supply_bound(
                &[exposure],
                &start,
                &tables,
                Food {
                    item: start.food_ids[0],
                    heal,
                    count,
                },
            )
            .unwrap()
            .admits(consts::DEATH_BOUND)
        })
        .unwrap();
    assert_eq!(least, 1);
    // A 20-point start needs two (one is refused, 29 % death bound).
    assert_eq!(at(20, 40, 1).verdict, Verdict::Unsurvivable);
    assert_eq!(at(20, 40, 2).verdict, Verdict::Survivable);
}
// ---- Single-way combat and NPC deaths (content `npc_death.rs2:15-20`) ----

/// Black Knight rows (maximum hit 4) on a 41-tile walk: one `(first, last,
/// rate)` route-index range per row, each row its own spawn.
fn knight_rows(
    tables: &CombatTables,
    rows: &[(u16, u16, u8)],
    multiway: &[WorldTile],
) -> (Fixture, Route, RoutePlan) {
    let spawns: Vec<i32> = (0..rows.len())
        .map(|index| 100 + 2 * i32::try_from(index).unwrap())
        .collect();
    let fx = Fixture::with_multiway(
        knight_zones(tables, &spawns),
        WildernessRules::default(),
        multiway,
    );
    let ident = tables
        .selected()
        .npc_by_config("aggressive_black_knight")
        .unwrap()
        .id;
    let intervals = rows
        .iter()
        .enumerate()
        .map(|(index, (first, last, rate))| {
            schedule_interval(
                &fx,
                u16::try_from(index).unwrap(),
                ident,
                spawns[index],
                *first..=*last,
                4,
                *rate,
            )
        })
        .collect();
    let plan = schedule_plan(&fx, intervals);
    (fx, route(100, 140), plan)
}

/// Both schedules of one plan: single-way counted, and all summed.
struct Schedules {
    single: timeline::TimelineSummary,
    single_events: Vec<odds::Event>,
    summed: timeline::TimelineSummary,
    summed_events: Vec<odds::Event>,
}

fn schedules(
    fx: &Fixture,
    walk: &Route,
    plan: &RoutePlan,
    value: &RiskInput,
    tables: &CombatTables,
    risk: &RiskTables,
) -> Schedules {
    let mut buffer = odds::EventBuf::new();
    let single = timeline::build_single_way_timeline(
        timeline::TimelineInputs::new(fx.path(walk), plan, value, tables, risk, fx.multiway()),
        timeline::PoisonCharge::None,
        &mut buffer,
    )
    .unwrap();
    let single_events = buffer.events().to_vec();
    let summed = timeline::build_timeline(
        fx.path(walk),
        plan,
        value,
        tables,
        risk,
        timeline::PoisonCharge::None,
        &mut buffer,
    )
    .unwrap();
    Schedules {
        single,
        single_events,
        summed,
        summed_events: buffer.events().to_vec(),
    }
}

/// `(start tick, end tick, attack interval)` of every row, as the schedule
/// builder reads them.
fn row_times(fx: &Fixture, walk: &Route, plan: &RoutePlan) -> Vec<(i32, i32, i32)> {
    let path = fx.path(walk);
    plan.intervals
        .iter()
        .map(|row| {
            (
                path.point(row.a).unwrap().tick,
                path.interval_end_tick(row).unwrap(),
                i32::from(row.rate),
            )
        })
        .collect()
}

/// The most attacks the content rules let NPCs with these `(start, end,
/// rate)` windows land on one player when any of them may die at any moment.
/// An attack needs the NPC alive and in its window, its own cooldown
/// over, and either no combat of the player within 8 ticks or itself as the
/// player's last attacker (`npc_combat.rs2:372-389`); a death clears the
/// player's last-combat tick (`npc_death.rs2:15-20`). Exhaustive search
/// over every attack and death order, kills allowed between two attacks of
/// one tick.
fn most_attacks_with_deaths(npcs: &[(i32, i32, i32)]) -> u32 {
    use std::collections::HashMap;
    #[derive(Clone, Copy, PartialEq, Eq, Hash)]
    struct State {
        tick: i32,
        last: Option<i32>,
        who: Option<usize>,
        alive: u8,
        ready: [i32; 4],
    }
    fn go(npcs: &[(i32, i32, i32)], state: State, memo: &mut HashMap<State, u32>) -> u32 {
        if let Some(known) = memo.get(&state) {
            return *known;
        }
        let end = npcs.iter().map(|npc| npc.1).max().unwrap_or(0);
        let mut best = 0;
        if state.tick + 1 < end {
            best = go(
                npcs,
                State {
                    tick: state.tick + 1,
                    ..state
                },
                memo,
            );
        }
        for (index, (start, stop, rate)) in npcs.iter().enumerate() {
            if state.alive & (1 << index) == 0 {
                continue;
            }
            best = best.max(go(
                npcs,
                State {
                    alive: state.alive & !(1 << index),
                    last: None,
                    ..state
                },
                memo,
            ));
            let lull =
                state.last.is_none_or(|last| state.tick - last >= 8) || state.who == Some(index);
            if state.tick >= *start
                && state.tick < *stop
                && state.tick >= state.ready[index]
                && lull
            {
                let mut ready = state.ready;
                ready[index] = state.tick + rate;
                best = best.max(
                    1 + go(
                        npcs,
                        State {
                            last: Some(state.tick),
                            who: Some(index),
                            ready,
                            ..state
                        },
                        memo,
                    ),
                );
            }
        }
        memo.insert(state, best);
        best
    }
    let first = npcs.iter().map(|npc| npc.0).min().unwrap_or(0);
    let start = State {
        tick: first,
        last: None,
        who: None,
        alive: (1u8 << npcs.len()) - 1,
        ready: [i32::MIN; 4],
    };
    go(npcs, start, &mut HashMap::new())
}

#[test]
fn single_way_cluster_allows_an_attack_right_after_an_npc_death() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let risk = RiskTables::build(&tables);
    // Two rate-5 NPCs with maximum hit 4 over one five-tick interval.
    let (fx, walk, plan) = knight_rows(&tables, &[(0, 1, 5), (0, 1, 5)], &far_multiway());
    let times = row_times(&fx, &walk, &plan);
    let span = times.iter().map(|t| t.1).max().unwrap() - times.iter().map(|t| t.0).min().unwrap();
    assert!(span <= 5, "one slot of the plain cluster: span {span}");
    let mut five = base40_input(&tables);
    five.hp = 5;
    five.hp_max = 40;
    // The premise: with no ring of recoil and no live NPC nothing kills an
    // NPC during the walk, so one slot is the whole cluster.
    assert_eq!(
        schedules(&fx, &walk, &plan, &five, &tables, &risk)
            .single
            .attacks,
        1
    );
    // Recoil (`npc_combat.rs2:347-352`) can kill an attacking NPC.
    five.set_worn_recoil_ring(true);
    let both = schedules(&fx, &walk, &plan, &five, &tables, &risk);
    assert_eq!(both.single.single_way_rows, 2);
    // The counterexample: A attacks, A dies and clears the player's
    // last-combat tick, B attacks at once. One slot would deal 4 at most and
    // admit a 5-HP player.
    assert_eq!(most_attacks_with_deaths(&times), 2);
    assert_eq!(
        both.single.attacks, 2,
        "one slot plus one attack after a death"
    );
    assert!(both.single_events.iter().all(|event| event.amount == 4));
    let cluster = odds::death_bound(&both.single_events, 5).unwrap();
    assert!(!cluster.admits(consts::DEATH_BOUND), "{cluster:?}");
    let cx = context(&fx, &risk, &tables);
    let (_, chosen) = super::replay::timeline_bound(
        fx.path(&walk),
        &plan,
        &five,
        &cx,
        timeline::PoisonCharge::None,
    )
    .unwrap();
    assert!(!chosen.admits(consts::DEATH_BOUND), "{chosen:?}");
}

#[test]
fn single_way_cluster_counts_at_least_the_attacks_a_death_order_can_land() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let risk = RiskTables::build(&tables);
    let mut value = base40_input(&tables);
    value.set_worn_recoil_ring(true);
    let mut checked = 0;
    // Every pair and triple of overlapping windows, the cluster's attack
    // count never falls below what an adversarial death order can land.
    let windows = [(0u16, 2u16), (1, 5), (4, 9)];
    let rates = [3u8, 8];
    for k in [2usize, 3] {
        let combos = (windows.len() * rates.len()).pow(u32::try_from(k).unwrap());
        for code in 0..combos {
            let mut rest = code;
            let mut rows = Vec::new();
            for _ in 0..k {
                let pick = rest % (windows.len() * rates.len());
                rest /= windows.len() * rates.len();
                let (first, last) = windows[pick / rates.len()];
                rows.push((first, last, rates[pick % rates.len()]));
            }
            rows.sort_unstable_by_key(|row| row.0);
            let (fx, walk, plan) = knight_rows(&tables, &rows, &far_multiway());
            let times = row_times(&fx, &walk, &plan);
            let mut reach = times[0].1;
            let chained = times[1..].iter().all(|row| {
                let linked = row.0 < reach;
                reach = reach.max(row.1);
                linked
            });
            if !chained {
                continue;
            }
            let both = schedules(&fx, &walk, &plan, &value, &tables, &risk);
            assert_eq!(usize::from(both.single.single_way_rows), k, "{rows:?}");
            let most = most_attacks_with_deaths(&times);
            assert!(
                u32::from(both.single.attacks) >= most,
                "{rows:?} times {times:?}: cluster {} < {most}",
                both.single.attacks
            );
            checked += 1;
        }
    }
    assert!(checked >= 60, "only {checked} chained cases");
}

#[test]
fn single_way_bound_is_the_summed_bound_when_the_death_allowance_exceeds_it() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let risk = RiskTables::build(&tables);
    // A chain of single-attack rows, each overlapping the next by half: the
    // cluster has fewer slots than rows, but `rows - 1` extra attacks put it
    // above the summed schedule.
    let rows = [(0, 2, 8), (1, 3, 8), (2, 4, 8), (3, 5, 8), (4, 6, 8)];
    let (fx, walk, plan) = knight_rows(&tables, &rows, &far_multiway());
    let cx = context(&fx, &risk, &tables);
    for hp in [3u8, 6, 10, 16] {
        let mut value = base40_input(&tables);
        value.hp = hp;
        value.hp_max = 40;
        value.set_worn_recoil_ring(true);
        let both = schedules(&fx, &walk, &plan, &value, &tables, &risk);
        assert_eq!(both.single.single_way_rows, 5);
        assert!(
            both.single.attacks > both.summed.attacks,
            "the allowance exceeds the summed schedule: {} vs {}",
            both.single.attacks,
            both.summed.attacks
        );
        let summed = odds::death_bound(&both.summed_events, hp).unwrap();
        let single = odds::death_bound(&both.single_events, hp).unwrap();
        let (_, chosen) = super::replay::timeline_bound(
            fx.path(&walk),
            &plan,
            &value,
            &cx,
            timeline::PoisonCharge::None,
        )
        .unwrap();
        assert!(single.bound >= summed.bound, "hp {hp}");
        assert_eq!(chosen.bound.to_bits(), summed.bound.to_bits(), "hp {hp}");
    }
}

#[test]
fn single_way_cluster_counts_a_live_npcs_death_as_a_reset() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let risk = RiskTables::build(&tables);
    let (fx, walk, plan) = knight_rows(&tables, &[(0, 4, 5), (1, 5, 5)], &far_multiway());
    let free = base40_input(&tables);
    let mut engaged = free;
    engaged.live_len = 1;
    engaged.live[0] = LiveRow {
        actor: crate::combat::ActorRef {
            kind: crate::combat::ActorKind::Npc,
            index: 9,
        },
        ident: tables
            .selected()
            .npc_by_config("aggressive_black_knight")
            .unwrap()
            .id,
        max_hit: 4,
        rate: 5,
        due_tick: u16::MAX,
    };
    let without = schedules(&fx, &walk, &plan, &free, &tables, &risk);
    let with = schedules(&fx, &walk, &plan, &engaged, &tables, &risk);
    // The live NPC's own schedule is the same in both counts; the cluster
    // adds one immediate attack for its death on top.
    assert_eq!(
        with.single.attacks - without.single.attacks,
        with.summed.attacks - without.summed.attacks + 1
    );
}

fn cannon_quest(colour: i32) -> [api::snapshot::QuestStatusView; 1] {
    [api::snapshot::QuestStatusView {
        component_id: 1,
        name: "Dwarf Cannon".to_owned(),
        colour,
    }]
}

const QUEST_RED: i32 = 0xF80000;
const QUEST_GREEN: i32 = 0x00F800;

/// The reviewer's counterexample for the cluster bound: this account hit and
/// poisoned an NPC earlier. The NPC dies in the middle of a later walk
/// (`npc_poison.rs2:3-14`) and its death clears the account's combat timer
/// (`npc_death.rs2:15-20`), so a second knight attacks within the first
/// one's interval. There is no ring and no live row. Whether this can still
/// happen is decided by the observed clocks, in both directions: a hit
/// within the queue ticks, or a poison-capable weapon (worn now, or worn at
/// a hit inside the window, or present at the session start) keeps the
/// all-summed schedule; an account with neither is proved after the queue
/// ticks and uses the cluster.
#[test]
fn a_poisoned_npc_of_the_account_falls_back_to_the_all_summed_bound() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let risk = RiskTables::build(&tables);
    let (fx, walk, plan) = knight_rows(&tables, &[(0, 1, 5), (0, 1, 5)], &far_multiway());
    let times = row_times(&fx, &walk, &plan);
    assert_eq!(most_attacks_with_deaths(&times), 2, "two attacks can land");
    let cx = context(&fx, &risk, &tables);
    let bound = |value: &RiskInput| {
        super::replay::timeline_bound(
            fx.path(&walk),
            &plan,
            value,
            &cx,
            timeline::PoisonCharge::None,
        )
        .unwrap()
        .1
    };
    let quests = cannon_quest(QUEST_RED);
    // Combat XP above zero: the account has hit.
    let combat_xp = Some(5000);
    let window = consts::OWN_POISON_WINDOW;
    let queue = consts::OWN_DAMAGE_QUEUE_TICKS;
    let mut five = base40_input(&tables);
    five.hp = 5;
    five.hp_max = 40;
    // (ticks since the last combat XP change, ticks since the last
    // poison-capable event, a poison-capable item is worn now)
    let unproved = [
        (None, None, Some(false)),
        (Some(0), None, Some(false)),
        (Some(queue - 1), None, Some(false)),
        // Poison-capable weapon used inside the window, nothing worn now.
        (Some(100), Some(100), Some(false)),
        (Some(window - 1), Some(window - 1), Some(false)),
        // Poison-capable weapon worn now: the whole window must be quiet.
        (Some(100), None, Some(true)),
        (Some(window - 1), None, Some(true)),
        (Some(window), Some(window - 1), Some(true)),
        // Poison facts missing: nothing can be proved.
        (Some(100), None, None),
    ];
    for (quiet, poison, worn) in unproved {
        five.set_own_damage_clear(
            OwnActivity::observe(&tables, &quests, quiet, poison).clear(combat_xp, worn),
        );
        assert!(!five.own_damage_clear(), "{quiet:?} {poison:?} {worn:?}");
        let both = schedules(&fx, &walk, &plan, &five, &tables, &risk);
        assert_eq!(
            both.single.single_way_rows, 0,
            "no merge, {quiet:?} {poison:?} {worn:?}"
        );
        assert_eq!(
            both.single.attacks, 2,
            "both knights attack, {quiet:?} {poison:?} {worn:?}"
        );
        assert_eq!(both.single_events, both.summed_events);
        let chosen = bound(&five);
        let summed = odds::death_bound(&both.summed_events, 5).unwrap();
        assert_eq!(chosen.bound.to_bits(), summed.bound.to_bits());
        assert!(!chosen.admits(consts::DEATH_BOUND), "{chosen:?}");
    }
    // The same account with the hit out of the queue and no poison-capable
    // item in the window (a harness-seeded account, for instance): the
    // cluster schedule (one slot) is used and its count is lower.
    let proved_cases = [
        (Some(queue), None, Some(false)),
        (Some(100), None, Some(false)),
        (Some(100), Some(window), Some(false)),
        (Some(window), None, Some(true)),
        (Some(window + 500), Some(window), Some(true)),
    ];
    for (quiet, poison, worn) in proved_cases {
        five.set_own_damage_clear(
            OwnActivity::observe(&tables, &quests, quiet, poison).clear(combat_xp, worn),
        );
        assert!(five.own_damage_clear(), "{quiet:?} {poison:?} {worn:?}");
        let proved = schedules(&fx, &walk, &plan, &five, &tables, &risk);
        assert_eq!(proved.single.single_way_rows, 2);
        assert_eq!(proved.single.attacks, 1);
        assert!(proved.single.attacks < proved.summed.attacks);
    }
}

/// A cannon of this account fires at an NPC on its own and may kill it
/// (`cannon_fire.rs2:107-124`). After the Dwarf Cannon quest a cannon can be
/// placed anywhere, so a completed, unreadable or missing quest row proves
/// nothing, even for an account that has never hit.
#[test]
fn a_cannon_falls_back_to_the_all_summed_bound() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let risk = RiskTables::build(&tables);
    let (fx, walk, plan) = knight_rows(&tables, &[(0, 1, 5), (0, 1, 5)], &far_multiway());
    let mut five = base40_input(&tables);
    five.hp = 5;
    five.hp_max = 40;
    let cx = context(&fx, &risk, &tables);
    let window = Some(consts::OWN_POISON_WINDOW);
    for quests in [
        cannon_quest(QUEST_GREEN).to_vec(),
        cannon_quest(0xFFFF00).to_vec(),
        Vec::new(),
    ] {
        five.set_own_damage_clear(
            OwnActivity::observe(&tables, &quests, window, None).clear(Some(0), Some(false)),
        );
        assert!(!five.own_damage_clear(), "{quests:?}");
        let both = schedules(&fx, &walk, &plan, &five, &tables, &risk);
        assert_eq!(both.single.single_way_rows, 0, "{quests:?}");
        assert_eq!(both.single.attacks, both.summed.attacks, "{quests:?}");
        let (_, chosen) = super::replay::timeline_bound(
            fx.path(&walk),
            &plan,
            &five,
            &cx,
            timeline::PoisonCharge::None,
        )
        .unwrap();
        let summed = odds::death_bound(&both.summed_events, 5).unwrap();
        assert_eq!(chosen.bound.to_bits(), summed.bound.to_bits(), "{quests:?}");
    }
    // The quest is not complete: no cannon exists, and the account never hit.
    let red = cannon_quest(QUEST_RED);
    five.set_own_damage_clear(
        OwnActivity::observe(&tables, &red, None, None).clear(Some(0), Some(false)),
    );
    assert!(five.own_damage_clear());
    let proved = schedules(&fx, &walk, &plan, &five, &tables, &risk);
    assert_eq!(proved.single.single_way_rows, 2);
    assert_eq!(proved.single.attacks, 1);
}

/// Whole assessment of the fortress shape (seven knights, a pack with a
/// multiway table): the precondition decides between the admitted cluster
/// bound and the refused all-summed bound.
#[test]
fn the_seven_knight_walk_is_admitted_only_with_the_precondition() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let table = knight_zones(&tables, &KNIGHT_SPAWNS);
    let single = Fixture::with_multiway(table.clone(), WildernessRules::default(), &far_multiway());
    let summed_fx = Fixture::new(table, WildernessRules::default());
    let proved = base40_input(&tables);
    let mut unproved = proved;
    unproved.set_own_damage_clear(false);
    let admitted = assess_knights(&single, &tables, proved);
    assert_eq!(admitted.verdict, Verdict::Survivable, "{}", admitted.reason);
    let refused = assess_knights(&single, &tables, unproved);
    let summed = assess_knights(&summed_fx, &tables, unproved);
    assert_eq!(refused.verdict, Verdict::Unsurvivable, "{}", refused.reason);
    assert_eq!(refused.bound.to_bits(), summed.bound.to_bits());
    assert!(admitted.bound < refused.bound);
}

#[test]
fn single_way_assessment_with_a_multiway_table_allocates_nothing_after_warmup() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = tables();
    let risk = RiskTables::build(&tables);
    // A non-empty table with cells on both sides of the route, so every
    // exposure tile is tested against the cells; seven overlapping rows
    // merge into one cluster and both bounds are evaluated.
    let cells = [
        far_multiway()[0],
        WorldTile {
            x: 200,
            z: 100,
            level: 0,
        },
        WorldTile {
            x: 40,
            z: 100,
            level: 0,
        },
    ];
    let fx = Fixture::with_multiway(
        knight_zones(&tables, &KNIGHT_SPAWNS),
        WildernessRules::default(),
        &cells,
    );
    let walk = route(90, 108);
    let mut cx = context(&fx, &risk, &tables);
    cx.permitted = true;
    let value = base40_input(&tables);
    let warm = assess(fx.route(&walk), &cx, value);
    assert_eq!(warm.plan.intervals.len(), 7, "{}", warm.reason);
    let path = fx.path(&walk);
    let mut merged = None;
    // `timeline_bound` builds the single-way schedule, then the summed one,
    // and convolves both; it uses only the warmed thread buffer.
    let allocations = allocation_counter::measure(|| {
        merged = Some(
            super::replay::timeline_bound(
                path,
                &warm.plan,
                &value,
                &cx,
                timeline::PoisonCharge::None,
            )
            .unwrap(),
        );
    });
    let (summary, chosen) = merged.unwrap();
    assert_eq!(summary.single_way_rows, 7, "the rows merged");
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
    let both = schedules(&fx, &walk, &warm.plan, &value, &tables, &risk);
    let summed = odds::death_bound(&both.summed_events, value.hp).unwrap();
    assert!(chosen.bound < summed.bound, "the single-way bound won");
    let whole = allocation_counter::measure(|| {
        std::hint::black_box(assess(fx.route(&walk), &cx, value));
    });
    assert!(whole.count_total <= 6, "{whole:?}");
    // With the death allowance added (a worn ring of recoil) the same two
    // bounds are evaluated, still without a new allocation.
    let mut ringed = value;
    ringed.set_worn_recoil_ring(true);
    let mut again = None;
    let allocations = allocation_counter::measure(|| {
        again = Some(
            super::replay::timeline_bound(
                path,
                &warm.plan,
                &ringed,
                &cx,
                timeline::PoisonCharge::None,
            )
            .unwrap(),
        );
    });
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
    let (_, with_ring) = again.unwrap();
    assert!(
        with_ring.bound >= chosen.bound,
        "the allowance never lowers the bound"
    );
    // Without the precondition the cluster is not built, and the fallback
    // (the all-summed schedule, evaluated once) allocates nothing either.
    let mut unproved = value;
    unproved.set_own_damage_clear(false);
    let mut fallback = None;
    let allocations = allocation_counter::measure(|| {
        fallback = Some(
            super::replay::timeline_bound(
                path,
                &warm.plan,
                &unproved,
                &cx,
                timeline::PoisonCharge::None,
            )
            .unwrap(),
        );
    });
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
    let (summary, summed) = fallback.unwrap();
    assert_eq!(summary.single_way_rows, 0, "nothing merged");
    assert!(
        summed.bound > chosen.bound,
        "the cluster bound is the lower"
    );
}

#[test]
fn estimate_and_multiway_view_stay_small() {
    // The view borrows the pack's cell table: one fat slice, no copy.
    assert_eq!(
        std::mem::size_of::<MultiwayView<'_>>(),
        2 * std::mem::size_of::<usize>()
    );
    // `Estimate` lives on the stack of every assessment. Measured 112 bytes
    // on arm64 with the view, 96 without it; a tripwire, not physics: raise
    // it only with a stated reason.
    assert!(
        std::mem::size_of::<Estimate<'_>>() <= 112,
        "Estimate grew to {} bytes",
        std::mem::size_of::<Estimate<'_>>()
    );
}
