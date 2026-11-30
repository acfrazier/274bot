use super::HoldWait;
use crate::admission::{self, Admission, RiskPolicy, WalkAllow, WalkRefusal};
use crate::script_runtime::NavBot;
use crate::DangerDecision;
use api::condition::{PoisonState, WindowReset};
use api::interact::Driver;
use api::snapshot::{
    GameSnapshot, HitmarkView, HitmarksView, ItemActionFamily, ItemContainer, ItemView,
    LocalPlayerView, PlayerView, SceneView, StatView, WorldStateView, WorldTile,
};
use api::ItemDefView;
use client::client::{Client, ClientConfig};
use client::io::{map_client_prot, ClientProt, ClientRevision};
use nav_planner::collision::{pack_walk, WorldCollision};
use nav_planner::router::{Leg, Route};
use nav_planner::transport::TransportGraph;
use nav_planner::world::NavWorld;
use nav_planner::zones::{Zone, ZoneClass, ZoneKind, ZoneTable};
use script::combat::risk::PoisonTest;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const ALICE: &str = "alice";
const HP: i32 = 40;
const POISON_RATE: u8 = 11;

#[derive(Default)]
struct HoldDriver {
    current: (i32, i32),
    walks: Vec<(i32, i32)>,
    sink: Sink,
}

impl Driver for HoldDriver {
    fn set_menu(&mut self, _slot: i32, _action: i32, _a: i32, _b: i32, _c: i32) {}

    fn do_action(&mut self, _slot: i32) -> bool {
        true
    }

    fn dispatch_native_menu(
        &mut self,
        snapshot: &GameSnapshot,
        target: api::interact::NativeMenuTarget<'_>,
    ) -> Result<(), api::interact::SendReason> {
        let (action, a, b, c) = match target {
            api::interact::NativeMenuTarget::NpcTalk(npc) => (
                client::client::MiniMenuAction::OP_NPC1,
                npc.index as i32,
                npc.network.x - snapshot.scene().base_x,
                npc.network.z - snapshot.scene().base_z,
            ),
            api::interact::NativeMenuTarget::Component { widget, action } => {
                (action, 0, 0, widget.component_id)
            }
        };
        self.set_menu(0, action, a, b, c);
        self.do_action(0)
            .then_some(())
            .ok_or(api::interact::SendReason::DriverRejected)
    }

    fn try_move(
        &mut self,
        _src_x: i32,
        _src_z: i32,
        dx: i32,
        dz: i32,
        _try_nearest: bool,
        _loc_width: i32,
        _loc_length: i32,
        _loc_angle: i32,
        _loc_shape: i32,
        _forceapproach: i32,
        _ty: i32,
    ) -> bool {
        self.walks.push((dx, dz));
        true
    }

    fn local_route(&self) -> Option<(i32, i32)> {
        Some(self.current)
    }

    fn build_base(&self) -> (i32, i32) {
        (0, 0)
    }

    fn loc_typecode(&self, _scene_x: i32, _scene_z: i32) -> Option<i32> {
        None
    }

    fn send_packet(&mut self, packet: &api::prot::Send) -> Result<(), api::prot::PacketError> {
        packet.write_for_revision(self.revision(), &mut self.sink)
    }

    fn login(&mut self, _username: &str, _password: &str, _reconnect: bool) -> bool {
        true
    }
}

#[derive(Default)]
struct Sink;

impl api::prot::Out for Sink {
    fn p1_enc(&mut self, _opcode: i32) {}
    fn p1(&mut self, _value: i32) {}
    fn p2(&mut self, _value: i32) {}
    fn p4(&mut self, _value: i32) {}
    fn pjstr(&mut self, _s: &str) {}
}

struct HoldRig {
    start: i32,
    route: Arc<Route>,
    world: Arc<NavWorld>,
    navs: Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    statuses: Arc<Mutex<Vec<crate::play_status::SlotStatus>>>,
    observer: Client,
    _listener: std::net::TcpListener,
    snapshot: GameSnapshot,
    driver: HoldDriver,
}

impl HoldRig {
    fn new(start: i32, safe_index: u16, accepted: bool) -> Self {
        let world = Arc::new(test_world(start, safe_index));
        let route = Arc::new(test_route(start));
        let (mut observer, listener) = outgoing_client();
        let snapshot = frame(&observer, 0, tile(start), None, None, world_width(start));
        let (combat, poison_rate) =
            admission::condition_tables(&world).expect("selected risk tables are available");
        assert_eq!(poison_rate, POISON_RATE);

        let mut bot = NavBot::default();
        bot.condition
            .session_started(0, 0, Some((combat, poison_rate)));
        bot.condition.observe_frame(&snapshot, &drain(false), false);
        if accepted {
            observe_dispatch(
                &mut bot,
                &mut observer,
                ClientProt::MOVE_GAMECLICK,
                &snapshot,
            );
        }

        let input = admission::capture(&snapshot, false, bot.condition.current(), false, None);
        assert!(
            !input.missing_facts(),
            "fixture must have complete live facts"
        );
        assert_eq!(input.poison, PoisonState::Unknown { since: 0 });
        let admission = Admission {
            decision: DangerDecision {
                permitted: false,
                policy: RiskPolicy::Avoid,
                enforce: true,
            },
            grants: nav_planner::zones::ZoneExempt::NONE,
            allow: WalkAllow::default(),
            input,
            generation: 1,
            compat_v1: false,
            escape: None,
        };
        let assessment = admission::assess(&route, &world, &admission);
        assert!(
            matches!(
                &assessment.poison_test,
                PoisonTest::WaitForClear { until_index, .. } if *until_index == safe_index
            ),
            "hold fixture assessment: {assessment:?}"
        );

        bot.route_generation = 1;
        bot.walk_request_id = 1;
        bot.requested_route = Some((
            route.dest,
            0,
            false,
            false,
            false,
            nav_planner::zones::ZoneExempt::NONE,
        ));
        bot.publish_route(
            1,
            1,
            false,
            crate::walk_plan::RouteOutcome::Routed(route.as_ref().clone()),
        );
        bot.admission = Some(Box::new(admission));
        bot.assessment = Some(assessment);
        bot.admission_pending = true;

        let driver = HoldDriver {
            current: (start, 1),
            ..Default::default()
        };
        Self {
            start,
            route,
            world,
            navs: Arc::new(crate::SharedMutex::new(HashMap::from([(
                ALICE.to_owned(),
                bot,
            )]))),
            statuses: Arc::new(Mutex::new(vec![crate::play_status::SlotStatus {
                username: ALICE.to_owned(),
                ..Default::default()
            }])),
            observer,
            _listener: listener,
            snapshot,
            driver,
        }
    }

    fn observe(&mut self, tick: u32, here: WorldTile, modal: Option<i32>, hit: Option<(i32, i32)>) {
        self.snapshot = frame(
            &self.observer,
            tick,
            here,
            modal,
            hit,
            world_width(self.start),
        );
        self.navs
            .lock()
            .unwrap()
            .get_mut(ALICE)
            .expect("nav bot")
            .condition
            .observe_frame(&self.snapshot, &drain(true), false);
    }

    fn dispatch(&mut self, packet: ClientProt) {
        let mut navs = self.navs.lock().unwrap();
        let bot = navs.get_mut(ALICE).expect("nav bot");
        observe_dispatch(bot, &mut self.observer, packet, &self.snapshot);
    }

    fn pump(&mut self, here: WorldTile, world_available: bool) {
        self.driver.current = (here.x, here.z);
        let world = world_available.then_some(&self.world);
        crate::script_runtime::step_nav_bot(
            &mut self.driver,
            ALICE,
            Some((here.x, here.z, here.level)),
            &self.snapshot,
            &self.navs,
            &self.statuses,
            world,
            false,
            false,
            None,
            no_reach,
        );
    }

    fn rearm(&mut self) {
        let mut navs = self.navs.lock().unwrap();
        let bot = navs.get_mut(ALICE).expect("nav bot");
        let generation = bot.route_generation.wrapping_add(1);
        let request_id = bot.walk_request_id.wrapping_add(1);
        let input = admission::capture(&self.snapshot, false, bot.condition.current(), false, None);
        let admission = Admission {
            decision: DangerDecision {
                permitted: false,
                policy: RiskPolicy::Avoid,
                enforce: true,
            },
            grants: nav_planner::zones::ZoneExempt::NONE,
            allow: WalkAllow::default(),
            input,
            generation,
            compat_v1: false,
            escape: None,
        };
        let assessment = admission::assess(&self.route, &self.world, &admission);
        assert!(matches!(
            &assessment.poison_test,
            PoisonTest::WaitForClear { .. }
        ));
        bot.route_generation = generation;
        bot.walk_request_id = request_id;
        bot.requested_route = Some((
            self.route.dest,
            0,
            false,
            false,
            false,
            nav_planner::zones::ZoneExempt::NONE,
        ));
        bot.publish_route(
            generation,
            request_id,
            false,
            crate::walk_plan::RouteOutcome::Routed(self.route.as_ref().clone()),
        );
        bot.admission = Some(Box::new(admission));
        bot.assessment = Some(assessment);
        bot.admission_pending = true;
        bot.risk_refusal = None;
    }

    fn bot(&self) -> crate::SharedMutexGuard<'_, HashMap<String, NavBot>> {
        self.navs.lock().unwrap()
    }
}

fn outgoing_client() -> (Client, std::net::TcpListener) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("fixture listener");
    let addr = listener.local_addr().expect("fixture listener address");
    let stream = client::io::ClientStream::connect(&addr.ip().to_string(), addr.port())
        .expect("fixture client stream");
    let mut client = Client::new_with_revision(
        ClientConfig {
            host: "127.0.0.1".into(),
            port: 0,
            cache_dir: String::new(),
            members: true,
            lowmem: true,
        },
        ClientRevision::R289,
    );
    client.stream = Some(stream);
    client.ingame = true;
    client.scene_state = 2;
    client.out.random = Some(client::io::Isaac::new(&[1, 2, 3, 4]));
    (client, listener)
}

fn observe_dispatch(
    bot: &mut NavBot,
    client: &mut Client,
    packet: ClientProt,
    snapshot: &GameSnapshot,
) {
    let checkpoint = bot
        .condition
        .dispatch_checkpoint(client)
        .expect("unknown condition permits packet observation");
    let selected = map_client_prot(client.revision(), packet);
    client.out.p1_enc(selected.id);
    let length = if selected.length == -1 {
        client.out.p1(5);
        5
    } else {
        selected.length
    };
    for _ in 0..length {
        client.out.p1(0);
    }
    bot.condition.observe_dispatch(client, checkpoint);
    bot.condition.observe_frame(snapshot, &drain(false), false);
}

fn no_reach() -> Arc<api::query::ReachQueryView> {
    Arc::new(api::query::ReachQueryView::unavailable())
}

fn drain(player_info: bool) -> host::DrainResult {
    host::DrainResult {
        packet_delta: u64::from(player_info),
        received_at: std::time::Instant::now(),
        npc_rows_coherent: true,
        session_changed: false,
        gens: Default::default(),
        dirty: Default::default(),
    }
}

fn tile(x: i32) -> WorldTile {
    WorldTile { x, z: 1, level: 0 }
}

fn world_width(start: i32) -> usize {
    usize::try_from(start + 101).expect("positive fixture width")
}

fn test_route(start: i32) -> Route {
    Route {
        legs: vec![Leg::Walk {
            tiles: (start..=start + 100).map(tile).collect(),
        }],
        dest: tile(start + 100),
        ticks: 100.0,
    }
}

fn test_world(start: i32, safe_index: u16) -> NavWorld {
    let width = world_width(start);
    let (walk, blocked) = pack_walk(&vec![0; width * 3 * 4]);
    let collision = WorldCollision {
        origin: WorldTile {
            x: 0,
            z: 0,
            level: 0,
        },
        width,
        height: 3,
        walk,
        blocked,
        flags: None,
    };
    let combat = script::combat::guard::shared_tables().expect("revision 289 combat facts");
    let npc = combat
        .selected()
        .npc_by_config("icewarrior")
        .expect("revision 289 ice warrior facts");
    let kind = ZoneKind::new("ice-warrior", "Ice warrior", npc.id, 57, false, false);
    // The Ice warrior's six-tile backward envelope must end after the
    // requested retreat tile, not include that tile in the crossing.
    let zone = Zone::npc(
        tile(start + i32::from(safe_index) + 7),
        0,
        ZoneClass::Always,
        u16::MAX,
        0,
    );
    let mut graph = TransportGraph::default();
    graph.zones = Some(
        ZoneTable::from_parts(
            vec![zone],
            vec![kind],
            Vec::new(),
            Vec::new(),
            Vec::new(),
            collision.origin,
            width as u32,
            3,
            &graph.wilderness,
        )
        .expect("valid one-zone corridor"),
    );
    NavWorld::from_parts(collision, graph, Vec::new())
}

fn frame(
    observer: &Client,
    tick: u32,
    here: WorldTile,
    modal: Option<i32>,
    hit: Option<(i32, i32)>,
    width: usize,
) -> GameSnapshot {
    let mut snapshot = GameSnapshot::new();
    snapshot.rebuild(observer);
    assert!(
        snapshot.attached(),
        "fixture frames must be backed by a connected observer"
    );
    snapshot.seed_ingame(2);
    snapshot.seed_world(WorldStateView::default());
    snapshot.seed_tile(here);
    snapshot.seed_tick(tick);
    snapshot.seed_local_player(LocalPlayerView {
        player: PlayerView {
            index: 0,
            actor: api::snapshot::ActorView {
                name: None,
                actions: Vec::new(),
                tile: here,
                distance: 0,
                animation: -1,
                animation_frame: 0,
                pose_animation: -1,
                orientation: 0,
                target_orientation: 0,
                overhead_text: None,
                spot_animation: -1,
                spot_animation_stamp: 0,
                health: HP,
                total_health: HP,
                face_entity: -1,
                target: None,
                moving: false,
                running: false,
                in_combat: false,
            },
            network: here,
            combat_level: 3,
            skill_level: 1,
            headicons: 0,
            weapon: None,
        },
        energy: 100,
        weight: 0,
        animation_update: None,
    });
    snapshot.seed_equipment(Vec::new());
    snapshot.seed_inventory(Vec::new(), 28);
    snapshot.seed_inventory_packet_generations(Some(0), None);
    snapshot.seed_stats(vec![
        StatView {
            index: 3,
            name: "Hitpoints".into(),
            effective: HP,
            base: HP,
            xp: 0,
            used: true,
        },
        StatView {
            index: 1,
            name: "Defence".into(),
            effective: 1,
            base: 1,
            xp: 0,
            used: true,
        },
        StatView {
            index: 5,
            name: "Prayer".into(),
            effective: 1,
            base: 1,
            xp: 0,
            used: true,
        },
    ]);
    snapshot.seed_varps(vec![api::snapshot::VarpView {
        index: 173,
        value: 0,
    }]);
    let mut marks = [HitmarkView {
        kind: 0,
        value: 0,
        cycle: -1,
    }; 4];
    let loop_cycle = tick as i32;
    if let Some((kind, value)) = hit {
        marks[0] = HitmarkView {
            kind,
            value,
            cycle: 100 + loop_cycle,
        };
    }
    snapshot.seed_hitmarks(HitmarksView { marks, loop_cycle });
    snapshot.seed_main_modal(modal.unwrap_or(-1), Vec::new());
    snapshot.seed_chat_modal(-1, Vec::new());
    snapshot.seed_scene(SceneView {
        available: true,
        base_x: 0,
        base_z: 0,
        level: 0,
        width: width as i32,
        height: 3,
        collision_flags: vec![0; width * 3],
    });
    snapshot
}

#[test]
fn poison_hold_full_window_waits_31_and_resumes_only_after_clear() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut rig = HoldRig::new(0, 0, true);
    rig.pump(tile(0), true);
    {
        let navs = rig.bot();
        let hold = navs[ALICE].poison_hold.as_ref().expect("published hold");
        let wait = hold.wait.expect("at the retreat tile");
        assert_eq!(hold.until_index, 0);
        assert_eq!(wait.started, 0);
        assert_eq!(wait.deadline.wrapping_sub(wait.started), 31);
        assert!(
            rig.driver.walks.is_empty(),
            "accepted movement needs no stand click"
        );
    }

    for tick in 1..=30 {
        rig.observe(tick, tile(0), None, None);
        rig.pump(tile(0), true);
        let navs = rig.bot();
        let hold = navs[ALICE].poison_hold.as_ref().expect("hold until clear");
        assert_eq!(hold.wait.unwrap().deadline, 31);
        assert!(
            rig.driver.walks.is_empty(),
            "no hop while poison is unresolved"
        );
    }
    rig.observe(31, tile(0), None, None);
    assert_eq!(
        rig.bot()[ALICE].condition.current().unwrap().poison,
        PoisonState::Clear
    );
    rig.pump(tile(0), true);
    let navs = rig.bot();
    assert!(navs[ALICE].poison_hold.is_none());
    assert!(navs[ALICE].risk_refusal.is_none());
    assert!(matches!(
        &navs[ALICE].assessment.as_ref().unwrap().poison_test,
        PoisonTest::PassesCharged { .. } | PoisonTest::NotNeeded
    ));
    assert!(
        !rig.driver.walks.is_empty(),
        "follow resumes after the clear fact"
    );
}

#[test]
fn poison_hold_gap_during_wait_reaches_clear_without_another_click() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut rig = HoldRig::new(0, 0, true);
    rig.pump(tile(0), true);
    for tick in std::iter::once(1).chain(3..=34) {
        rig.observe(tick, tile(0), None, None);
        rig.pump(tile(0), true);
        let navs = rig.bot();
        assert!(
            navs[ALICE].risk_refusal.is_none(),
            "a missed update must not end the hold at tick {tick}"
        );
        if tick < 34 {
            assert!(navs[ALICE].poison_hold.is_some());
            assert!(rig.driver.walks.is_empty(), "no hop before Clear");
        }
    }
    let navs = rig.bot();
    assert_eq!(
        navs[ALICE].condition.current().unwrap().poison,
        PoisonState::Clear
    );
    assert!(navs[ALICE].poison_hold.is_none());
    assert!(!rig.driver.walks.is_empty(), "Clear resumes the walk");
}

#[test]
fn poison_hold_gap_at_initial_deadline_can_clear_at_tick_62() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut rig = HoldRig::new(0, 0, true);
    rig.pump(tile(0), true);
    for tick in (1..=29).chain(31..=62) {
        rig.observe(tick, tile(0), None, None);
        rig.pump(tile(0), true);
        let navs = rig.bot();
        assert!(navs[ALICE].risk_refusal.is_none(), "tick {tick}");
        if tick < 62 {
            assert!(navs[ALICE].poison_hold.is_some());
            assert!(rig.driver.walks.is_empty());
        }
    }
    let navs = rig.bot();
    assert_eq!(
        navs[ALICE].condition.current().unwrap().poison,
        PoisonState::Clear
    );
    assert!(navs[ALICE].poison_hold.is_none());
    assert!(!rig.driver.walks.is_empty());
}

#[test]
fn poison_hold_missed_deadline_update_clears_or_refuses_by_tick_63() {
    if !api::test_support::game_data_available() {
        return;
    }
    for settles in [true, false] {
        let mut rig = HoldRig::new(0, 0, true);
        rig.pump(tile(0), true);
        for tick in (1..=30).chain(32..=63) {
            if !settles && tick > 32 && tick < 63 && tick % 2 == 1 {
                continue;
            }
            rig.observe(tick, tile(0), None, None);
            rig.pump(tile(0), true);
            let navs = rig.bot();
            if tick < 63 {
                assert!(
                    navs[ALICE].risk_refusal.is_none(),
                    "tick {tick}, refusal={:?}",
                    navs[ALICE].risk_refusal
                );
                assert!(navs[ALICE].poison_hold.is_some());
                assert!(rig.driver.walks.is_empty(), "no hop before Clear");
            }
        }
        let navs = rig.bot();
        assert!(navs[ALICE].poison_hold.is_none());
        if settles {
            assert_eq!(
                navs[ALICE].condition.current().unwrap().poison,
                PoisonState::Clear
            );
            assert!(navs[ALICE].risk_refusal.is_none());
            assert!(!rig.driver.walks.is_empty());
        } else {
            assert!(matches!(
                navs[ALICE].risk_refusal.as_deref().map(|entry| &entry.1),
                Some(WalkRefusal::PoisonUnsettled {
                    waited: 63,
                    cause: WindowReset::FrameGap,
                })
            ));
            assert!(navs[ALICE].route.is_none());
            assert!(rig.driver.walks.is_empty());
        }
    }
}

#[test]
fn poison_hold_repeated_gaps_refuse_with_last_detail_by_tick_62() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut rig = HoldRig::new(0, 0, true);
    rig.pump(tile(0), true);
    for tick in (1..=29).chain((31..=61).step_by(2)).chain([62]) {
        rig.observe(tick, tile(0), None, None);
        rig.pump(tile(0), true);
        assert!(rig.driver.walks.is_empty(), "no hop before Clear");
        if tick < 62 {
            assert!(rig.bot()[ALICE].risk_refusal.is_none(), "tick {tick}");
        }
    }
    let navs = rig.bot();
    assert!(matches!(
        navs[ALICE].risk_refusal.as_deref().map(|entry| &entry.1),
        Some(WalkRefusal::PoisonUnsettled {
            waited: 62,
            cause: WindowReset::FrameGap,
        })
    ));
    assert!(navs[ALICE].route.is_none());
    assert!(navs[ALICE].poison_hold.is_none());
}

#[test]
fn poison_hold_gap_then_relog_does_not_admit_stale_acceptance() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut rig = HoldRig::new(0, 0, true);
    rig.observe(1, tile(0), None, None);
    rig.observe(3, tile(0), None, None);
    assert!(
        rig.bot()[ALICE]
            .condition
            .current()
            .unwrap()
            .poison_window
            .unwrap()
            .accepted
    );
    let tables = admission::condition_tables(&rig.world).unwrap();
    rig.navs
        .lock()
        .unwrap()
        .get_mut(ALICE)
        .unwrap()
        .condition
        .session_started(3, 0, Some(tables));
    // Skip tick 4 so the first update after the relog is a frame gap: an
    // incomplete-fact reset at tick 4 would clear acceptance on its own.
    rig.observe(5, tile(0), None, None);
    rig.pump(tile(0), true);
    for tick in 6..=36 {
        rig.observe(tick, tile(0), None, None);
        let fact = *rig.bot()[ALICE].condition.current().unwrap();
        assert!(matches!(fact.poison, PoisonState::Unknown { .. }));
        assert!(!fact.poison_window.unwrap().accepted);
        rig.pump(tile(0), true);
    }
    assert_eq!(
        rig.driver.walks,
        vec![(0, 1)],
        "only the new session's stand click is requested, never an exposed hop"
    );
    let navs = rig.bot();
    assert!(matches!(
        navs[ALICE].risk_refusal.as_deref().map(|entry| &entry.1),
        Some(WalkRefusal::PoisonUnsettled { waited: 31, .. })
    ));
    assert!(navs[ALICE].route.is_none());
}

#[test]
fn poison_hold_partial_window_waits_the_remainder() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut rig = HoldRig::new(0, 0, true);
    for tick in 1..=13 {
        rig.observe(tick, tile(0), None, None);
    }
    let window = rig.bot()[ALICE]
        .condition
        .current()
        .unwrap()
        .poison_window
        .unwrap();
    assert_eq!(window.remaining, 18);

    rig.pump(tile(0), true);
    let wait = rig.bot()[ALICE].poison_hold.as_ref().unwrap().wait.unwrap();
    assert_eq!(wait.started, 13);
    assert_eq!(wait.deadline, 31);
    for tick in 14..=31 {
        rig.observe(tick, tile(0), None, None);
        rig.pump(tile(0), true);
    }
    let navs = rig.bot();
    assert_eq!(
        navs[ALICE].condition.current().unwrap().poison,
        PoisonState::Clear
    );
    assert!(navs[ALICE].poison_hold.is_none());
    assert!(navs[ALICE].risk_refusal.is_none());
}

#[test]
fn poison_hold_sends_no_hop_into_exposure() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut rig = HoldRig::new(40, 0, true);
    rig.pump(tile(40), true);
    {
        let navs = rig.bot();
        let hold = navs[ALICE].poison_hold.as_ref().expect("published hold");
        assert_eq!(hold.until_index, 0);
        assert_eq!(hold.wait.unwrap().deadline, 31);
    }
    assert!(rig.driver.walks.is_empty());

    for tick in 1..=30 {
        rig.observe(tick, tile(40), None, None);
        rig.pump(tile(40), true);
        assert!(
            rig.driver.walks.is_empty(),
            "route cannot enter the zone during hold"
        );
    }
    assert!(rig.driver.walks.iter().all(|&(x, _)| x <= 40));
    rig.observe(31, tile(40), None, None);
    rig.pump(tile(40), true);
    assert!(rig.driver.walks.iter().any(|&(x, _)| x > 40));
}

#[test]
fn poison_long_approach_clears_without_a_stop() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut rig = HoldRig::new(0, 40, true);
    rig.pump(tile(0), true);
    {
        let navs = rig.bot();
        let hold = navs[ALICE]
            .poison_hold
            .as_ref()
            .expect("published approach hold");
        assert_eq!(hold.until_index, 40);
        assert!(hold.wait.is_none(), "approach does not start the wait");
    }

    for tick in 1..=30 {
        rig.observe(tick, tile(tick as i32), None, None);
        rig.pump(tile(tick as i32), true);
        if let Some(hold) = rig.bot()[ALICE].poison_hold.as_ref() {
            assert!(
                hold.wait.is_none(),
                "approach must not spend clear ticks waiting"
            );
        }
    }
    rig.observe(31, tile(31), None, None);
    rig.pump(tile(31), true);
    let navs = rig.bot();
    assert_eq!(
        navs[ALICE].condition.current().unwrap().poison,
        PoisonState::Clear
    );
    assert!(navs[ALICE].poison_hold.is_none());
    assert!(navs[ALICE].risk_refusal.is_none());
}

#[test]
fn poison_door_interaction_restarts_the_window_at_tick_20() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut rig = HoldRig::new(0, 40, true);
    rig.pump(tile(0), true);
    for tick in 1..=20 {
        rig.observe(tick, tile(tick as i32), None, None);
        if tick == 20 {
            rig.dispatch(ClientProt::OPLOC1);
            let window = rig.bot()[ALICE]
                .condition
                .current()
                .unwrap()
                .poison_window
                .unwrap();
            assert_eq!(window.remaining, 31);
            assert!(window.accepted);
            assert_eq!(window.last_reset, WindowReset::Interaction);
        }
        rig.pump(tile(tick as i32), true);
    }
    for tick in 21..=40 {
        rig.observe(tick, tile(tick as i32), None, None);
        rig.pump(tile(tick as i32), true);
    }
    let navs = rig.bot();
    let hold = navs[ALICE]
        .poison_hold
        .as_ref()
        .expect("still held at retreat");
    assert_eq!(hold.until_index, 40);
    assert_eq!(hold.wait.unwrap().started, 40);
    assert_eq!(hold.wait.unwrap().deadline, 51);
    assert_eq!(
        navs[ALICE]
            .condition
            .current()
            .unwrap()
            .poison_window
            .unwrap()
            .remaining,
        11
    );
}

#[test]
fn poison_hold_sends_one_stand_click_when_movement_was_not_accepted() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut rig = HoldRig::new(0, 0, false);
    rig.pump(tile(0), true);
    {
        let navs = rig.bot();
        let hold = navs[ALICE].poison_hold.as_ref().expect("published hold");
        assert!(hold.stand_sent);
        assert_eq!(hold.wait.unwrap().deadline, 31);
    }
    assert_eq!(rig.driver.walks.len(), 1);

    rig.dispatch(ClientProt::MOVE_GAMECLICK);
    rig.observe(1, tile(0), None, None);
    rig.pump(tile(0), true);
    assert_eq!(rig.driver.walks.len(), 1, "stand click is one-shot");
    assert!(rig.bot()[ALICE].poison_hold.as_ref().unwrap().stand_sent);
}

#[test]
fn poison_hold_reassesses_a_kind_two_hit_as_poisoned() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut rig = HoldRig::new(0, 0, true);
    rig.pump(tile(0), true);
    assert!(rig.bot()[ALICE]
        .poison_hold
        .as_ref()
        .unwrap()
        .wait
        .is_some());

    rig.observe(1, tile(0), None, Some((2, i32::from(POISON_RATE))));
    rig.pump(tile(0), true);
    let navs = rig.bot();
    assert!(matches!(
        navs[ALICE].condition.current().unwrap().poison,
        PoisonState::Poisoned {
            per_tick: POISON_RATE,
            ..
        }
    ));
    assert_eq!(
        navs[ALICE].assessment.as_ref().unwrap().input.poison,
        navs[ALICE].condition.current().unwrap().poison
    );
    assert!(navs[ALICE].poison_hold.is_none());
    assert!(matches!(
        navs[ALICE].risk_refusal.as_deref().map(|entry| &entry.1),
        Some(WalkRefusal::Unsurvivable)
    ));
}

#[test]
fn poison_hold_reset_ends_at_deadline_and_retry_gets_a_new_hold() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut rig = HoldRig::new(0, 0, true);
    rig.pump(tile(0), true);
    for tick in 1..=31 {
        rig.observe(tick, tile(0), (tick == 5).then_some(123), None);
        rig.pump(tile(0), true);
    }
    {
        let navs = rig.bot();
        assert!(matches!(
            navs[ALICE].risk_refusal.as_deref().map(|entry| &entry.1),
            Some(WalkRefusal::PoisonUnsettled { .. })
        ));
        assert!(navs[ALICE].poison_hold.is_none());
        assert!(navs[ALICE].route.is_none());
        assert_eq!(
            navs[ALICE]
                .condition
                .current()
                .unwrap()
                .poison_window
                .unwrap()
                .last_reset,
            WindowReset::Modal
        );
    }

    rig.observe(32, tile(0), None, None);
    assert_eq!(
        rig.bot()[ALICE]
            .condition
            .current()
            .unwrap()
            .poison_window
            .unwrap()
            .remaining,
        4
    );
    rig.rearm();
    rig.pump(tile(0), true);
    let navs = rig.bot();
    let hold = navs[ALICE]
        .poison_hold
        .as_ref()
        .expect("retry hold installed");
    let wait: HoldWait = hold.wait.expect("retry starts the new remainder");
    assert_eq!(wait.started, 32);
    assert_eq!(wait.deadline, 36);
}

#[test]
fn known_clear_or_poisoned_fact_with_no_world_never_becomes_unsettled() {
    if !api::test_support::game_data_available() {
        return;
    }
    let mut clear = HoldRig::new(0, 0, true);
    clear.pump(tile(0), true);
    for tick in 1..=30 {
        clear.observe(tick, tile(0), None, None);
        clear.pump(tile(0), true);
    }
    clear.observe(31, tile(0), None, None);
    assert_eq!(
        clear.bot()[ALICE].condition.current().unwrap().poison,
        PoisonState::Clear
    );
    assert!(clear.bot()[ALICE]
        .poison_hold
        .as_ref()
        .unwrap()
        .wait
        .is_some());
    clear.pump(tile(0), false);
    assert!(!matches!(
        clear.bot()[ALICE]
            .risk_refusal
            .as_deref()
            .map(|entry| &entry.1),
        Some(WalkRefusal::PoisonUnsettled { .. })
    ));

    let mut poisoned = HoldRig::new(0, 0, true);
    poisoned.pump(tile(0), true);
    assert!(poisoned.bot()[ALICE]
        .poison_hold
        .as_ref()
        .unwrap()
        .wait
        .is_some());
    poisoned.observe(1, tile(0), None, Some((2, i32::from(POISON_RATE))));
    assert!(matches!(
        poisoned.bot()[ALICE].condition.current().unwrap().poison,
        PoisonState::Poisoned { .. }
    ));
    poisoned.pump(tile(0), false);
    assert!(!matches!(
        poisoned.bot()[ALICE]
            .risk_refusal
            .as_deref()
            .map(|entry| &entry.1),
        Some(WalkRefusal::PoisonUnsettled { .. })
    ));
}
/// The own-damage precondition of the single-way cluster bound
/// (`RiskInput::own_damage_clear`) reaches the admission input from
/// observation alone, in three parts (`OwnActivity`): the quest list proves
/// that no cannon is placed, the observer's quiet clock proves that no hit of
/// the account is still queued (10 ticks), and the poison clock proves that no
/// poison runs (910 ticks, only after a poison-capable weapon or ammunition
/// was worn at a hit, is worn now, or was worn or carried at the session's
/// first frame).
#[test]
fn the_quest_list_and_the_observer_clocks_prove_the_own_damage_precondition() {
    if !api::test_support::game_data_available() {
        return;
    }
    const RED: i32 = 0xF80000;
    const GREEN: i32 = 0x00F800;
    let world = Arc::new(test_world(0, 0));
    let (combat, poison_rate) =
        admission::condition_tables(&world).expect("selected risk tables are available");
    let id = |alias: &str| combat.selected().item_by_alias(alias).expect(alias).id;
    let (plain, poisoned, poisoned_ammo) = (
        id("bronze_dagger"),
        id("bronze_dagger_p"),
        id("iron_arrow_p"),
    );
    let (observer, _listener) = outgoing_client();
    let window = script::combat::risk::consts::OWN_POISON_WINDOW;
    let queue = script::combat::risk::consts::OWN_DAMAGE_QUEUE_TICKS;
    let item = |obj: i32, container: ItemContainer, slot: i32| ItemView {
        def: ItemDefView {
            id: obj,
            name: None,
            stackable: false,
            members: false,
            base_value: 0,
            noted: false,
            certificate_link: -1,
            certificate_template: -1,
        },
        container,
        action_family: ItemActionFamily::None,
        slot,
        count: 1,
        actions: Vec::new(),
        component_id: -1,
    };
    // `worn` is the weapon in the right hand, `carried` an inventory item.
    let snapshot_at = |tick: u32, xp: i32, cannon: i32, worn: Option<i32>, carried: Option<i32>| {
        let mut snapshot = frame(&observer, tick, tile(0), None, None, world_width(0));
        let mut stats = snapshot.stats().to_vec();
        for row in &mut stats {
            if row.index == 1 {
                row.xp = xp;
            }
        }
        for (index, name) in [(0, "Attack"), (2, "Strength"), (4, "Ranged"), (6, "Magic")] {
            stats.push(StatView {
                index,
                name: name.into(),
                effective: 1,
                base: 1,
                xp,
                used: true,
            });
        }
        snapshot.seed_stats(stats);
        snapshot.seed_equipment(
            worn.map(|obj| item(obj, ItemContainer::Equipment, 3))
                .into_iter()
                .collect(),
        );
        snapshot.seed_inventory(
            carried
                .map(|obj| item(obj, ItemContainer::Inventory, 0))
                .into_iter()
                .collect(),
            28,
        );
        snapshot.seed_quest_statuses(
            vec![api::snapshot::QuestStatusView {
                component_id: 1,
                name: "Dwarf Cannon".into(),
                colour: cannon,
            }],
            true,
        );
        snapshot
    };
    let new_bot = || {
        let mut bot = NavBot::default();
        bot.condition
            .session_started(0, 0, Some((combat.clone(), poison_rate)));
        bot
    };
    let clear = |bot: &NavBot, snapshot: &GameSnapshot| {
        admission::capture(snapshot, false, bot.condition.current(), false, None).own_damage_clear()
    };
    let observe = |bot: &mut NavBot, snapshot: &GameSnapshot| {
        bot.condition.observe_frame(snapshot, &drain(true), false);
    };

    // An account that never hit, with the cannon quest not complete: proved
    // at once, and by its stats alone when there is no condition fact.
    let mut bot = new_bot();
    let first = snapshot_at(0, 0, RED, Some(poisoned), None);
    observe(&mut bot, &first);
    assert_eq!(bot.condition.current().unwrap().quiet_since, Some(0));
    assert!(clear(&bot, &first));
    assert!(admission::capture(&first, false, None, false, None).own_damage_clear());
    // A completed quest may have placed a cannon: unproved for any account.
    assert!(!clear(
        &bot,
        &snapshot_at(0, 0, GREEN, Some(poisoned), None)
    ));

    // Queued hits and a harness-seeded account. Combat XP set at the session
    // start (setstat) with no poison-capable item worn or carried: proved
    // once the XP has been still for the queue ticks, with no 910-tick wait.
    // A later change (another setstat, or a hit) restarts only the queue
    // clock.
    let mut bot = new_bot();
    let seeded = snapshot_at(0, 5000, RED, Some(plain), None);
    observe(&mut bot, &seeded);
    assert_eq!(bot.condition.current().unwrap().poison_armed_at, None);
    assert!(!clear(&bot, &seeded), "the first frame: no quiet time yet");
    let nine = snapshot_at(queue - 1, 5000, RED, Some(plain), None);
    observe(&mut bot, &nine);
    assert!(!clear(&bot, &nine));
    let ten = snapshot_at(queue, 5000, RED, Some(plain), None);
    observe(&mut bot, &ten);
    assert!(clear(&bot, &ten), "10 quiet ticks prove no queued hit");
    // A condition fact of another tick is stale and proves nothing.
    assert!(!clear(
        &bot,
        &snapshot_at(queue + 1, 5000, RED, Some(plain), None)
    ));
    // The hit is seen one tick after the previous observation, so both frames
    // bound the equipment (a longer gap would not, see below).
    let hit_tick = queue + 1;
    let hit = snapshot_at(hit_tick, 5040, RED, Some(plain), None);
    observe(&mut bot, &hit);
    assert_eq!(bot.condition.current().unwrap().quiet_since, Some(hit_tick));
    assert_eq!(
        bot.condition.current().unwrap().poison_armed_at,
        None,
        "a hit with a plain weapon arms no poison"
    );
    assert!(!clear(&bot, &hit));
    let settled = snapshot_at(hit_tick + queue, 5040, RED, Some(plain), None);
    observe(&mut bot, &settled);
    assert!(clear(&bot, &settled));

    // A poison-capable weapon worn at the first frame: poison from an earlier
    // session can still run for the whole window, and worn now also demands
    // that the XP stayed still for it. The window passes at tick `window`.
    for (label, worn, carried) in [
        ("worn dagger", Some(poisoned), None),
        ("worn ammunition", Some(poisoned_ammo), None),
    ] {
        let mut bot = new_bot();
        let start = snapshot_at(0, 5000, RED, worn, carried);
        observe(&mut bot, &start);
        assert_eq!(
            bot.condition.current().unwrap().poison_armed_at,
            Some(0),
            "{label}"
        );
        for tick in [queue, 300, window - 1] {
            let later = snapshot_at(tick, 5000, RED, worn, carried);
            observe(&mut bot, &later);
            assert!(!clear(&bot, &later), "{label} at {tick}");
        }
        let later = snapshot_at(window, 5000, RED, worn, carried);
        observe(&mut bot, &later);
        assert!(clear(&bot, &later), "{label} at {window}");
    }
    // Carried only (not worn) at the first frame: the same session-start
    // window, and it ends at tick `window` without a quiet demand beyond it.
    let mut bot = new_bot();
    observe(
        &mut bot,
        &snapshot_at(0, 5000, RED, Some(plain), Some(poisoned)),
    );
    assert_eq!(bot.condition.current().unwrap().poison_armed_at, Some(0));
    let carried_early = snapshot_at(queue, 5000, RED, Some(plain), Some(poisoned));
    observe(&mut bot, &carried_early);
    assert!(!clear(&bot, &carried_early));
    let carried_late = snapshot_at(window, 5000, RED, Some(plain), Some(poisoned));
    observe(&mut bot, &carried_late);
    assert!(clear(&bot, &carried_late));

    // A weapon taken up later, without a hit: nothing is armed, but wearing
    // it demands the whole quiet window.
    let mut bot = new_bot();
    observe(&mut bot, &snapshot_at(0, 5000, RED, Some(plain), None));
    let wielded = snapshot_at(100, 5000, RED, Some(poisoned), None);
    observe(&mut bot, &wielded);
    assert_eq!(bot.condition.current().unwrap().poison_armed_at, None);
    assert!(!clear(&bot, &wielded), "worn now: the 910 ticks apply");
    let wielded_long = snapshot_at(window, 5000, RED, Some(poisoned), None);
    observe(&mut bot, &wielded_long);
    assert!(clear(&bot, &wielded_long), "quiet for the whole window");
    // A hit with it arms the poison clock; putting it away leaves the
    // window running from the hit, and its end clears the account.
    let mut bot = new_bot();
    observe(&mut bot, &snapshot_at(0, 5000, RED, Some(plain), None));
    observe(&mut bot, &snapshot_at(100, 5000, RED, Some(poisoned), None));
    let poisoning_hit = snapshot_at(120, 5040, RED, Some(poisoned), None);
    observe(&mut bot, &poisoning_hit);
    assert_eq!(bot.condition.current().unwrap().poison_armed_at, Some(120));
    let away = snapshot_at(130, 5040, RED, Some(plain), None);
    observe(&mut bot, &away);
    assert!(!clear(&bot, &away), "poison from the hit can still run");
    let almost = snapshot_at(120 + window - 1, 5040, RED, Some(plain), None);
    observe(&mut bot, &almost);
    assert!(!clear(&bot, &almost));
    let over = snapshot_at(120 + window, 5040, RED, Some(plain), None);
    observe(&mut bot, &over);
    assert!(clear(&bot, &over));
    // The weapon was worn in the frame before the hit frame and gone in it:
    // the hit may have used it.
    let mut bot = new_bot();
    observe(&mut bot, &snapshot_at(0, 5000, RED, Some(plain), None));
    observe(&mut bot, &snapshot_at(200, 5000, RED, Some(poisoned), None));
    let swapped = snapshot_at(201, 5040, RED, Some(plain), None);
    observe(&mut bot, &swapped);
    assert_eq!(bot.condition.current().unwrap().poison_armed_at, Some(201));
    assert!(!clear(&bot, &swapped));
    // Unknown history stays unproved. A poisoned weapon is worn and the XP
    // changes in a frame that cannot be read (no inventory); the complete
    // frames after it show a plain set. The recovered frame must still arm
    // the poison clock, so ten quiet ticks do not prove the account.
    let incomplete_at = |tick: u32, xp: i32, worn: Option<i32>| {
        let mut snapshot = snapshot_at(tick, xp, RED, worn, None);
        snapshot.seed_inventory(Vec::new(), 0);
        snapshot
    };
    let mut bot = new_bot();
    observe(&mut bot, &snapshot_at(0, 5000, RED, Some(plain), None));
    let hidden = incomplete_at(100, 5040, Some(poisoned));
    observe(&mut bot, &hidden);
    assert!(bot.condition.current().is_none(), "the frame is incomplete");
    let recovered = snapshot_at(101, 5040, RED, Some(plain), None);
    observe(&mut bot, &recovered);
    assert_eq!(bot.condition.current().unwrap().quiet_since, Some(101));
    assert_eq!(
        bot.condition.current().unwrap().poison_armed_at,
        Some(101),
        "an XP change after an unobserved gap arms the poison clock"
    );
    let quiet = snapshot_at(111, 5040, RED, Some(plain), None);
    observe(&mut bot, &quiet);
    assert!(!clear(&bot, &quiet), "ten quiet ticks do not prove it");
    let after_window = snapshot_at(101 + window - 1, 5040, RED, Some(plain), None);
    observe(&mut bot, &after_window);
    assert!(!clear(&bot, &after_window));
    let window_over = snapshot_at(101 + window, 5040, RED, Some(plain), None);
    observe(&mut bot, &window_over);
    assert!(clear(&bot, &window_over));
    // Unknown history across coalesced updates. Both frames are complete and
    // plain, but the observed tick jumped by more than one (100 here): the
    // client may have processed several packets before the observation, and
    // the equipment in between is unknown. The XP change arms the poison clock.
    let mut bot = new_bot();
    observe(&mut bot, &snapshot_at(0, 5000, RED, Some(plain), None));
    let coalesced = snapshot_at(101, 5040, RED, Some(plain), None);
    observe(&mut bot, &coalesced);
    assert_eq!(bot.condition.current().unwrap().quiet_since, Some(101));
    assert_eq!(
        bot.condition.current().unwrap().poison_armed_at,
        Some(101),
        "an XP change across a multi-tick gap arms the poison clock"
    );
    let coalesced_quiet = snapshot_at(111, 5040, RED, Some(plain), None);
    observe(&mut bot, &coalesced_quiet);
    assert!(
        !clear(&bot, &coalesced_quiet),
        "ten quiet ticks do not prove it"
    );
    let coalesced_before = snapshot_at(101 + window - 1, 5040, RED, Some(plain), None);
    observe(&mut bot, &coalesced_before);
    assert!(!clear(&bot, &coalesced_before));
    let coalesced_over = snapshot_at(101 + window, 5040, RED, Some(plain), None);
    observe(&mut bot, &coalesced_over);
    assert!(clear(&bot, &coalesced_over));
    // The smallest gap that counts: two ticks.
    let mut bot = new_bot();
    observe(&mut bot, &snapshot_at(100, 5000, RED, Some(plain), None));
    observe(&mut bot, &snapshot_at(102, 5040, RED, Some(plain), None));
    assert_eq!(bot.condition.current().unwrap().poison_armed_at, Some(102));
    // The same change between consecutive observed ticks keeps the queued-hit
    // rule: a plain weapon arms nothing, and ten quiet ticks clear.
    let mut bot = new_bot();
    observe(&mut bot, &snapshot_at(0, 5000, RED, Some(plain), None));
    observe(&mut bot, &snapshot_at(100, 5000, RED, Some(plain), None));
    let consecutive = snapshot_at(101, 5040, RED, Some(plain), None);
    observe(&mut bot, &consecutive);
    assert_eq!(bot.condition.current().unwrap().quiet_since, Some(101));
    assert_eq!(bot.condition.current().unwrap().poison_armed_at, None);
    let consecutive_quiet = snapshot_at(111, 5040, RED, Some(plain), None);
    observe(&mut bot, &consecutive_quiet);
    assert!(clear(&bot, &consecutive_quiet), "ten quiet ticks prove it");
    // A multi-tick gap with no XP change arms nothing.
    let mut bot = new_bot();
    observe(&mut bot, &snapshot_at(0, 5000, RED, Some(plain), None));
    let gap_only = snapshot_at(queue + 50, 5000, RED, Some(plain), None);
    observe(&mut bot, &gap_only);
    assert_eq!(bot.condition.current().unwrap().poison_armed_at, None);
    assert!(clear(&bot, &gap_only));
    // An incomplete frame with no XP change across it arms nothing.
    let mut bot = new_bot();
    observe(&mut bot, &snapshot_at(0, 5000, RED, Some(plain), None));
    observe(&mut bot, &incomplete_at(100, 5000, Some(plain)));
    let steady = snapshot_at(101, 5000, RED, Some(plain), None);
    observe(&mut bot, &steady);
    assert_eq!(bot.condition.current().unwrap().poison_armed_at, None);
    let steady_late = snapshot_at(101 + queue, 5000, RED, Some(plain), None);
    observe(&mut bot, &steady_late);
    assert!(clear(&bot, &steady_late));
    // A new session starts a new floor.
    bot.condition.session_ended();
    bot.condition
        .session_started(1, 0, admission::condition_tables(&world));
    bot.condition.observe_frame(
        &snapshot_at(1, 90, RED, Some(plain), None),
        &drain(false),
        false,
    );
    let current = bot.condition.current().unwrap();
    assert_eq!(
        (current.quiet_since, current.poison_armed_at),
        (Some(1), None)
    );
}
