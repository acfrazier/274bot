//! LIVE: Clock Tower dungeon rat gate state rows with two disposable accounts.
//! Walker plans from real snapshots; helper pulls the real lever. Oracle checks
//! the exact gate value before every interaction send. Run with Engine A.

use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use api::interact::{self, ActionSpec, Interactions, OpTarget};
use api::snapshot::{GameSnapshot, LocLayer, WorldTile};
use host::Pump;
use host_play::{ProfileOptions, ServerProfile, SharedClientTemplate};
use nav_executor::{BlockedWhy, TravelEvent, TravelOptions, TravelOutcome, Traveller};
use nav_planner::producer;
use nav_planner::router::{find_with, FindOptions, Leg, Route};
use nav_planner::transport::{
    GraphView, Observed, Probe, SlotContent, StateValue, StateVar, TransportKind,
};
use nav_planner::world::NavWorld;
use nav_planner::world_state::WorldState;
use serde_json::{json, Value};

const GATE: WorldTile = WorldTile {
    x: 2595,
    z: 9657,
    level: 0,
};
const LEAF_TILE: WorldTile = WorldTile {
    x: 2596,
    z: 9657,
    level: 0,
};
const LEVER: WorldTile = WorldTile {
    x: 2591,
    z: 9661,
    level: 0,
};
const STAND: WorldTile = WorldTile {
    x: 2592,
    z: 9661,
    level: 0,
};
const HELPER_STAND: WorldTile = WorldTile {
    x: 2591,
    z: 9662,
    level: 0,
};
const OUTSIDE: WorldTile = WorldTile {
    x: 2596,
    z: 9657,
    level: 0,
};
const INSIDE: WorldTile = WorldTile {
    x: 2594,
    z: 9657,
    level: 0,
};
const FAR: WorldTile = WorldTile {
    x: 2562,
    z: 9655,
    level: 0,
};
const LEVER_ID: i32 = 33;
const OPEN_LEVER_ID: i32 = 35;
const CLOSED_ID: i32 = 37;
const LEAF_ID: i32 = 1541;

fn gate_var() -> StateVar {
    StateVar {
        values: Box::new([
            StateValue {
                probes: Box::new([Probe {
                    tile: GATE,
                    layer: LocLayer::Wall,
                    content: SlotContent::Loc(CLOSED_ID),
                }]),
            },
            StateValue {
                probes: Box::new([
                    Probe {
                        tile: GATE,
                        layer: LocLayer::Wall,
                        content: SlotContent::Empty,
                    },
                    Probe {
                        tile: LEAF_TILE,
                        layer: LocLayer::Wall,
                        content: SlotContent::Loc(LEAF_ID),
                    },
                ]),
            },
        ]),
    }
}

fn gate_value(snapshot: &GameSnapshot) -> Option<u8> {
    match gate_var().observe(snapshot) {
        Observed::Value(value) => Some(value),
        Observed::Unknown(_) => None,
    }
}

fn gate_observation(snapshot: &GameSnapshot) -> (Option<u8>, Option<String>) {
    match gate_var().observe(snapshot) {
        Observed::Value(value) => (Some(value), None),
        Observed::Unknown(why) => (None, Some(format!("{why:?}"))),
    }
}

fn lever_json(snapshot: &GameSnapshot) -> Value {
    let locs: Vec<Value> = snapshot
        .locs()
        .iter()
        .filter(|loc| loc.tile == LEVER)
        .map(|loc| {
            json!({
                "id": loc.id,
                "layer": format!("{:?}", loc.layer),
                "actions": loc.actions,
            })
        })
        .collect();
    let present = snapshot
        .locs()
        .iter()
        .any(|loc| loc.tile == LEVER && matches!(loc.id, LEVER_ID | OPEN_LEVER_ID));
    let settled = snapshot.loc_slot_settled(LEVER, LocLayer::WallDecoration);
    let replay = snapshot.zone_replay_complete(LEVER);
    let active = snapshot.tile_in_active_zones(LEVER);
    json!({
        "ready": present && settled && replay && active,
        "present": present,
        "settled": settled,
        "replay_complete": replay,
        "active": active,
        "locs": locs,
    })
}

fn lever_ready(snapshot: &GameSnapshot) -> bool {
    lever_json(snapshot)["ready"].as_bool() == Some(true)
}

fn live_cache_dirs() -> (Option<PathBuf>, Option<PathBuf>) {
    let cache = std::env::var_os("WORLD_CACHE_DIR")
        .or_else(|| std::env::var_os("BOT_CACHE_DIR"))
        .map(PathBuf::from);
    let unpack = std::env::var_os("CLIENT_UNPACK_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            cache.as_ref().map(|cache| {
                let version_dir = cache
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| {
                        name.len() == 16 && name.bytes().all(|byte| byte.is_ascii_hexdigit())
                    });
                if version_dir {
                    cache
                        .parent()
                        .map_or_else(|| cache.clone(), |parent| parent.to_path_buf())
                } else {
                    cache.clone()
                }
            })
        });
    (cache, unpack)
}

fn selected() -> (Arc<ServerProfile>, Arc<SharedClientTemplate>) {
    let nav_pack = PathBuf::from(
        std::env::var("WORLD_NAV_PACK")
            .expect("WORLD_NAV_PACK must point at the V21-4 R289 nav pack"),
    );
    let (cache_dir, unpack_dir) = live_cache_dirs();
    let options = ProfileOptions {
        profile: Some("local-289".into()),
        revision: Some("289".into()),
        host: Some("127.0.0.1".into()),
        port: Some(host_play::live_ports::game_port()),
        asset_host: Some("127.0.0.1".into()),
        http_port: Some(host_play::live_ports::http_port()),
        nav_pack: Some(nav_pack),
        nav_flags: std::env::var_os("WORLD_NAV_FLAGS").map(PathBuf::from),
        engine_dir: std::env::var_os("WORLD_ENGINE_DIR").map(PathBuf::from),
        cache_dir,
        unpack_dir,
        ..ProfileOptions::default()
    };
    let profile = options
        .resolve_preset(None)
        .expect("R289 local profile resolve")
        .bind()
        .expect("R289 local profile bind");
    assert_eq!(profile.profile_class(), host_play::ProfileClass::Local);
    let template = SharedClientTemplate::load(Arc::clone(&profile))
        .expect("selected R289 template and nav pack load");
    assert!(template.world().is_some(), "selected nav pack must load");
    (profile, template)
}

struct Bot {
    name: String,
    client: client::client::Client,
    snapshot: GameSnapshot,
    pump: Pump,
    traveller: Traveller,
}

impl Bot {
    fn login(template: &SharedClientTemplate, name: String, uid: i32) -> Self {
        let mut client = template
            .prepare_client(uid, true)
            .expect("prepare disposable R289 client");
        client.set_draw(false);
        client.maininit();
        assert!(
            !client.error_loading,
            "R289 client asset initialization failed"
        );
        assert!(
            interact::login(&mut client, &name, &name, false),
            "{name}: login"
        );
        let mut bot = Self {
            name,
            client,
            snapshot: GameSnapshot::new(),
            pump: Pump::new(),
            traveller: Traveller::new(),
        };
        bot.wait_for(Duration::from_secs(120), "initial scene", |s| {
            s.ingame() && s.attached() && s.scene_state() == 2 && s.tile().is_some()
        });
        bot
    }

    fn pump_once(&mut self) {
        self.client.mainloop();
        host::publish_snapshot(
            &mut self.snapshot,
            &self.client,
            self.pump.drain_client(&self.client),
        );
    }

    fn wait_for(&mut self, timeout: Duration, label: &str, ready: impl Fn(&GameSnapshot) -> bool) {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            self.pump_once();
            if ready(&self.snapshot) {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        panic!(
            "{} {label}: timed out at {:?} gate={:?}",
            self.name,
            self.snapshot.tile(),
            gate_observation(&self.snapshot)
        );
    }

    fn seed_tile(&mut self, tile: WorldTile) {
        assert!(interact::cheat(
            &mut self.client,
            &interact::tele_args(tile.level, tile.x, tile.z)
        )
        .is_sent());
        self.wait_for(Duration::from_secs(45), "teleport", |s| {
            s.ingame() && s.scene_state() == 2 && s.tile() == Some((tile.x, tile.z, tile.level))
        });
    }

    fn wait_gate(&mut self, value: u8, label: &str) {
        self.wait_for(Duration::from_secs(45), label, |s| {
            gate_value(s) == Some(value)
        });
    }

    fn pull_to(&mut self, value: u8, label: &str) {
        if gate_value(&self.snapshot) == Some(value) {
            return;
        }
        self.wait_for(Duration::from_secs(30), "lever ready", lever_ready);
        let loc = self
            .snapshot
            .locs()
            .iter()
            .find(|loc| loc.tile == LEVER && matches!(loc.id, LEVER_ID | OPEN_LEVER_ID))
            .cloned()
            .expect("visible lever");
        let result = Interactions::new(&self.snapshot, &mut self.client)
            .interact(OpTarget::Loc(&loc), ActionSpec::Label("Pull".into()));
        assert!(
            matches!(result, api::interact::SendResult::Sent { .. }),
            "{label}: {result:?}"
        );
        self.wait_for(Duration::from_secs(45), label, |s| {
            gate_value(s) == Some(value)
        });
    }

    fn ensure_closed(&mut self) {
        self.wait_for(Duration::from_secs(30), "closed gate settles", |s| {
            gate_value(s).is_some()
        });
        if gate_value(&self.snapshot) == Some(1) {
            self.pull_to(0, "close the gate");
        }
        assert_eq!(gate_value(&self.snapshot), Some(0));
    }
}

fn route_for(
    world: &Arc<NavWorld>,
    lease: &nav_planner::contract::NavLease,
    snapshot: &GameSnapshot,
    from: WorldTile,
    to: WorldTile,
) -> Route {
    let state = WorldState::from_snapshot(snapshot)
        .with_map_members(true)
        .with_loc_state(lease, snapshot);
    find_with(
        &world.collision,
        &world.graph,
        from,
        to,
        FindOptions::default(),
        &state,
    )
    .unwrap_or_else(|error| panic!("route {from:?} -> {to:?}: {error:?}"))
}

fn operate_count(route: &Route) -> usize {
    route
        .legs
        .iter()
        .filter(|leg| matches!(leg, Leg::Operate { .. }))
        .count()
}

fn route_reaches(route: &Route, tile: WorldTile) -> bool {
    route.legs.iter().any(|leg| match leg {
        Leg::Walk { tiles } => tiles.contains(&tile),
        Leg::Operate { action } => {
            action.stand == tile
                || action.at == tile
                || (action.stand.x == tile.x
                    && action.stand.z == tile.z
                    && action.stand.level == tile.level)
        }
        Leg::Transport { .. } => false,
    })
}

fn leg_json(route: &Route) -> Vec<Value> {
    route
        .legs
        .iter()
        .map(|leg| match leg {
            Leg::Walk { tiles } => json!({
                "walk": tiles.iter().map(|tile| [tile.x, tile.z, tile.level]).collect::<Vec<_>>(),
            }),
            Leg::Transport { edge } => json!({
                "transport": {
                    "loc_id": edge.loc_id,
                    "at": [edge.at.x, edge.at.z, edge.at.level],
                    "to": [edge.to.x, edge.to.z, edge.to.level],
                    "takeoff": edge.takeoff.map(|tile| [tile.x, tile.z, tile.level]),
                    "state": format!("{:?}", edge.extra.as_ref().map(|extra| &extra.conditions)),
                    "walk_through": edge.extra.as_ref().is_some_and(|extra| extra.walk_through),
                },
            }),
            Leg::Operate { action } => json!({
                "operate": {
                    "loc_id": action.loc_id,
                    "at": [action.at.x, action.at.z, action.at.level],
                    "stand": [action.stand.x, action.stand.z, action.stand.level],
                    "ticks": action.ticks,
                },
            }),
        })
        .collect()
}

#[derive(Clone, Debug)]
struct OracleObs {
    gate_value: Option<u8>,
    gate_why: Option<String>,
    lever: Value,
}

fn oracle_obs(snapshot: &GameSnapshot) -> OracleObs {
    let (gate_value, gate_why) = gate_observation(snapshot);
    OracleObs {
        gate_value,
        gate_why,
        lever: lever_json(snapshot),
    }
}

#[derive(Clone, Debug)]
struct SendRecord {
    tick: u32,
    kind: Option<TransportKind>,
    expected_id: i32,
    actual_id: i32,
    target: WorldTile,
    option: i32,
    refusal: Option<String>,
    oracle: OracleObs,
}

fn travel_options<'a>(
    world: &'a NavWorld,
    events: Rc<RefCell<Vec<String>>>,
    sends: Rc<RefCell<Vec<SendRecord>>>,
    oracle: Rc<RefCell<OracleObs>>,
) -> TravelOptions<'a> {
    TravelOptions {
        close_enough: 0,
        teleports: Some(GraphView::teleports(&world.graph)),
        edges: Some(GraphView::edges(&world.graph)),
        on_event: Some(Box::new(move |event| {
            let record = match &event {
                TravelEvent::TransportAttempt {
                    tick,
                    kind,
                    expected_id,
                    actual_id,
                    target,
                    option,
                    refusal,
                } => Some(SendRecord {
                    tick: *tick,
                    kind: Some(*kind),
                    expected_id: *expected_id,
                    actual_id: *actual_id,
                    target: *target,
                    option: *option,
                    refusal: refusal.as_ref().map(|reason| format!("{reason:?}")),
                    oracle: oracle.borrow().clone(),
                }),
                TravelEvent::OperateAttempt {
                    tick,
                    loc_id,
                    actual_id,
                    target,
                    option,
                    refusal,
                } => Some(SendRecord {
                    tick: *tick,
                    kind: None,
                    expected_id: *loc_id,
                    actual_id: *actual_id,
                    target: *target,
                    option: *option,
                    refusal: refusal.as_ref().map(|reason| format!("{reason:?}")),
                    oracle: oracle.borrow().clone(),
                }),
                _ => None,
            };
            if let Some(record) = record {
                sends.borrow_mut().push(record);
            }
            events.borrow_mut().push(format!("{event:?}"));
        })),
        ..TravelOptions::default()
    }
}

fn follow_route(
    bot: &mut Bot,
    world: &Arc<NavWorld>,
    route: Route,
) -> (
    TravelOutcome,
    Vec<SendRecord>,
    Vec<String>,
    Vec<serde_json::Value>,
) {
    let events = Rc::new(RefCell::new(Vec::new()));
    let sends = Rc::new(RefCell::new(Vec::new()));
    let oracle = Rc::new(RefCell::new(oracle_obs(&bot.snapshot)));
    let mut options = travel_options(
        world,
        Rc::clone(&events),
        Rc::clone(&sends),
        Rc::clone(&oracle),
    );
    let mut outcome = None;
    let mut last_tick = None;
    let mut polls = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(240);
    while outcome.is_none() {
        bot.pump_once();
        let tick = bot.snapshot.tick();
        if last_tick != Some(tick) {
            let observed = oracle_obs(&bot.snapshot);
            polls.push(json!({
                "tick": tick,
                "tile": bot.snapshot.tile(),
                "gate": observed.gate_value,
                "why": observed.gate_why.clone(),
                "lever": observed.lever.clone(),
            }));
            *oracle.borrow_mut() = observed;
            outcome =
                bot.traveller
                    .follow(&mut bot.client, &bot.snapshot, route.clone(), &mut options);
            last_tick = Some(tick);
        }
        assert!(
            Instant::now() < deadline,
            "{}: follow timed out at {:?} outcome={outcome:?} sends={:?}",
            bot.name,
            bot.snapshot.tile(),
            sends.borrow().last()
        );
        thread::sleep(Duration::from_millis(15));
    }
    drop(options);
    let events = std::mem::take(&mut *events.borrow_mut());
    let sends = std::mem::take(&mut *sends.borrow_mut());
    (outcome.expect("outcome set"), sends, events, polls)
}

fn interaction_ready(send: &SendRecord) -> Result<(), String> {
    if send.oracle.gate_value != Some(0) {
        return Err(format!(
            "send {send:?} was not preceded by a completed closed observation"
        ));
    }
    if send.oracle.lever["ready"] != Value::Bool(true) {
        return Err(format!("send {send:?} did not observe the real lever"));
    }
    Ok(())
}

fn assert_interaction_ready(send: &SendRecord) {
    if let Err(error) = interaction_ready(send) {
        panic!("{error}");
    }
}

fn oracle_send(oracle: OracleObs) -> SendRecord {
    SendRecord {
        tick: 0,
        kind: Some(TransportKind::Door),
        expected_id: LEVER_ID,
        actual_id: LEVER_ID,
        target: LEVER,
        option: 1,
        refusal: None,
        oracle,
    }
}

fn send_json(send: &SendRecord) -> Value {
    json!({
        "tick": send.tick,
        "kind": send.kind.map(|kind| format!("{kind:?}")),
        "expected_id": send.expected_id,
        "actual_id": send.actual_id,
        "target": [send.target.x, send.target.z, send.target.level],
        "option": send.option,
        "refusal": send.refusal.clone(),
        "gate": send.oracle.gate_value,
        "why": send.oracle.gate_why,
        "lever": send.oracle.lever,
    })
}

#[test]
fn oracle_accepts_a_completed_closed_observation_and_ready_lever() {
    let oracle = OracleObs {
        gate_value: Some(0),
        gate_why: None,
        lever: json!({"ready": true}),
    };
    assert_eq!(interaction_ready(&oracle_send(oracle)), Ok(()));
}

#[test]
fn oracle_rejects_open_unknown_and_unready_levers() {
    for (gate_value, gate_why) in [
        (Some(1), None),
        (None, Some("OutsideActiveZones".to_string())),
    ] {
        let oracle = OracleObs {
            gate_value,
            gate_why,
            lever: json!({"ready": true}),
        };
        assert!(interaction_ready(&oracle_send(oracle)).is_err());
    }
    let oracle = OracleObs {
        gate_value: Some(0),
        gate_why: None,
        lever: json!({"ready": false}),
    };
    assert!(interaction_ready(&oracle_send(oracle)).is_err());
}

fn ensure_accounts(template: &SharedClientTemplate, names: &[String]) -> Vec<Bot> {
    let serial = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_millis();
    let uid = (serial % 1_000_000) as i32;
    names
        .iter()
        .enumerate()
        .map(|(index, name)| Bot::login(template, name.clone(), uid * 10 + index as i32))
        .collect()
}

fn write_receipt(name: &str, receipt: &Value) {
    if let Some(dir) = std::env::var_os("LIVE_EVIDENCE_DIR") {
        let dir = PathBuf::from(dir);
        fs::create_dir_all(&dir).expect("create LIVE_EVIDENCE_DIR");
        fs::write(
            dir.join(format!("{name}.json")),
            serde_json::to_vec_pretty(receipt).expect("serialize receipt"),
        )
        .expect("write receipt");
    }
    println!("PASS: {name} {receipt}");
}

#[test]
#[ignore = "requires LIVE=1, BOT_LIVE_NAME_PREFIX=v21s4, Engine A, and the V21-4 R289 pack"]
fn live_clock_tower_rat_gate() {
    if std::env::var("LIVE").as_deref() != Ok("1") {
        return;
    }
    let (_profile, template) = selected();
    let world = template.world().expect("selected nav world");
    let lease = producer::lease(&world).expect("lease for state observations");
    let names = host_play::mint_live_names(2);
    let mut bots = ensure_accounts(&template, &names);
    let mut walker = bots.pop().expect("walker");
    let mut helper = bots.pop().expect("helper");

    // ---- 1. Closed: completed closed observation, lever step, one pull.
    helper.seed_tile(HELPER_STAND);
    walker.seed_tile(OUTSIDE);
    helper.ensure_closed();
    walker.wait_gate(0, "walker sees closed gate");
    walker.traveller = Traveller::new();
    let closed_plan = route_for(&world, &lease, &walker.snapshot, OUTSIDE, INSIDE);
    assert_eq!(operate_count(&closed_plan), 1, "closed plan uses lever");
    assert!(route_reaches(&closed_plan, STAND));
    let (outcome, sends, events, polls) = follow_route(&mut walker, &world, closed_plan.clone());
    assert!(
        matches!(&outcome, TravelOutcome::Arrived { at } if *at == INSIDE),
        "closed walk did not cross: {outcome:?}"
    );
    assert_eq!(
        sends
            .iter()
            .filter(|send| send.expected_id == LEVER_ID)
            .count(),
        1,
        "closed lever step sends exactly one pull: {sends:?}"
    );
    for send in &sends {
        assert_interaction_ready(send);
    }
    let closed_receipt = json!({
        "case": "closed",
        "plan_legs": leg_json(&closed_plan),
        "sends": sends.iter().map(send_json).collect::<Vec<_>>(),
        "outcome": format!("{outcome:?}"),
        "transport_events": events.iter().filter(|event| event.starts_with("Transport")).count(),
        "polls": polls,
    });

    // ---- 2. Open: helper pulls first, walker has a direct row and no send.
    helper.pull_to(0, "close after closed case");
    walker.seed_tile(OUTSIDE);
    helper.seed_tile(HELPER_STAND);
    helper.pull_to(1, "helper opens gate");
    walker.wait_gate(1, "walker sees open gate");
    walker.traveller = Traveller::new();
    let open_plan = route_for(&world, &lease, &walker.snapshot, OUTSIDE, INSIDE);
    assert_eq!(operate_count(&open_plan), 0, "open plan is the direct row");
    let (outcome, sends, _events, polls) = follow_route(&mut walker, &world, open_plan.clone());
    assert!(
        matches!(&outcome, TravelOutcome::Arrived { at } if *at == INSIDE),
        "open walk did not cross: {outcome:?}"
    );
    assert!(
        sends.is_empty(),
        "open walker must send no interaction: {sends:?}"
    );
    let open_receipt = json!({
        "case": "open",
        "plan_legs": leg_json(&open_plan),
        "sends": sends.len(),
        "outcome": format!("{outcome:?}"),
        "polls": polls,
    });

    // ---- 3. Unknown, far: gate outside active zones, plan still reaches stand.
    helper.pull_to(0, "close after open case");
    walker.seed_tile(FAR);
    helper.seed_tile(HELPER_STAND);
    walker.wait_for(Duration::from_secs(30), "far scene", |s| {
        s.ingame() && s.scene_state() == 2 && s.tile() == Some((FAR.x, FAR.z, FAR.level))
    });
    walker.wait_for(
        Duration::from_secs(30),
        "gate absent from active zones",
        |s| !s.tile_in_active_zones(GATE),
    );
    assert_eq!(
        gate_value(&walker.snapshot),
        None,
        "far gate must be outside active zones"
    );
    walker.traveller = Traveller::new();
    let far_plan = route_for(&world, &lease, &walker.snapshot, FAR, INSIDE);
    assert_eq!(operate_count(&far_plan), 1, "unknown still uses lever plan");
    assert!(route_reaches(&far_plan, STAND), "far plan walks to stand");
    let (outcome, sends, _events, polls) = follow_route(&mut walker, &world, far_plan.clone());
    assert!(
        matches!(&outcome, TravelOutcome::Arrived { at } if *at == INSIDE),
        "unknown-far walk did not cross: {outcome:?}"
    );
    assert!(!sends.is_empty(), "unknown-far must pull at the stand");
    for send in &sends {
        assert_interaction_ready(send);
    }
    let unknown_receipt = json!({
        "case": "unknown far",
        "start": [FAR.x, FAR.z, FAR.level],
        "gate_active": false,
        "plan_legs": leg_json(&far_plan),
        "sends": sends.iter().map(send_json).collect::<Vec<_>>(),
        "outcome": format!("{outcome:?}"),
        "polls": polls,
    });

    // ---- 4. Closed early: judged on plans and sends, not on expiry.
    walker.seed_tile(OUTSIDE);
    helper.seed_tile(HELPER_STAND);
    helper.wait_gate(1, "helper sees open gate after unknown case");
    helper.pull_to(0, "close after unknown case");
    walker.wait_gate(0, "walker closed before early case");
    let early_plan = route_for(&world, &lease, &walker.snapshot, OUTSIDE, INSIDE);
    assert_eq!(operate_count(&early_plan), 1);
    let events = Rc::new(RefCell::new(Vec::new()));
    let send_log = Rc::new(RefCell::new(Vec::new()));
    let oracle = Rc::new(RefCell::new(oracle_obs(&walker.snapshot)));
    let mut options = travel_options(
        &world,
        Rc::clone(&events),
        Rc::clone(&send_log),
        Rc::clone(&oracle),
    );
    let mut outcome = None;
    let mut last_tick = None;
    let mut saw_operate = false;
    let mut close_sent = false;
    let mut closed = false;
    let mut sends_at_close = 0usize;
    let mut polls = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(240);
    while outcome.is_none() {
        walker.pump_once();
        helper.pump_once();
        let tick = walker.snapshot.tick();
        if last_tick != Some(tick) {
            let observed = oracle_obs(&walker.snapshot);
            *oracle.borrow_mut() = observed.clone();
            let before = send_log.borrow().len();
            outcome = walker.traveller.follow(
                &mut walker.client,
                &walker.snapshot,
                early_plan.clone(),
                &mut options,
            );
            polls.push(json!({
                "tick": tick,
                "tile": walker.snapshot.tile(),
                "gate": observed.gate_value,
                "why": observed.gate_why,
                "lever": observed.lever,
                "outcome": format!("{outcome:?}"),
            }));
            let new_sends = send_log.borrow();
            if new_sends[before..]
                .iter()
                .any(|send| send.expected_id == LEVER_ID)
            {
                saw_operate = true;
            }
            drop(new_sends);
            if saw_operate
                && !close_sent
                && gate_value(&helper.snapshot) == Some(1)
                && lever_ready(&helper.snapshot)
            {
                let open_lever = helper
                    .snapshot
                    .locs()
                    .iter()
                    .find(|loc| loc.tile == LEVER && loc.id == OPEN_LEVER_ID)
                    .cloned();
                if let Some(loc) = open_lever {
                    let result = Interactions::new(&helper.snapshot, &mut helper.client)
                        .interact(OpTarget::Loc(&loc), ActionSpec::Label("Pull".into()));
                    assert!(
                        matches!(result, api::interact::SendResult::Sent { .. }),
                        "early close pull: {result:?}"
                    );
                    close_sent = true;
                }
            }
            if close_sent && !closed && gate_value(&helper.snapshot) == Some(0) {
                closed = true;
                sends_at_close = send_log.borrow().len();
            }
            last_tick = Some(tick);
        }
        assert!(
            Instant::now() < deadline,
            "closed-early follow timed out: {outcome:?} sends={send_log:?}"
        );
        thread::sleep(Duration::from_millis(15));
    }
    drop(options);
    assert!(closed, "early-close condition was never reached");
    assert!(
        matches!(
            &outcome,
            Some(TravelOutcome::Blocked {
                why: BlockedWhy::StateConditionUnmet {
                    observed: Observed::Value(0),
                    ..
                },
                ..
            })
        ),
        "closed early must produce the typed state block, got {outcome:?}"
    );
    let sends = std::mem::take(&mut *send_log.borrow_mut());
    assert!(
        sends[sends_at_close..].is_empty(),
        "closed early sent an interaction after the close: {sends:?}"
    );
    let current = walker.snapshot.tile().expect("walker tile");
    let current = WorldTile {
        x: current.0,
        z: current.1,
        level: current.2,
    };
    walker.wait_gate(0, "walker observes closed early gate");
    walker.traveller = Traveller::new();
    let replan = route_for(&world, &lease, &walker.snapshot, current, INSIDE);
    assert_eq!(operate_count(&replan), 1, "new plan uses the lever");
    let early_receipt = json!({
        "case": "closed early",
        "initial_plan": leg_json(&early_plan),
        "blocked": format!("{outcome:?}"),
        "sends_after_close": sends.len().saturating_sub(sends_at_close),
        "sends": sends.iter().map(send_json).collect::<Vec<_>>(),
        "polls": polls,
        "replan_from": [current.x, current.z, current.level],
        "replan_legs": leg_json(&replan),
    });

    // ---- 5. Return: open observation, leave active gate zones without a
    // scene rebuild, helper closes, and the return does not send before a
    // completed closed observation.
    helper.pull_to(0, "close before return case");
    walker.seed_tile(INSIDE);
    helper.seed_tile(HELPER_STAND);
    helper.pull_to(1, "open for return case");
    walker.wait_gate(1, "walker starts return case open");
    walker.traveller = Traveller::new();
    let rebuild_before = walker.snapshot.last_scene_rebuild_tick();
    let outbound_plan = route_for(&world, &lease, &walker.snapshot, INSIDE, FAR);
    let (outbound_outcome, outbound_sends, _events, outbound_polls) =
        follow_route(&mut walker, &world, outbound_plan);
    assert!(
        matches!(&outbound_outcome, TravelOutcome::Arrived { at } if *at == FAR),
        "outbound return-case walk failed: {outbound_outcome:?}"
    );
    let rebuild_after = walker.snapshot.last_scene_rebuild_tick();
    let gate_outside = !walker.snapshot.tile_in_active_zones(GATE);
    assert_eq!(
        rebuild_after, rebuild_before,
        "walking to the far tile must not rebuild the scene"
    );
    assert!(
        gate_outside,
        "the far tile must leave the gate zone inactive"
    );
    assert!(outbound_sends.is_empty(), "outbound walk must not interact");
    helper.pull_to(0, "helper closes outside the walker's active zones");

    walker.traveller = Traveller::new();
    let return_plan = route_for(&world, &lease, &walker.snapshot, FAR, INSIDE);
    assert_eq!(operate_count(&return_plan), 1, "return uses the lever");
    let (return_outcome, return_sends, _events, return_polls) =
        follow_route(&mut walker, &world, return_plan.clone());
    assert!(
        matches!(&return_outcome, TravelOutcome::Arrived { at } if *at == INSIDE),
        "return walk failed: {return_outcome:?}"
    );
    assert!(
        !return_sends.is_empty(),
        "return must use the lever after observation"
    );
    for send in &return_sends {
        assert_interaction_ready(send);
    }
    assert_eq!(
        walker.snapshot.last_scene_rebuild_tick(),
        rebuild_before,
        "return must not rebuild the scene"
    );
    let return_receipt = json!({
        "case": "return",
        "rebuild_tick_before": rebuild_before,
        "rebuild_tick_far": rebuild_after,
        "gate_zone_outside_active": gate_outside,
        "return_plan": leg_json(&return_plan),
        "sends": return_sends.iter().map(send_json).collect::<Vec<_>>(),
        "outcome": format!("{return_outcome:?}"),
        "outbound_polls": outbound_polls,
        "polls": return_polls,
    });

    let receipt = json!({
        "request": "V21-4 Clock Tower rat gate",
        "engine": "A",
        "tick_ms": 600,
        "prefix": std::env::var("BOT_LIVE_NAME_PREFIX").ok(),
        "walker": walker.name,
        "helper": helper.name,
        "cases": [closed_receipt, open_receipt, unknown_receipt, early_receipt, return_receipt],
    });
    write_receipt("clock-tower-rat-gate", &receipt);
    for bot in [&mut walker, &mut helper] {
        if bot.client.ingame {
            bot.client.logout();
        }
    }
}
