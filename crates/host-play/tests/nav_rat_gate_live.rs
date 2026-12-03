//! LIVE: Clock Tower dungeon rat gate state rows with two disposable accounts.
//! The walker plans from real snapshots; the helper pulls the real lever. For
//! every poll the oracle records the walker's observation with its reason,
//! the active leg, every typed send (pull, transport interaction, walk step,
//! crossing step) and the active-zone and rebuild facts, then checks the
//! rules of design §5.7-§5.8 on that trace. Run with Engine A.

use std::cell::{Cell, RefCell};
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
use nav_executor::{BlockedWhy, LegPhase, TravelEvent, TravelOptions, TravelOutcome, Traveller};
use nav_planner::producer;
use nav_planner::router::{find_with, FindOptions, Leg, Route};
use nav_planner::transport::{GraphView, Observed, Probe, SlotContent, StateValue, StateVar};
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

    fn tile(&self) -> Option<WorldTile> {
        self.snapshot
            .tile()
            .map(|(x, z, level)| WorldTile { x, z, level })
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

    /// Send the lever's Pull from this bot's snapshot without waiting.
    fn send_pull(&mut self, label: &str) {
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
    }

    fn pull_to(&mut self, value: u8, label: &str) {
        if gate_value(&self.snapshot) == Some(value) {
            return;
        }
        self.wait_for(Duration::from_secs(30), "lever ready", lever_ready);
        self.send_pull(label);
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

/// The baked stand of the route's one lever step.
fn operate_stand(route: &Route) -> Option<WorldTile> {
    let mut stands = route.legs.iter().filter_map(|leg| match leg {
        Leg::Operate { action } => Some(action.stand),
        Leg::Walk { .. } | Leg::Transport { .. } => None,
    });
    let stand = stands.next()?;
    stands.next().is_none().then_some(stand)
}

fn tile_json(tile: WorldTile) -> Value {
    json!([tile.x, tile.z, tile.level])
}

fn leg_json(route: &Route) -> Vec<Value> {
    route
        .legs
        .iter()
        .map(|leg| match leg {
            Leg::Walk { tiles } => json!({
                "walk": tiles.iter().copied().map(tile_json).collect::<Vec<_>>(),
            }),
            Leg::Transport { edge } => json!({
                "transport": {
                    "loc_id": edge.loc_id,
                    "at": tile_json(edge.at),
                    "to": tile_json(edge.to),
                    "takeoff": edge.takeoff.map(tile_json),
                    "state": format!("{:?}", edge.extra.as_ref().map(|extra| &extra.conditions)),
                    "walk_through": edge.extra.as_ref().is_some_and(|extra| extra.walk_through),
                },
            }),
            Leg::Operate { action } => json!({
                "operate": {
                    "loc_id": action.loc_id,
                    "at": tile_json(action.at),
                    "stand": tile_json(action.stand),
                    "ticks": action.ticks,
                },
            }),
        })
        .collect()
}

// ---- The oracle: one record per poll, with the typed sends it made ----

/// The route leg a poll left active, as the oracle needs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LegKind {
    /// Between legs, or after the last one.
    Idle,
    Walk,
    Operate {
        stand: WorldTile,
    },
    /// A transport leg; `conditioned` when it carries a `state_is` term.
    Transport {
        conditioned: bool,
        walk_through: bool,
    },
}

fn leg_kind(leg: &Leg) -> LegKind {
    match leg {
        Leg::Walk { .. } => LegKind::Walk,
        Leg::Operate { action } => LegKind::Operate {
            stand: action.stand,
        },
        Leg::Transport { edge } => LegKind::Transport {
            conditioned: edge
                .extra
                .as_ref()
                .is_some_and(|extra| !extra.conditions.is_empty()),
            walk_through: edge.extra.as_ref().is_some_and(|extra| extra.walk_through),
        },
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SendKind {
    /// The lever's option (`TravelEvent::OperateAttempt`).
    Pull,
    /// A transport interaction (`TravelEvent::TransportAttempt`).
    Interact,
    /// A walk step (`TravelEvent::WalkAttempt`). On the state-conditioned
    /// walk-through leg it is the crossing step itself.
    Walk,
}

/// One send the traveller made (or attempted and had refused).
#[derive(Clone, Debug, PartialEq)]
struct SendRecord {
    tick: u32,
    kind: SendKind,
    /// The leg active when the send was made.
    leg: LegKind,
    /// The loc the send expected and the one it found, for an interaction.
    loc: Option<(i32, i32)>,
    /// The interaction's loc tile, or the walk step's aim.
    target: WorldTile,
    refusal: Option<String>,
}

impl SendRecord {
    /// A walk step through the state-conditioned crossing.
    fn crossing(&self) -> bool {
        self.kind == SendKind::Walk
            && matches!(
                self.leg,
                LegKind::Transport {
                    conditioned: true,
                    ..
                }
            )
    }
}

#[derive(Clone, Debug, PartialEq)]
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

/// One poll of the walker: what its snapshot showed, the leg left active
/// after the poll, and the sends the poll made.
#[derive(Clone, Debug, PartialEq)]
struct PollRecord {
    tick: u32,
    tile: Option<WorldTile>,
    obs: OracleObs,
    /// The gate tile is in the snapshot's active zones.
    active: bool,
    rebuild_tick: Option<u32>,
    leg: LegKind,
    sends: Vec<SendRecord>,
    outcome: Option<String>,
}

fn send_json(send: &SendRecord) -> Value {
    json!({
        "tick": send.tick,
        "kind": format!("{:?}", send.kind),
        "leg": format!("{:?}", send.leg),
        "crossing": send.crossing(),
        "loc": send.loc,
        "target": tile_json(send.target),
        "refusal": send.refusal,
    })
}

fn poll_json(poll: &PollRecord) -> Value {
    json!({
        "tick": poll.tick,
        "tile": poll.tile.map(tile_json),
        "gate": poll.obs.gate_value,
        "why": poll.obs.gate_why,
        "lever": poll.obs.lever,
        "gate_active": poll.active,
        "rebuild_tick": poll.rebuild_tick,
        "leg": format!("{:?}", poll.leg),
        "sends": poll.sends.iter().map(send_json).collect::<Vec<_>>(),
        "outcome": poll.outcome,
    })
}

fn sends(polls: &[PollRecord]) -> impl Iterator<Item = (&PollRecord, &SendRecord)> {
    polls
        .iter()
        .flat_map(|poll| poll.sends.iter().map(move |send| (poll, send)))
}

/// A pull goes out only on a completed Closed observation with the real
/// lever present and settled on the same poll (§5.7 operate leg).
fn interaction_ready(poll: &PollRecord, send: &SendRecord) -> Result<(), String> {
    if poll.obs.gate_value != Some(0) {
        return Err(format!(
            "pull at tick {} was not preceded by a completed closed observation: {:?}",
            send.tick, poll.obs
        ));
    }
    if poll.obs.lever["ready"] != Value::Bool(true) {
        return Err(format!(
            "pull at tick {} did not observe the real lever: {}",
            send.tick, poll.obs.lever
        ));
    }
    Ok(())
}

/// Every pull of the trace is ready; returns the number of pulls.
fn pulls_ready(polls: &[PollRecord]) -> Result<usize, String> {
    let mut pulls = 0;
    for (poll, send) in sends(polls) {
        if send.kind == SendKind::Pull {
            interaction_ready(poll, send)?;
            pulls += 1;
        }
    }
    Ok(pulls)
}

/// Each pull leaves the player on the baked stand: from the poll of the pull
/// through the poll that ends its operate leg, the walker's tile is `stand`.
/// An engine approach step toward the lever shows as another tile. Returns
/// the number of pulls checked.
fn pulls_stationary(polls: &[PollRecord], stand: WorldTile) -> Result<usize, String> {
    let mut pulls = 0;
    for (at, poll) in polls.iter().enumerate() {
        if !poll.sends.iter().any(|send| send.kind == SendKind::Pull) {
            continue;
        }
        pulls += 1;
        for later in &polls[at..] {
            if later.tile != Some(stand) {
                return Err(format!(
                    "the pull at tick {} left the stand {stand:?}: tick {} at {:?}",
                    poll.tick, later.tick, later.tile
                ));
            }
            if !matches!(later.leg, LegKind::Operate { .. }) {
                break;
            }
        }
    }
    Ok(pulls)
}

/// The crossing step goes out only on a completed Open observation (§5.7);
/// returns the number of crossing steps.
fn crossing_steps_observed_open(polls: &[PollRecord]) -> Result<usize, String> {
    let mut steps = 0;
    for (poll, send) in sends(polls) {
        if send.crossing() {
            if poll.obs.gate_value != Some(1) {
                return Err(format!(
                    "crossing step at tick {} without a completed open observation: {:?}",
                    send.tick, poll.obs
                ));
            }
            steps += 1;
        }
    }
    Ok(steps)
}

/// Closed early (§5.8): after the walker's pull opened the gate, once its own
/// snapshot completes a Closed observation it sends no crossing step and no
/// interaction. Steps of the plain walk to the takeoff may still go out; the
/// crossing leg ends on its state test. Returns the tick of that observation.
fn silent_after_closure(polls: &[PollRecord]) -> Result<u32, String> {
    let pull = polls
        .iter()
        .position(|poll| poll.sends.iter().any(|send| send.kind == SendKind::Pull))
        .ok_or("the walker never pulled the lever")?;
    let opened = pull
        + polls[pull..]
            .iter()
            .position(|poll| poll.obs.gate_value == Some(1))
            .ok_or("the walker never observed the gate open after its pull")?;
    let closed = opened
        + polls[opened..]
            .iter()
            .position(|poll| poll.obs.gate_value == Some(0))
            .ok_or("the walker never observed the gate closed again")?;
    if let Some((_, send)) =
        sends(&polls[closed..]).find(|(_, send)| send.crossing() || send.kind != SendKind::Walk)
    {
        return Err(format!(
            "after the closed observation at tick {} the walker sent {send:?}",
            polls[closed].tick
        ));
    }
    Ok(polls[closed].tick)
}

/// Return (§5.8): from the first poll with the gate tile in the active zones,
/// no observation is Open before the first completed one, that one is Closed,
/// and no crossing step goes out up to it. Returns its tick.
fn closed_first_on_return(polls: &[PollRecord]) -> Result<u32, String> {
    let active = polls
        .iter()
        .position(|poll| poll.active)
        .ok_or("the gate never entered the walker's active zones")?;
    let first = active
        + polls[active..]
            .iter()
            .position(|poll| poll.obs.gate_value.is_some())
            .ok_or("no completed observation after the gate entered the active zones")?;
    if polls[first].obs.gate_value != Some(0) {
        return Err(format!(
            "the first completed observation in range (tick {}) is {:?}, not Closed",
            polls[first].tick, polls[first].obs
        ));
    }
    if let Some((_, send)) = sends(&polls[..=first]).find(|(_, send)| send.crossing()) {
        return Err(format!(
            "crossing step before the first completed closed observation: {send:?}"
        ));
    }
    Ok(polls[first].tick)
}

/// No poll of the trace saw a scene rebuild after `before`.
fn no_rebuild(polls: &[PollRecord], before: Option<u32>) -> Result<(), String> {
    match polls.iter().find(|poll| poll.rebuild_tick != before) {
        Some(poll) => Err(format!(
            "scene rebuilt at tick {} ({:?} -> {:?})",
            poll.tick, before, poll.rebuild_tick
        )),
        None => Ok(()),
    }
}

fn check<T>(label: &str, result: Result<T, String>) -> T {
    result.unwrap_or_else(|error| panic!("{label}: {error}"))
}

fn travel_options<'a>(
    world: &'a NavWorld,
    leg: Rc<Cell<LegKind>>,
    sent: Rc<RefCell<Vec<SendRecord>>>,
) -> TravelOptions<'a> {
    let current = Rc::clone(&leg);
    TravelOptions {
        close_enough: 0,
        teleports: Some(GraphView::teleports(&world.graph)),
        edges: Some(GraphView::edges(&world.graph)),
        on_leg: Some(Box::new(move |route_leg, phase| {
            let kind = leg_kind(route_leg);
            match phase {
                LegPhase::Start => leg.set(kind),
                LegPhase::Done | LegPhase::Failed => {
                    if leg.get() == kind {
                        leg.set(LegKind::Idle);
                    }
                }
            }
        })),
        on_event: Some(Box::new(move |event| {
            let leg = current.get();
            let record = match event {
                TravelEvent::OperateAttempt {
                    tick,
                    loc_id,
                    actual_id,
                    target,
                    refusal,
                    ..
                } => SendRecord {
                    tick,
                    kind: SendKind::Pull,
                    leg,
                    loc: Some((loc_id, actual_id)),
                    target,
                    refusal: refusal.map(|reason| format!("{reason:?}")),
                },
                TravelEvent::TransportAttempt {
                    tick,
                    expected_id,
                    actual_id,
                    target,
                    refusal,
                    ..
                } => SendRecord {
                    tick,
                    kind: SendKind::Interact,
                    leg,
                    loc: Some((expected_id, actual_id)),
                    target,
                    refusal: refusal.map(|reason| format!("{reason:?}")),
                },
                TravelEvent::WalkAttempt {
                    tick, aim, refusal, ..
                } => SendRecord {
                    tick,
                    kind: SendKind::Walk,
                    leg,
                    loc: None,
                    target: aim,
                    refusal: refusal.map(|reason| format!("{reason:?}")),
                },
                _ => return,
            };
            sent.borrow_mut().push(record);
        })),
        ..TravelOptions::default()
    }
}

struct Trace {
    outcome: TravelOutcome,
    polls: Vec<PollRecord>,
}

/// Follow `route` once per observed tick, recording each poll. `beside` runs
/// every loop turn with the polls so far (the helper's own pump and moves).
fn follow_route(
    walker: &mut Bot,
    world: &Arc<NavWorld>,
    route: &Route,
    mut beside: impl FnMut(&[PollRecord]),
) -> Trace {
    let leg = Rc::new(Cell::new(LegKind::Idle));
    let sent = Rc::new(RefCell::new(Vec::new()));
    let mut options = travel_options(world, Rc::clone(&leg), Rc::clone(&sent));
    let mut outcome = None;
    let mut polls: Vec<PollRecord> = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(240);
    while outcome.is_none() {
        walker.pump_once();
        let tick = walker.snapshot.tick();
        if polls.last().map(|poll| poll.tick) != Some(tick) {
            let obs = oracle_obs(&walker.snapshot);
            outcome = walker.traveller.follow(
                &mut walker.client,
                &walker.snapshot,
                route.clone(),
                &mut options,
            );
            polls.push(PollRecord {
                tick,
                tile: walker.tile(),
                obs,
                active: walker.snapshot.tile_in_active_zones(GATE),
                rebuild_tick: walker.snapshot.last_scene_rebuild_tick(),
                leg: leg.get(),
                sends: std::mem::take(&mut *sent.borrow_mut()),
                outcome: outcome.as_ref().map(|outcome| format!("{outcome:?}")),
            });
        }
        beside(&polls);
        assert!(
            Instant::now() < deadline,
            "{}: follow timed out at {:?}; last poll {:?}",
            walker.name,
            walker.snapshot.tile(),
            polls.last()
        );
        thread::sleep(Duration::from_millis(15));
    }
    drop(options);
    Trace {
        outcome: outcome.expect("outcome set"),
        polls,
    }
}

fn polls_json(polls: &[PollRecord]) -> Vec<Value> {
    polls.iter().map(poll_json).collect()
}

// ---- Oracle unit tests: each rule fails on the defect it exists for ----

const ON_PATH: WorldTile = WorldTile {
    x: 2593,
    z: 9659,
    level: 0,
};
const BESIDE_LEVER: WorldTile = WorldTile {
    x: 2592,
    z: 9661,
    level: 0,
};
const CROSSING_LEG: LegKind = LegKind::Transport {
    conditioned: true,
    walk_through: true,
};
const OPERATE_LEG: LegKind = LegKind::Operate { stand: LEVER };

fn obs(gate_value: Option<u8>, lever_ready: bool) -> OracleObs {
    OracleObs {
        gate_value,
        gate_why: gate_value.is_none().then(|| "ReplayIncomplete".to_string()),
        lever: json!({ "ready": lever_ready }),
    }
}

fn poll(
    tick: u32,
    tile: WorldTile,
    gate: Option<u8>,
    leg: LegKind,
    sends: Vec<SendRecord>,
) -> PollRecord {
    PollRecord {
        tick,
        tile: Some(tile),
        obs: obs(gate, true),
        active: true,
        rebuild_tick: Some(4),
        leg,
        sends,
        outcome: None,
    }
}

fn pull(tick: u32) -> SendRecord {
    SendRecord {
        tick,
        kind: SendKind::Pull,
        leg: OPERATE_LEG,
        loc: Some((LEVER_ID, LEVER_ID)),
        target: LEVER,
        refusal: None,
    }
}

fn walk_step(tick: u32, aim: WorldTile) -> SendRecord {
    SendRecord {
        tick,
        kind: SendKind::Walk,
        leg: LegKind::Walk,
        loc: None,
        target: aim,
        refusal: None,
    }
}

fn crossing_step(tick: u32) -> SendRecord {
    SendRecord {
        tick,
        kind: SendKind::Walk,
        leg: CROSSING_LEG,
        loc: None,
        target: GATE,
        refusal: None,
    }
}

/// A lever step that pulls on a closed gate, holds the stand until the open
/// leaf shows, walks to the takeoff and crosses on an open observation.
fn lever_trace() -> Vec<PollRecord> {
    vec![
        poll(10, LEVER, Some(0), OPERATE_LEG, vec![pull(10)]),
        poll(11, LEVER, Some(0), OPERATE_LEG, vec![]),
        poll(
            12,
            LEVER,
            Some(1),
            LegKind::Walk,
            vec![walk_step(12, ON_PATH)],
        ),
        poll(13, ON_PATH, Some(1), LegKind::Walk, vec![]),
        poll(14, OUTSIDE, Some(1), CROSSING_LEG, vec![crossing_step(14)]),
    ]
}

#[test]
fn oracle_accepts_a_completed_closed_observation_and_ready_lever() {
    let trace = lever_trace();
    assert_eq!(pulls_ready(&trace), Ok(1));
    assert_eq!(pulls_stationary(&trace, LEVER), Ok(1));
    assert_eq!(crossing_steps_observed_open(&trace), Ok(1));
}

#[test]
fn oracle_rejects_open_unknown_and_unready_levers() {
    for (gate, lever_ready) in [(Some(1), true), (None, true), (Some(0), false)] {
        let mut trace = lever_trace();
        trace[0].obs = obs(gate, lever_ready);
        assert!(
            pulls_ready(&trace).is_err(),
            "a pull on {gate:?} with lever ready={lever_ready} must fail"
        );
    }
}

#[test]
fn oracle_rejects_a_crossing_step_without_an_open_observation() {
    for gate in [None, Some(0)] {
        let mut trace = lever_trace();
        trace[4].obs = obs(gate, true);
        assert!(crossing_steps_observed_open(&trace).is_err());
    }
}

#[test]
fn oracle_rejects_a_detour_during_a_pull() {
    // The engine walks the player off the stand toward the lever after the
    // pull (the R1 receipt's shape): caught on the operate leg ...
    let mut trace = lever_trace();
    trace[1].tile = Some(BESIDE_LEVER);
    assert!(pulls_stationary(&trace, LEVER).is_err());
    // ... and on the poll that ends it.
    let mut trace = lever_trace();
    trace[2].tile = Some(BESIDE_LEVER);
    assert!(pulls_stationary(&trace, LEVER).is_err());
    // A pull sent from beside the stand is a detour too.
    let mut trace = lever_trace();
    trace[0].tile = Some(BESIDE_LEVER);
    assert!(pulls_stationary(&trace, LEVER).is_err());
}

/// Closed early: open after the pull, closed on the walk to the takeoff.
fn closed_early_trace() -> Vec<PollRecord> {
    let mut trace = lever_trace();
    trace.truncate(4);
    trace[3].obs = obs(Some(0), true);
    trace.push(poll(
        14,
        ON_PATH,
        Some(0),
        LegKind::Walk,
        vec![walk_step(14, OUTSIDE)],
    ));
    trace.push(poll(15, OUTSIDE, Some(0), LegKind::Idle, vec![]));
    trace
}

#[test]
fn oracle_rejects_a_crossing_step_after_closure() {
    let trace = closed_early_trace();
    assert_eq!(
        silent_after_closure(&trace),
        Ok(13),
        "plain walk steps to the takeoff may continue after the closure"
    );
    let mut late_crossing = closed_early_trace();
    late_crossing[5].leg = CROSSING_LEG;
    late_crossing[5].sends.push(crossing_step(15));
    assert!(silent_after_closure(&late_crossing).is_err());
    let mut late_pull = closed_early_trace();
    late_pull[4].sends.push(pull(14));
    assert!(silent_after_closure(&late_pull).is_err());
}

/// Return: out of range, then in range but incomplete, then Closed, then the
/// lever step.
fn return_trace() -> Vec<PollRecord> {
    let mut far = poll(30, FAR, None, LegKind::Walk, vec![walk_step(30, ON_PATH)]);
    far.active = false;
    far.obs.gate_why = Some("OutsideActiveZones".to_string());
    let mut trace = vec![
        far,
        poll(31, ON_PATH, None, LegKind::Walk, vec![]),
        poll(32, ON_PATH, Some(0), LegKind::Walk, vec![]),
    ];
    trace.extend(lever_trace());
    trace
}

#[test]
fn oracle_rejects_a_stale_open_observation_on_return() {
    let trace = return_trace();
    assert_eq!(closed_first_on_return(&trace), Ok(32));
    // The last visit's Open still applied when the zone comes back in range.
    let mut stale = return_trace();
    stale[1].obs = obs(Some(1), true);
    assert!(closed_first_on_return(&stale).is_err());
    // A crossing step before the first completed observation.
    let mut early = return_trace();
    early[1].leg = CROSSING_LEG;
    early[1].sends.push(crossing_step(31));
    assert!(closed_first_on_return(&early).is_err());
}

#[test]
fn oracle_rejects_a_scene_rebuild() {
    let trace = return_trace();
    assert_eq!(no_rebuild(&trace, Some(4)), Ok(()));
    let mut rebuilt = return_trace();
    rebuilt[2].rebuild_tick = Some(32);
    assert!(no_rebuild(&rebuilt, Some(4)).is_err());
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

fn arrived(outcome: &TravelOutcome, at: WorldTile) -> bool {
    matches!(outcome, TravelOutcome::Arrived { at: tile } if *tile == at)
}

#[test]
#[ignore = "requires LIVE=1, a 1-4 character BOT_LIVE_NAME_PREFIX, Engine A, and the V21-4 R289 pack"]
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

    // ---- 1. Closed: completed closed observation, lever step, one pull
    // from the baked stand, and the crossing only on an open observation.
    helper.seed_tile(HELPER_STAND);
    walker.seed_tile(OUTSIDE);
    helper.ensure_closed();
    walker.wait_gate(0, "walker sees closed gate");
    walker.traveller = Traveller::new();
    let closed_plan = route_for(&world, &lease, &walker.snapshot, OUTSIDE, INSIDE);
    let stand = operate_stand(&closed_plan).expect("closed plan has one lever step");
    assert_eq!(
        stand, LEVER,
        "the Clock Tower lever (wall decoration shape 4) is operated from its own tile"
    );
    let trace = follow_route(&mut walker, &world, &closed_plan, |_| {});
    assert!(
        arrived(&trace.outcome, INSIDE),
        "closed walk did not cross: {:?}",
        trace.outcome
    );
    let pulls = check("closed pulls", pulls_ready(&trace.polls));
    assert_eq!(pulls, 1, "closed lever step sends exactly one pull");
    let stationary = check("closed stand", pulls_stationary(&trace.polls, stand));
    let crossings = check(
        "closed crossing",
        crossing_steps_observed_open(&trace.polls),
    );
    assert!(crossings >= 1, "the closed case crosses by its step");
    let closed_receipt = json!({
        "case": "closed",
        "plan_legs": leg_json(&closed_plan),
        "stand": tile_json(stand),
        "pulls": pulls,
        "stationary_pulls": stationary,
        "crossing_steps": crossings,
        "outcome": format!("{:?}", trace.outcome),
        "polls": polls_json(&trace.polls),
    });

    // ---- 2. Open: helper pulls first; the walker plans the direct row,
    // sends no interaction and steps through only on an open observation.
    helper.pull_to(0, "close after closed case");
    walker.seed_tile(OUTSIDE);
    helper.seed_tile(HELPER_STAND);
    helper.pull_to(1, "helper opens gate");
    walker.wait_gate(1, "walker sees open gate");
    walker.traveller = Traveller::new();
    let open_plan = route_for(&world, &lease, &walker.snapshot, OUTSIDE, INSIDE);
    assert_eq!(operate_count(&open_plan), 0, "open plan is the direct row");
    let trace = follow_route(&mut walker, &world, &open_plan, |_| {});
    assert!(
        arrived(&trace.outcome, INSIDE),
        "open walk did not cross: {:?}",
        trace.outcome
    );
    if let Some((_, send)) = sends(&trace.polls).find(|(_, send)| send.kind != SendKind::Walk) {
        panic!("open walker must send no interaction: {send:?}");
    }
    let crossings = check("open crossing", crossing_steps_observed_open(&trace.polls));
    assert!(crossings >= 1, "the open case crosses by its step");
    let open_receipt = json!({
        "case": "open",
        "plan_legs": leg_json(&open_plan),
        "interactions": 0,
        "crossing_steps": crossings,
        "outcome": format!("{:?}", trace.outcome),
        "polls": polls_json(&trace.polls),
    });

    // ---- 3. Unknown, far: the gate is outside the active zones at plan
    // time; the plan goes to the stand and each pull has its observations.
    helper.pull_to(0, "close after open case");
    walker.seed_tile(FAR);
    helper.seed_tile(HELPER_STAND);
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
    let far_stand = operate_stand(&far_plan).expect("unknown still uses the lever plan");
    assert_eq!(far_stand, stand, "one baked stand");
    let trace = follow_route(&mut walker, &world, &far_plan, |_| {});
    assert!(
        arrived(&trace.outcome, INSIDE),
        "unknown-far walk did not cross: {:?}",
        trace.outcome
    );
    let pulls = check("unknown-far pulls", pulls_ready(&trace.polls));
    assert!(pulls >= 1, "unknown-far must pull at the stand");
    let stationary = check("unknown-far stand", pulls_stationary(&trace.polls, stand));
    let crossings = check(
        "unknown-far crossing",
        crossing_steps_observed_open(&trace.polls),
    );
    let unknown_receipt = json!({
        "case": "unknown far",
        "start": tile_json(FAR),
        "gate_active_at_plan": false,
        "plan_legs": leg_json(&far_plan),
        "stand": tile_json(stand),
        "pulls": pulls,
        "stationary_pulls": stationary,
        "crossing_steps": crossings,
        "outcome": format!("{:?}", trace.outcome),
        "polls": polls_json(&trace.polls),
    });

    // ---- 4. Closed early (not an expiry): the helper pulls the other lever
    // state while the walker walks from the lever to the gate.
    walker.seed_tile(OUTSIDE);
    helper.seed_tile(HELPER_STAND);
    helper.wait_gate(1, "helper sees open gate after unknown case");
    helper.pull_to(0, "close after unknown case");
    walker.wait_gate(0, "walker closed before early case");
    walker.traveller = Traveller::new();
    let early_plan = route_for(&world, &lease, &walker.snapshot, OUTSIDE, INSIDE);
    assert_eq!(operate_count(&early_plan), 1);
    let mut close_sent_at = None;
    let trace = follow_route(&mut walker, &world, &early_plan, |polls| {
        helper.pump_once();
        let walker_pulled = polls
            .iter()
            .any(|poll| poll.sends.iter().any(|send| send.kind == SendKind::Pull));
        if walker_pulled
            && close_sent_at.is_none()
            && gate_value(&helper.snapshot) == Some(1)
            && lever_ready(&helper.snapshot)
            && helper
                .snapshot
                .locs()
                .iter()
                .any(|loc| loc.tile == LEVER && loc.id == OPEN_LEVER_ID)
        {
            helper.send_pull("early close pull");
            close_sent_at = polls.last().map(|poll| poll.tick);
        }
    });
    assert!(close_sent_at.is_some(), "the helper never closed the gate");
    assert!(
        matches!(
            &trace.outcome,
            TravelOutcome::Blocked {
                why: BlockedWhy::StateConditionUnmet {
                    observed: Observed::Value(0),
                    ..
                },
                ..
            }
        ),
        "closed early must produce the typed state block, got {:?}",
        trace.outcome
    );
    let pulls = check("closed-early pulls", pulls_ready(&trace.polls));
    assert_eq!(pulls, 1, "the walker pulls once before the close");
    let stationary = check("closed-early stand", pulls_stationary(&trace.polls, stand));
    let crossings = check(
        "closed-early crossing",
        crossing_steps_observed_open(&trace.polls),
    );
    let closed_at = check("closed early", silent_after_closure(&trace.polls));
    let current = walker.tile().expect("walker tile");
    walker.wait_gate(0, "walker observes closed early gate");
    walker.traveller = Traveller::new();
    let replan = route_for(&world, &lease, &walker.snapshot, current, INSIDE);
    assert_eq!(operate_count(&replan), 1, "new plan uses the lever");
    let early_receipt = json!({
        "case": "closed early",
        "event": "closed early, not an expiry",
        "initial_plan": leg_json(&early_plan),
        "helper_close_sent_at_walker_tick": close_sent_at,
        "walker_closed_observation_tick": closed_at,
        "blocked": format!("{:?}", trace.outcome),
        "pulls": pulls,
        "stationary_pulls": stationary,
        "crossing_steps_before_closure": crossings,
        "polls": polls_json(&trace.polls),
        "replan_from": tile_json(current),
        "replan_legs": leg_json(&replan),
    });

    // ---- 5. Return: open observation, leave the gate's active zones without
    // a scene rebuild, the helper closes, and on the way back no observation
    // is Open and no crossing step goes out before a completed Closed one.
    helper.pull_to(0, "close before return case");
    walker.seed_tile(INSIDE);
    helper.seed_tile(HELPER_STAND);
    helper.pull_to(1, "open for return case");
    walker.wait_gate(1, "walker starts return case open");
    walker.traveller = Traveller::new();
    let rebuild_before = walker.snapshot.last_scene_rebuild_tick();
    let outbound_plan = route_for(&world, &lease, &walker.snapshot, INSIDE, FAR);
    let outbound = follow_route(&mut walker, &world, &outbound_plan, |_| {});
    assert!(
        arrived(&outbound.outcome, FAR),
        "outbound return-case walk failed: {:?}",
        outbound.outcome
    );
    check(
        "outbound rebuild",
        no_rebuild(&outbound.polls, rebuild_before),
    );
    let gate_outside = !walker.snapshot.tile_in_active_zones(GATE);
    assert!(
        gate_outside,
        "the far tile must leave the gate zone inactive"
    );
    if let Some((_, send)) = sends(&outbound.polls).find(|(_, send)| send.kind == SendKind::Pull) {
        panic!("outbound walk must not pull: {send:?}");
    }
    helper.pull_to(0, "helper closes outside the walker's active zones");

    walker.traveller = Traveller::new();
    let return_plan = route_for(&world, &lease, &walker.snapshot, FAR, INSIDE);
    let return_stand = operate_stand(&return_plan).expect("return uses the lever");
    assert_eq!(return_stand, stand, "one baked stand");
    let back = follow_route(&mut walker, &world, &return_plan, |_| {});
    assert!(
        arrived(&back.outcome, INSIDE),
        "return walk failed: {:?}",
        back.outcome
    );
    let first_closed = check("return", closed_first_on_return(&back.polls));
    check("return rebuild", no_rebuild(&back.polls, rebuild_before));
    let pulls = check("return pulls", pulls_ready(&back.polls));
    assert!(pulls >= 1, "return must use the lever after observation");
    let stationary = check("return stand", pulls_stationary(&back.polls, stand));
    let crossings = check("return crossing", crossing_steps_observed_open(&back.polls));
    let return_receipt = json!({
        "case": "return",
        "rebuild_tick": rebuild_before,
        "gate_zone_outside_active_at_far": gate_outside,
        "outbound_plan": leg_json(&outbound_plan),
        "return_plan": leg_json(&return_plan),
        "first_in_range_tick": back.polls.iter().find(|poll| poll.active).map(|poll| poll.tick),
        "first_completed_closed_tick": first_closed,
        "pulls": pulls,
        "stationary_pulls": stationary,
        "crossing_steps": crossings,
        "outcome": format!("{:?}", back.outcome),
        "outbound_polls": polls_json(&outbound.polls),
        "polls": polls_json(&back.polls),
    });

    let receipt = json!({
        "request": "V21-4 R2 Clock Tower rat gate",
        "engine": "A",
        "tick_ms": 600,
        "prefix": std::env::var("BOT_LIVE_NAME_PREFIX").ok(),
        "walker": walker.name,
        "helper": helper.name,
        "baked_stand": tile_json(stand),
        "lever": tile_json(LEVER),
        "cases": [closed_receipt, open_receipt, unknown_receipt, early_receipt, return_receipt],
    });
    write_receipt("clock-tower-rat-gate", &receipt);
    for bot in [&mut walker, &mut helper] {
        if bot.client.ingame {
            bot.client.logout();
        }
    }
}
