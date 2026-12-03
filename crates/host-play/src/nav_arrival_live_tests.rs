//! Ignored live proof that a native Walk settles with its retained receipt.
//!
//! Run with `NAV_ARRIVAL_SCENARIO` set to `return`, `yew`, `tower-top`,
//! `tower-basement`, `lumbridge-door`, `gnome-maze`, or `admission-immune`.
//! Each run requires the copied cache and throwaway HOME under `BOT_EVIDENCE_DIR`.
//! The immunity cell crosses the pack's first kind-134 zone before and after a
//! real antipoison drink, without seeding poison or an NPC.
//! Lumbridge door, tower top and gnome maze observe the tutorial skip before
//! seeding. Tower top and gnome maze relog to restore the item tabs. Gnome maze
//! proves 80 Hitpoints, 40 Defence and six lobsters before Start. Its real danger
//! request must pass the 1% assessment without a global danger override.

use super::*;
use api::snapshot::{GameSnapshot, WorldTile};
use client::render::backend::FrameOutput;
use host::FrameBuf;
use script::native::walk::Walk;
use script::native::{
    ActionError, ActionHandle, NativeTick, Script, ScriptFailure, ScriptFlow, WalkEnd, WalkReceipt,
    WalkRequest,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::task::Poll;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use vault::{Profile, ProfileSettings};

const RETURN_ORIGIN: WorldTile = WorldTile {
    x: 3185,
    z: 3440,
    level: 0,
};
const RETURN_TARGET: WorldTile = WorldTile {
    x: 3017,
    z: 3170,
    level: 0,
};
const YEW_SCENE_SEED: WorldTile = WorldTile {
    x: 3150,
    z: 3230,
    level: 0,
};
// content/maps/m50_50.jm2 places closed door 1533 at 0_50_50_38_10 (shape 0, angle 0).
// doors/configs/doors.loc pairs ids 1533 and 1534 on basic_wall.
// doors/scripts/doors.rs2 opens it for 500 ticks; door_procs moves it one tile west.
const LUMBRIDGE_DOOR_TILE: WorldTile = WorldTile {
    x: 3238,
    z: 3210,
    level: 0,
};
const LUMBRIDGE_DOOR_OPEN_TILE: WorldTile = WorldTile {
    x: 3237,
    z: 3210,
    level: 0,
};
const LUMBRIDGE_DOOR_START: WorldTile = WorldTile {
    x: 3237,
    z: 3210,
    level: 0,
};
const LUMBRIDGE_DOOR_TARGET: WorldTile = WorldTile {
    x: 3239,
    z: 3210,
    level: 0,
};
const LUMBRIDGE_DOOR_CLOSED_ID: i32 = 1533;
const LUMBRIDGE_DOOR_OPEN_ID: i32 = 1534;
const LUMBRIDGE_DOOR_CLOSE_TICKS: u32 = 500;
const LUMBRIDGE_DOOR_WAIT_TIMEOUT: Duration = Duration::from_secs(6 * 60);
const MAINLAND: (i32, i32, i32) = (3220, 3220, 0);
const TOWER_PRIME_START: WorldTile = WorldTile {
    x: 3106,
    z: 3161,
    level: 0,
};
const GNOME_MAZE_START: WorldTile = WorldTile {
    x: 2517,
    z: 3179,
    level: 0,
};
const GNOME_MAZE_TARGET: WorldTile = WorldTile {
    x: 2515,
    z: 3160,
    level: 0,
};
const SETUP_TIMEOUT: Duration = Duration::from_secs(180);
const ANTIPOISON_ID: i32 = 179;
const WALK_TIMEOUT: Duration = Duration::from_secs(12 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scenario {
    Return,
    Yew,
    TowerTop,
    TowerBasement,
    LumbridgeDoor,
    GnomeMaze,
    AdmissionImmune,
}

impl Scenario {
    fn from_env() -> Self {
        match std::env::var("NAV_ARRIVAL_SCENARIO").as_deref() {
            Ok("return") => Self::Return,
            Ok("yew") => Self::Yew,
            Ok("tower-top") => Self::TowerTop,
            Ok("tower-basement") => Self::TowerBasement,
            Ok("lumbridge-door") => Self::LumbridgeDoor,
            Ok("gnome-maze") => Self::GnomeMaze,
            Ok("admission-immune") => Self::AdmissionImmune,
            other => panic!("unknown NAV_ARRIVAL_SCENARIO: {other:?}"),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Return => "return",
            Self::Yew => "yew",
            Self::TowerTop => "tower-top",
            Self::TowerBasement => "tower-basement",
            Self::LumbridgeDoor => "lumbridge-door",
            Self::GnomeMaze => "gnome-maze",
            Self::AdmissionImmune => "admission-immune",
        }
    }

    fn seed(self) -> WorldTile {
        match self {
            Self::Return => RETURN_ORIGIN,
            Self::Yew => YEW_SCENE_SEED,
            // ladders.rs2:114-119 lands at 0_48_49_33_26.
            Self::TowerTop => WorldTile {
                x: 3105,
                z: 3162,
                level: 0,
            },
            // One tile east of the real basement ladder at 0_48_149_31_40.
            Self::TowerBasement => WorldTile {
                x: 3104,
                z: 9576,
                level: 0,
            },
            // Ordinary closed door 1533 at 0_50_50_38_10.
            Self::LumbridgeDoor => LUMBRIDGE_DOOR_START,
            Self::GnomeMaze => GNOME_MAZE_START,
            Self::AdmissionImmune => WorldTile {
                x: MAINLAND.0,
                z: MAINLAND.1,
                level: MAINLAND.2,
            },
        }
    }
}

#[derive(Debug, Clone)]
struct WalkSpec {
    target: WorldTile,
    radius: u16,
    allow_danger_zones: bool,
    food_guard: bool,
    loc_id: Option<i32>,
    loc_name: Option<String>,
    loc_actions: Vec<String>,
}

impl WalkSpec {
    fn return_walk() -> Self {
        Self {
            target: RETURN_TARGET,
            radius: 12,
            allow_danger_zones: false,
            food_guard: false,
            loc_id: None,
            loc_name: None,
            loc_actions: Vec::new(),
        }
    }

    fn crypt_walk() -> Self {
        Self {
            target: WorldTile {
                x: 3249,
                z: 3192,
                level: 0,
            },
            radius: 3,
            allow_danger_zones: false,
            food_guard: false,
            loc_id: None,
            loc_name: None,
            loc_actions: Vec::new(),
        }
    }

    fn gnome_walk() -> Self {
        Self {
            target: GNOME_MAZE_TARGET,
            radius: 0,
            allow_danger_zones: true,
            food_guard: true,
            loc_id: None,
            loc_name: None,
            loc_actions: Vec::new(),
        }
    }

    fn request(&self, required_after: api::quest_progress::EvidenceStamp) -> WalkRequest {
        WalkRequest {
            target: self.target,
            candidate_goals: None,
            radius: self.radius,
            arrival: nav_planner::arrival::ArrivalKind::Reach,
            loc_id: self.loc_id,
            options: script::native::WalkOptions {
                allow_danger_zones: self.allow_danger_zones.then_some(true).into(),
                ..script::native::WalkOptions::default()
            },
            required_after,
            evidence: None,
            cross: Box::default(),
            avoid: Box::default(),
            protect: false,
            food_guard: self.food_guard,
            cure_guard: false,
            allow: script::native::WalkAllow {
                food: self.food_guard,
                ..Default::default()
            },
            dialogue_prefer: Default::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DoorObservation {
    id: i32,
    tile: WorldTile,
    shape: i32,
    angle: i32,
    open_action: bool,
    close_action: bool,
}

#[derive(Debug, Clone, Copy, Default)]
struct SceneProof {
    ingame: bool,
    scene_state: i32,
    player_tile: Option<WorldTile>,
    target_loc_visible: bool,
    target_operable: Option<bool>,
    lumbridge_door: Option<DoorObservation>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum MainlandSetup {
    #[default]
    HopMainland,
    AwaitHop,
    AwaitTutorial,
    AwaitRelog {
        from_session: u64,
    },
    Ready,
}

#[derive(Clone, Copy)]
enum GnomeSetup {
    Seed(usize),
    AwaitFacts,
    Ready,
}

impl Default for GnomeSetup {
    fn default() -> Self {
        Self::Seed(0)
    }
}

#[derive(Default)]
struct LiveState {
    teleport_sent: bool,
    prime_seed_sent: bool,
    prime_open_sent: bool,
    prime_complete: bool,
    first_sample_at: Option<Instant>,
    ready: bool,
    setup_error: Option<String>,
    door_close_wait: Option<Value>,
    mainland_setup: MainlandSetup,
    gnome_setup: GnomeSetup,
    gnome_initial_facts: Option<Value>,
    gnome_ready_facts: Option<Value>,
    gnome_start_facts: Option<Value>,
    seed: Option<WorldTile>,
    target: Option<WalkSpec>,
    admission_immune: Option<AdmissionImmuneState>,
    scene: SceneProof,
    walk_started: bool,
    start_error: Option<String>,
    receipt: Option<Result<WalkReceipt, ActionError>>,
    samples: Vec<Value>,
}

struct NativeWalkScript {
    state: Arc<parking_lot::Mutex<LiveState>>,
    walk: WalkSpec,
    handle: Option<ActionHandle<Walk>>,
}

impl Script for NativeWalkScript {
    fn tick(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        let begin = {
            let mut state = self.state.lock();
            if state.walk_started {
                false
            } else {
                state.walk_started = true;
                true
            }
        };
        if begin {
            if self.walk.food_guard {
                self.state.lock().gnome_start_facts = Some(combat_facts_json(tick.cx.snapshot()));
            }
            match tick
                .actions
                .begin::<Walk>(self.walk.request(tick.cx.evidence()), &mut tick.cx)
            {
                Ok(handle) => self.handle = Some(handle),
                Err(error) => {
                    self.state.lock().start_error = Some(format!("native Walk begin: {error:?}"));
                }
            }
        }

        if let Some(handle) = &self.handle {
            if let Poll::Ready(result) = tick.actions.poll(handle, &mut tick.cx) {
                self.state.lock().receipt = Some(result);
                self.handle = None;
            }
        }
        Ok(ScriptFlow::Continue)
    }
}

#[derive(Clone)]
struct RouteSample {
    request_id: u64,
    generation: u64,
    route: crate::walk_plan::RoutePath,
}
#[derive(Default)]
struct AdmissionImmuneState {
    seeds_sent: usize,
    drink_requested: bool,
    drink_sent: bool,
    drink_error: Option<String>,
    drink_line_tick: Option<u32>,
    immune_walk_ready: bool,
    first_result: Option<Result<WalkReceipt, ActionError>>,
    second_result: Option<Result<WalkReceipt, ActionError>>,
    start_error: Option<String>,
}

#[derive(Clone, Copy)]
struct ImmuneFixture {
    zone_index: u16,
    zone_npc_id: i32,
    zone_spawn: WorldTile,
    zone_bounds: [i32; 4],
    origin: WorldTile,
    destination: WorldTile,
}

fn route_crosses_zone(
    route: nav_planner::contract::RouteView<'_>,
    table: &nav_planner::zones::ZoneTable,
    zone_index: u16,
) -> bool {
    let mut crosses = false;
    for leg in route.legs() {
        let Some(tiles) = leg.walk_tiles() else {
            return false;
        };
        crosses = crosses
            || tiles
                .iter()
                .any(|tile| table.at(*tile).any(|index| index == zone_index));
    }
    crosses
}

fn first_kind_134_fixture(world: &nav_planner::world::NavWorld) -> ImmuneFixture {
    let table = world
        .graph
        .zones
        .as_ref()
        .expect("R289 pack contains the content-derived zone table");
    let kinds = table.kinds();
    let (index, zone) = table
        .zones()
        .iter()
        .enumerate()
        .find(|(_, zone)| {
            kinds
                .get(usize::from(zone.kind))
                .is_some_and(|kind| kind.npc_id == 134)
        })
        .expect("R289 pack contains a kind-134 poison zone");
    let zone_index = u16::try_from(index).expect("zone index fits the pack format");
    assert!(zone.level <= 3, "kind-134 zone has a world plane");
    let level = i32::from(zone.level);
    let state = nav_planner::WorldState::empty().with_map_members(true);
    let options = nav_planner::router::FindOptions {
        zones: nav_planner::zones::ZoneExempt::all(),
        ..Default::default()
    };
    for offset in -8..=8 {
        let z = zone.spawn_z.saturating_add(offset);
        let x = zone.spawn_x.saturating_add(offset);
        for (origin, destination) in [
            (
                WorldTile {
                    x: zone.min_x.saturating_sub(1),
                    z,
                    level,
                },
                WorldTile {
                    x: zone.max_x.saturating_add(1),
                    z,
                    level,
                },
            ),
            (
                WorldTile {
                    x: zone.max_x.saturating_add(1),
                    z,
                    level,
                },
                WorldTile {
                    x: zone.min_x.saturating_sub(1),
                    z,
                    level,
                },
            ),
            (
                WorldTile {
                    x,
                    z: zone.min_z.saturating_sub(1),
                    level,
                },
                WorldTile {
                    x,
                    z: zone.max_z.saturating_add(1),
                    level,
                },
            ),
            (
                WorldTile {
                    x,
                    z: zone.max_z.saturating_add(1),
                    level,
                },
                WorldTile {
                    x,
                    z: zone.min_z.saturating_sub(1),
                    level,
                },
            ),
        ] {
            if table.at(origin).any(|index| index == zone_index)
                || table.at(destination).any(|index| index == zone_index)
            {
                continue;
            }
            let Ok(route) = nav_planner::router::find_with(
                &world.collision,
                &world.graph,
                origin,
                destination,
                options,
                &state,
            ) else {
                continue;
            };
            let Ok(route) = nav_planner::producer::route_view(world, &route) else {
                continue;
            };
            if route_crosses_zone(route, table, zone_index) {
                return ImmuneFixture {
                    zone_index,
                    zone_npc_id: kinds[usize::from(zone.kind)].npc_id,
                    zone_spawn: WorldTile {
                        x: zone.spawn_x,
                        z: zone.spawn_z,
                        level,
                    },
                    zone_bounds: [zone.min_x, zone.min_z, zone.max_x, zone.max_z],
                    origin,
                    destination,
                };
            }
        }
    }
    panic!("first kind-134 zone {zone_index} has no walk-only crossing in its spawn neighborhood")
}

#[derive(Default)]
struct ImmuneNavLines(std::sync::Mutex<Vec<Value>>);

static IMMUNE_NAV_LINES: ImmuneNavLines = ImmuneNavLines(std::sync::Mutex::new(Vec::new()));
static IMMUNE_NAV_INSTALL: std::sync::Once = std::sync::Once::new();

impl api::hostlog::Sink for ImmuneNavLines {
    fn record(&self, record: &api::hostlog::Record<'_>) {
        if matches!(record.source, api::hostlog::Source::Nav) {
            self.0.lock().unwrap().push(json!({
                "slot": record.slot,
                "tick": record.tick,
                "message": record.message,
            }));
        }
    }
}

fn immune_nav_logs_since(offset: usize, account: &str) -> Vec<Value> {
    IMMUNE_NAV_LINES
        .0
        .lock()
        .unwrap()
        .iter()
        .skip(offset)
        .filter(|row| row["slot"].as_str() == Some(account))
        .cloned()
        .collect()
}

fn poison_risk_line(logs: &[Value], expected: &str, pulse: &str) -> Option<Value> {
    logs.iter()
        .find(|row| {
            row["message"].as_str().is_some_and(|message| {
                message.starts_with("risk=")
                    && message.contains(expected)
                    && message.contains(pulse)
            })
        })
        .cloned()
}

fn poison_log_tick(message: &str, field: &str) -> Option<u32> {
    let value = message.split_once(&format!("{field}=Some("))?.1;
    value.split_once(')')?.0.parse().ok()
}

fn condition_sample(play: &Play, account: &str) -> Option<Value> {
    let navs = play.nav.navs.lock().unwrap();
    let bot = navs.get(account)?;
    let condition = bot.condition.published();
    Some(json!({
        "tick": condition.tick,
        "poison": format!("{:?}", condition.poison),
        "antipoison_doses": condition.cures.antipoison,
        "session": format!("{:?}", condition.session),
    }))
}

fn wait_for_clear(play: &Play, account: &str) -> Option<Value> {
    let deadline = Instant::now() + SETUP_TIMEOUT;
    loop {
        if let Some(sample) = condition_sample(play, account) {
            if sample["poison"] == "Clear" {
                return Some(sample);
            }
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

struct ImmuneWalkObservation {
    route: Option<RouteSample>,
    risk: Option<Value>,
    result: Option<Result<WalkReceipt, ActionError>>,
    error: Option<String>,
}

fn wait_for_immune_walk(
    play: &Play,
    state: &Arc<parking_lot::Mutex<LiveState>>,
    account: &str,
    after_request_id: Option<u64>,
    second: bool,
) -> ImmuneWalkObservation {
    let deadline = Instant::now() + WALK_TIMEOUT;
    let mut route = None;
    let mut risk = None;
    let (result, error) = loop {
        if route.is_none() {
            if let Some(sample) = route_sample(play, account) {
                if after_request_id.is_none_or(|after| sample.request_id > after) {
                    route = Some(sample);
                }
            }
        }
        if risk.is_none() {
            if let (Some(route), Some(sample)) = (route.as_ref(), risk_sample(play, account)) {
                if sample["request_id"].as_u64() == Some(route.request_id) {
                    risk = Some(sample);
                }
            }
        }
        let (observed_result, observed_error) = {
            let state = state.lock();
            let proof = state
                .admission_immune
                .as_ref()
                .expect("immune scenario retains its proof state");
            (
                if second {
                    proof.second_result.clone()
                } else {
                    proof.first_result.clone()
                },
                proof
                    .start_error
                    .clone()
                    .or_else(|| state.setup_error.clone()),
            )
        };
        if observed_result.is_some() || observed_error.is_some() {
            break (observed_result, observed_error);
        }
        if Instant::now() >= deadline {
            break (
                None,
                Some(format!("native Walk wait exceeded {WALK_TIMEOUT:?}")),
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    if route.is_none() {
        route = route_sample(play, account)
            .filter(|sample| after_request_id.is_none_or(|after| sample.request_id > after));
    }
    if risk.is_none() {
        if let (Some(route), Some(sample)) = (route.as_ref(), risk_sample(play, account)) {
            if sample["request_id"].as_u64() == Some(route.request_id) {
                risk = Some(sample);
            }
        }
    }
    ImmuneWalkObservation {
        route,
        risk,
        result,
        error,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ImmuneWalkStage {
    First,
    AwaitDrink,
    Second,
    Done,
}

struct AdmissionImmuneWalkScript {
    state: Arc<parking_lot::Mutex<LiveState>>,
    walk: WalkSpec,
    return_target: WorldTile,
    handle: Option<ActionHandle<Walk>>,
    stage: ImmuneWalkStage,
}

impl Script for AdmissionImmuneWalkScript {
    fn tick(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        if self.handle.is_none() {
            if self.stage == ImmuneWalkStage::AwaitDrink
                && self
                    .state
                    .lock()
                    .admission_immune
                    .as_ref()
                    .is_some_and(|proof| proof.immune_walk_ready)
            {
                self.walk.target = self.return_target;
                self.stage = ImmuneWalkStage::Second;
            }
            if matches!(self.stage, ImmuneWalkStage::First | ImmuneWalkStage::Second) {
                self.state.lock().walk_started = true;
                match tick
                    .actions
                    .begin::<Walk>(self.walk.request(tick.cx.evidence()), &mut tick.cx)
                {
                    Ok(handle) => self.handle = Some(handle),
                    Err(error) => {
                        self.state
                            .lock()
                            .admission_immune
                            .as_mut()
                            .expect("immune scenario retains its proof state")
                            .start_error = Some(format!("native Walk begin: {error:?}"));
                        self.stage = ImmuneWalkStage::Done;
                    }
                }
            }
        }
        if let Some(handle) = &self.handle {
            if let Poll::Ready(result) = tick.actions.poll(handle, &mut tick.cx) {
                let mut state = self.state.lock();
                let proof = state
                    .admission_immune
                    .as_mut()
                    .expect("immune scenario retains its proof state");
                if self.stage == ImmuneWalkStage::First {
                    proof.first_result = Some(result);
                    self.stage = ImmuneWalkStage::AwaitDrink;
                } else {
                    proof.second_result = Some(result);
                    self.stage = ImmuneWalkStage::Done;
                }
                self.handle = None;
            }
        }
        Ok(ScriptFlow::Continue)
    }
}

fn run_admission_immune_proof(
    evidence: &EvidenceContext<'_>,
    run_dir: &Path,
    mailbox: &FrameBuf,
    state: &Arc<parking_lot::Mutex<LiveState>>,
    walk: &WalkSpec,
    world: &nav_planner::world::NavWorld,
    fixture: ImmuneFixture,
) {
    let EvidenceContext {
        play,
        account,
        stamp: timestamp,
        ..
    } = *evidence;
    let setup_scene = state.lock().scene;
    let initial_condition = wait_for_clear(play, account).unwrap_or(Value::Null);
    let mut initial_report = evidence.document(
        "clear-condition-with-held-dose",
        Some(walk),
        setup_scene,
        None,
        None,
        None,
    );
    initial_report["antipoison_immunity"] = json!({
        "zone": {
            "index": fixture.zone_index,
            "npc_id": fixture.zone_npc_id,
            "spawn": fixture.zone_spawn,
            "bounds": fixture.zone_bounds,
        },
        "condition": &initial_condition,
        "dose_id": ANTIPOISON_ID,
        "dose_count": initial_condition["antipoison_doses"],
        "poison_seeded": false,
    });
    let initial_png = write_capture(
        run_dir,
        timestamp,
        "02-clear-held-dose",
        initial_condition["poison"] != "Clear" || initial_condition["antipoison_doses"] != 1,
        initial_report,
        mailbox,
    );
    assert!(
        initial_png,
        "save the clear-condition and held-dose evidence"
    );
    assert_eq!(
        initial_condition["poison"], "Clear",
        "the owned account must be observed Clear before the first admission"
    );
    assert_eq!(
        initial_condition["antipoison_doses"], 1,
        "the fresh owned account must hold exactly the seeded antipoison dose"
    );

    let initial_logs = IMMUNE_NAV_LINES.0.lock().unwrap().len();
    let start_handle = play.script_start_handle();
    match start_handle.start_test_script(
        account,
        Box::new(AdmissionImmuneWalkScript {
            state: Arc::clone(state),
            walk: walk.clone(),
            return_target: fixture.origin,
            handle: None,
            stage: ImmuneWalkStage::First,
        }),
        None,
    ) {
        Ok(run) => {
            if play.script_native_run(account) != Some(run) {
                state
                    .lock()
                    .admission_immune
                    .as_mut()
                    .expect("immune scenario retains its proof state")
                    .start_error = Some("installed native run key was not retained".into());
            }
            play.wake(account);
        }
        Err(error) => {
            state
                .lock()
                .admission_immune
                .as_mut()
                .expect("immune scenario retains its proof state")
                .start_error = Some(error);
        }
    }
    let first = wait_for_immune_walk(play, state, account, None, false);
    let first_scene = state.lock().scene;
    let first_logs = immune_nav_logs_since(initial_logs, account);
    let first_message = poison_risk_line(&first_logs, "poison=Clear", "pulse=6");
    let first_hit = first_message
        .as_ref()
        .and_then(|row| row["message"].as_str())
        .and_then(|message| poison_log_tick(message, "poison_first_hit"));
    let first_mark = first_message
        .as_ref()
        .and_then(|row| row["message"].as_str())
        .and_then(|message| poison_log_tick(message, "poison_first_mark"));
    let table = world
        .graph
        .zones
        .as_ref()
        .expect("R289 pack contains the zone table");
    let first_crossing = first
        .route
        .as_ref()
        .and_then(|sample| sample.route.view_in(world))
        .is_some_and(|route| {
            route.destination() == walk.target
                && route_crosses_zone(route, table, fixture.zone_index)
        });
    let first_arrived = matches!(
        first.result.as_ref(),
        Some(Ok(receipt)) if receipt.end == WalkEnd::Arrived
    );
    let first_valid = first_arrived
        && first_crossing
        && first.risk.as_ref().is_some_and(|risk| {
            risk["poison"] == "Clear"
                && risk["hp_max"] == 99
                && risk["defence"] == 99
                && risk["request_id"].as_u64()
                    == first.route.as_ref().map(|sample| sample.request_id)
                && risk["crossings"].as_u64().is_some_and(|count| count > 0)
                && risk["crossing_max_poison"] == 6
        })
        && first_hit
            .zip(first_mark)
            .is_some_and(|(hit, mark)| mark == hit + 1);
    let mut first_report = evidence.document(
        "poison-clear-first-admission",
        Some(walk),
        first_scene,
        first.route.as_ref(),
        first.result.as_ref(),
        first.error.as_deref(),
    );
    first_report["admission_immunity"] = json!({
        "zone": {
            "index": fixture.zone_index,
            "npc_id": fixture.zone_npc_id,
            "spawn": fixture.zone_spawn,
            "bounds": fixture.zone_bounds,
        },
        "starting_condition": &initial_condition,
        "route_crossed_zone": first_crossing,
        "risk_assessment": &first.risk,
        "nav_logs": &first_logs,
        "poison_first_hit": first_hit,
        "poison_first_mark": first_mark,
        "native_walk_receipt": receipt_json(first.result.as_ref()),
        "poison_seeded": false,
        "passed": first_valid,
    });
    let first_png = write_capture(
        run_dir,
        timestamp,
        "03-first-clear-walk",
        !first_valid,
        first_report,
        mailbox,
    );
    assert!(
        first_png,
        "save the first clear-admission scene and evidence"
    );
    assert!(
        first_valid,
        "kind-134 native Walk must arrive with Clear poison, one held antipoison, a pulse-6 admission, and first-hit/mark ticks H/H+1; route={:?}, risk={:?}, result={:?}, log={first_message:?}",
        route_json(first.route.as_ref(), Some(world)),
        first.risk,
        first.result
    );
    eprintln!(
        "L-ADMIT-IMMUNE clear nav: {}",
        first_message
            .as_ref()
            .and_then(|row| row["message"].as_str())
            .unwrap_or_default()
    );

    {
        let mut state = state.lock();
        state
            .admission_immune
            .as_mut()
            .expect("immune scenario retains its proof state")
            .drink_requested = true;
    }
    play.wake(account);
    let drink_deadline = Instant::now() + SETUP_TIMEOUT;
    let (drink_sent, drink_line_tick, drink_error, immune_condition) = loop {
        let (sent, line_tick, error) = {
            let state = state.lock();
            let proof = state
                .admission_immune
                .as_ref()
                .expect("immune scenario retains its proof state");
            (
                proof.drink_sent,
                proof.drink_line_tick,
                proof.drink_error.clone(),
            )
        };
        let condition = condition_sample(play, account);
        if sent
            && line_tick.is_some()
            && condition.as_ref().is_some_and(|sample| {
                sample["poison"]
                    .as_str()
                    .is_some_and(|poison| poison.starts_with("Immune {"))
                    && sample["antipoison_doses"] == 0
            })
        {
            break (sent, line_tick, error, condition);
        }
        if error.is_some() || Instant::now() >= drink_deadline {
            break (sent, line_tick, error, condition);
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let drink_ok = drink_sent
        && drink_line_tick.is_some()
        && drink_error.is_none()
        && immune_condition.as_ref().is_some_and(|sample| {
            sample["poison"]
                .as_str()
                .is_some_and(|poison| poison.starts_with("Immune {"))
                && sample["antipoison_doses"] == 0
        });
    let (drink_scene, first_result) = {
        let state = state.lock();
        let proof = state
            .admission_immune
            .as_ref()
            .expect("immune scenario retains its proof state");
        (state.scene, proof.first_result.clone())
    };
    let mut drink_report = evidence.document(
        "antipoison-drink-immunity-observed",
        Some(walk),
        drink_scene,
        first.route.as_ref(),
        first_result.as_ref(),
        drink_error.as_deref(),
    );
    drink_report["antipoison_immunity"] = json!({
        "item_id": ANTIPOISON_ID,
        "alias": "1doseantipoison",
        "starting_condition": &initial_condition,
        "drink_sent": drink_sent,
        "drink_line_tick": drink_line_tick,
        "condition_after_drink": &immune_condition,
        "dose_count_after_drink": immune_condition
            .as_ref()
            .map(|sample| sample["antipoison_doses"].clone()),
        "poison_seeded": false,
        "passed": drink_ok,
    });
    let drink_png = write_capture(
        run_dir,
        timestamp,
        "04-antipoison-immune",
        !drink_ok,
        drink_report,
        mailbox,
    );
    assert!(drink_png, "save the observed antipoison-immunity scene");
    assert!(
        drink_ok,
        "a real one-dose antipoison Drink must be logged and publish Immune with no held dose: sent={drink_sent}, line_tick={drink_line_tick:?}, error={drink_error:?}, condition={immune_condition:?}"
    );

    let second_log_start = IMMUNE_NAV_LINES.0.lock().unwrap().len();
    // Walk back across the same zone under the observed immunity. No second
    // seed teleport or relog can alter the condition between the two walks.
    state
        .lock()
        .admission_immune
        .as_mut()
        .expect("immune scenario retains its proof state")
        .immune_walk_ready = true;
    play.wake(account);
    let second = wait_for_immune_walk(
        play,
        state,
        account,
        first.route.as_ref().map(|sample| sample.request_id),
        true,
    );
    let second_scene = state.lock().scene;
    let second_logs = immune_nav_logs_since(second_log_start, account);
    let second_message = poison_risk_line(&second_logs, "poison=Immune {", "pulse=0");
    let second_arrived = matches!(
        second.result.as_ref(),
        Some(Ok(receipt)) if receipt.end == WalkEnd::Arrived
    );
    let second_crossing = second
        .route
        .as_ref()
        .and_then(|sample| sample.route.view_in(world))
        .is_some_and(|route| {
            route.destination() == fixture.origin
                && route_crosses_zone(route, table, fixture.zone_index)
        });
    let second_valid = second_arrived
        && second_crossing
        && second.risk.as_ref().is_some_and(|risk| {
            risk["poison"]
                .as_str()
                .is_some_and(|poison| poison.starts_with("Immune {"))
                && risk["request_id"].as_u64()
                    == second.route.as_ref().map(|sample| sample.request_id)
                && risk["crossings"].as_u64().is_some_and(|count| count > 0)
                && risk["crossing_max_poison"] == 0
        })
        && second_message
            .as_ref()
            .and_then(|row| row["message"].as_str())
            .is_some_and(|message| {
                message.contains("poison_first_hit=None")
                    && message.contains("poison_first_mark=None")
            });
    let return_walk = WalkSpec {
        target: fixture.origin,
        ..walk.clone()
    };
    let mut final_report = evidence.document(
        "immune-second-admission-terminal",
        Some(&return_walk),
        second_scene,
        second.route.as_ref(),
        second.result.as_ref(),
        second.error.as_deref(),
    );
    final_report["admission_immunity"] = json!({
        "zone": {
            "index": fixture.zone_index,
            "npc_id": fixture.zone_npc_id,
            "spawn": fixture.zone_spawn,
            "bounds": fixture.zone_bounds,
        },
        "first_clear_admission": {
            "risk_assessment": &first.risk,
            "nav_logs": &first_logs,
            "native_walk_receipt": receipt_json(first.result.as_ref()),
            "route_crossed_zone": first_crossing,
        },
        "antipoison": {
            "item_id": ANTIPOISON_ID,
            "alias": "1doseantipoison",
            "drink_sent": drink_sent,
            "drink_line_tick": drink_line_tick,
            "condition_after_drink": &immune_condition,
            "dose_count_after_drink": 0,
        },
        "second_immune_admission": {
            "risk_assessment": &second.risk,
            "nav_logs": &second_logs,
            "native_walk_receipt": receipt_json(second.result.as_ref()),
            "route_crossed_zone": second_crossing,
        },
        "poison_seeded": false,
        "passed": second_valid,
    });
    let final_png = write_capture(
        run_dir,
        timestamp,
        "05-second-immune-walk",
        !second_valid,
        final_report,
        mailbox,
    );
    assert!(
        final_png,
        "save the second immune-admission scene and evidence"
    );
    assert!(
        second_valid,
        "kind-134 native Walk must arrive under observed antipoison immunity with zero pulse and no first poison hit/mark; route={:?}, risk={:?}, result={:?}, log={second_message:?}",
        route_json(second.route.as_ref(), Some(world)),
        second.risk,
        second.result
    );
    eprintln!(
        "L-ADMIT-IMMUNE immune nav: {}",
        second_message
            .as_ref()
            .and_then(|row| row["message"].as_str())
            .unwrap_or_default()
    );
}

fn stamp_utc() -> String {
    format!(
        "{}Z",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock")
            .as_secs()
    )
}

pub(super) fn absolute_env_path(name: &str) -> PathBuf {
    let path = PathBuf::from(
        std::env::var_os(name).unwrap_or_else(|| panic!("{name} must be explicitly supplied")),
    );
    assert!(
        path.is_absolute(),
        "{name} must be absolute: {}",
        path.display()
    );
    path
}

pub(super) fn required_directory(name: &str, evidence_root: &Path) -> PathBuf {
    let supplied = absolute_env_path(name);
    let canonical = std::fs::canonicalize(&supplied)
        .unwrap_or_else(|error| panic!("resolve {name} {}: {error}", supplied.display()));
    assert!(
        canonical.is_dir(),
        "{name} must be a directory: {}",
        canonical.display()
    );
    assert!(
        canonical.starts_with(evidence_root),
        "{name} must resolve inside BOT_EVIDENCE_DIR to a throwaway copy: {}",
        canonical.display()
    );
    canonical
}

fn chebyshev(from: WorldTile, to: WorldTile) -> u32 {
    from.x.abs_diff(to.x).max(from.z.abs_diff(to.z))
}

/// Returns the observed closed or normal open state of the selected door.
fn lumbridge_door_observation(snapshot: &GameSnapshot) -> Option<DoorObservation> {
    snapshot
        .locs()
        .iter()
        .find(|loc| {
            (loc.id == LUMBRIDGE_DOOR_CLOSED_ID && loc.tile == LUMBRIDGE_DOOR_TILE)
                || (loc.id == LUMBRIDGE_DOOR_OPEN_ID && loc.tile == LUMBRIDGE_DOOR_OPEN_TILE)
        })
        .map(|loc| DoorObservation {
            id: loc.id,
            tile: loc.tile,
            shape: loc.shape,
            angle: loc.angle,
            open_action: loc
                .actions
                .iter()
                .flatten()
                .any(|action| action.eq_ignore_ascii_case("Open")),
            close_action: loc
                .actions
                .iter()
                .flatten()
                .any(|action| action.eq_ignore_ascii_case("Close")),
        })
}

fn door_observation_json(door: Option<DoorObservation>) -> Value {
    door.map_or(Value::Null, |door| {
        json!({
            "id": door.id,
            "tile": door.tile,
            "shape": door.shape,
            "angle": door.angle,
            "open_action": door.open_action,
            "close_action": door.close_action,
        })
    })
}

fn lumbridge_door_is_closed(door: Option<DoorObservation>) -> bool {
    door.is_some_and(|door| {
        door.id == LUMBRIDGE_DOOR_CLOSED_ID
            && door.tile == LUMBRIDGE_DOOR_TILE
            && door.shape == 0
            && door.angle == 0
            && door.open_action
    })
}

fn lumbridge_door_is_open(door: Option<DoorObservation>) -> bool {
    door.is_some_and(|door| {
        door.id == LUMBRIDGE_DOOR_OPEN_ID
            && door.tile == LUMBRIDGE_DOOR_OPEN_TILE
            && door.shape == 0
            && door.angle == 1
            && door.close_action
    })
}

#[derive(Debug, Clone, Copy, Default)]
struct LumbridgeDoorWalkEvidence {
    opened_during_walk: bool,
    player_on_door_tile_after_open: bool,
    player_at_target_after_door_tile: bool,
}

fn lumbridge_door_walk_evidence(samples: &[Value]) -> LumbridgeDoorWalkEvidence {
    let mut evidence = LumbridgeDoorWalkEvidence::default();
    for sample in samples {
        if !sample["walking"].as_bool().unwrap_or(false) {
            continue;
        }
        let door = &sample["lumbridge_door"];
        if door["id"].as_i64() == Some(i64::from(LUMBRIDGE_DOOR_OPEN_ID))
            && door["tile"] == json!(LUMBRIDGE_DOOR_OPEN_TILE)
            && door["shape"].as_i64() == Some(0)
            && door["angle"].as_i64() == Some(1)
            && door["close_action"].as_bool() == Some(true)
        {
            evidence.opened_during_walk = true;
        }
        if evidence.opened_during_walk && sample["tile"] == json!(LUMBRIDGE_DOOR_TILE) {
            evidence.player_on_door_tile_after_open = true;
        }
        if evidence.player_on_door_tile_after_open && sample["tile"] == json!(LUMBRIDGE_DOOR_TARGET)
        {
            evidence.player_at_target_after_door_tile = true;
        }
    }
    evidence
}

/// The approximate Lumbridge point only opens the live scene. The destination
/// is always selected from the scene's loaded loc facts, never from a guessed id.
fn yew_walk(snapshot: &GameSnapshot, origin: WorldTile) -> Option<WalkSpec> {
    snapshot
        .locs()
        .iter()
        .filter_map(|loc| {
            let name = loc.name.as_deref()?;
            if !name.to_ascii_lowercase().contains("yew")
                || !loc
                    .actions
                    .iter()
                    .flatten()
                    .any(|action| action.eq_ignore_ascii_case("Chop down"))
            {
                return None;
            }
            let distance = chebyshev(origin, loc.tile);
            if distance <= 1 || distance > 52 {
                return None;
            }
            Some((
                distance,
                WalkSpec {
                    target: loc.tile,
                    radius: 1,
                    allow_danger_zones: false,
                    food_guard: false,
                    loc_id: Some(loc.id),
                    loc_name: Some(name.to_owned()),
                    loc_actions: loc.actions.iter().flatten().cloned().collect(),
                },
            ))
        })
        .max_by_key(|(distance, _)| *distance)
        .map(|(_, walk)| walk)
}

fn diagnostic_view(snapshot: &GameSnapshot) -> api::snapshot::SnapshotView<'_> {
    api::snapshot::SnapshotView::new(
        Some(snapshot),
        api::quest_progress::EvidenceStamp {
            run: api::selected::RunKey {
                slot: 0,
                run: 0,
                session: 0,
            },
            tick: u64::from(snapshot.tick()),
            sequence: u64::from(snapshot.tick()),
        },
    )
}

fn combat_input(view: api::snapshot::SnapshotView<'_>) -> Option<script::combat::risk::RiskInput> {
    let frame = script::combat::frame::Frame::borrow(view)?;
    let tables = script::combat::guard::shared_tables().ok()?;
    let mut threats = script::combat::ThreatSet::default();
    threats.observe(&frame, &tables, frame.tick);
    Some(script::combat::risk::RiskInput::capture(
        &frame,
        &tables,
        &threats,
        api::condition::PoisonState::Unknown { since: frame.tick },
        false,
    ))
}

fn combat_facts_json(view: api::snapshot::SnapshotView<'_>) -> Value {
    json!({
        "stats": view.stats().map(|observed| observed.value.iter()
            .filter(|stat| matches!(stat.index, 1 | 3 | 5))
            .map(|stat| json!({
                "index": stat.index, "effective": stat.effective, "base": stat.base,
            })).collect::<Vec<_>>()),
        "inventory_available": view.inventory().is_some(),
        "inventory_capacity": view.inventory_capacity().map(|observed| observed.value),
        "equipment_available": view.equipment().is_some(),
        "combat_level": view.local_player().map(|observed| observed.value.player.combat_level),
        "run_varp": view.varps().and_then(|observed| observed.value.iter()
            .find(|varp| varp.index == 173).map(|varp| varp.value)),
        "input": combat_input(view).map(|input| json!({
            "missing_facts": input.missing_facts(),
            "overflow": input.overflow(),
            "hp": input.hp,
            "hp_max": input.hp_max,
            "defence": input.defence,
            "prayer_base": input.prayer_base,
            "combat": input.combat,
            "foods": input.food_iter().collect::<Vec<_>>(),
        })),
    })
}

fn gnome_facts_ready(snapshot: &GameSnapshot) -> bool {
    combat_input(diagnostic_view(snapshot)).is_some_and(|input| {
        !input.missing_facts()
            && !input.overflow()
            && input.hp == 80
            && input.hp_max == 80
            && input.defence == 40
            && input.combat.is_some_and(|level| level > 0 && level < 57)
            && input.food_iter().any(|(id, count)| id == 379 && count == 6)
    })
}

fn prepare_mainland_account(
    client: &mut client::client::Client,
    snapshot: &GameSnapshot,
    arm: &SlotArm,
    state: &mut LiveState,
    restore_item_tabs: bool,
) -> bool {
    if state.setup_error.is_some() {
        return false;
    }
    let ingame = client.ingame && client.scene_state == 2;
    match state.mainland_setup {
        MainlandSetup::HopMainland if ingame => {
            let (x, z, level) = MAINLAND;
            if !api::interact::cheat(client, &api::interact::tele_args(level, x, z)).is_sent() {
                state.setup_error = Some("Mainland teleport was refused".into());
                return false;
            }
            state.mainland_setup = MainlandSetup::AwaitHop;
        }
        MainlandSetup::AwaitHop if ingame && snapshot.tile() == Some(MAINLAND) => {
            // The hop closes player_kit. Its queued stage-1 write runs before the
            // mainland observation (tutorial.rs2:136-141, World.ts:351-409).
            for command in ["setvar tutorial 1000", "getvar tutorial"] {
                if !api::interact::cheat(client, command).is_sent() {
                    state.setup_error = Some(format!("Tutorial command was refused: {command}"));
                    return false;
                }
            }
            state.mainland_setup = MainlandSetup::AwaitTutorial;
        }
        MainlandSetup::AwaitTutorial
            if ingame
                && (snapshot
                    .chat_lines()
                    .iter()
                    .any(|line| line.text.eq_ignore_ascii_case("get tutorial: 1000"))
                    || snapshot
                        .chat_modal_texts()
                        .iter()
                        .any(|line| line.eq_ignore_ascii_case("get tutorial: 1000"))) =>
        {
            if !restore_item_tabs {
                state.mainland_setup = MainlandSetup::Ready;
                return true;
            }
            let ifaces = Arc::clone(&client.ifaces);
            if !api::interact::logout(client, &ifaces) {
                state.setup_error = Some("Tutorial logout interface was unavailable".into());
            } else {
                // Tutorial clears both item tabs. A varp cheat alone does not
                // restore them: login.rs2 initalltabs transmits inventory/worn.
                arm.arm_explicit_login();
                state.mainland_setup = MainlandSetup::AwaitRelog {
                    from_session: client.gens.session,
                };
            }
        }
        MainlandSetup::AwaitRelog { from_session }
            if ingame
                && client.gens.session != from_session
                && diagnostic_view(snapshot).inventory().is_some()
                && diagnostic_view(snapshot).equipment().is_some() =>
        {
            state.mainland_setup = MainlandSetup::Ready;
        }
        MainlandSetup::Ready => return true,
        _ => {}
    }
    false
}

fn prepare_gnome_account(
    client: &mut client::client::Client,
    snapshot: &GameSnapshot,
    state: &mut LiveState,
) -> bool {
    const SEEDS: [&str; 3] = [
        "setstat hitpoints 80",
        "setstat defence 40",
        "give lobster 6",
    ];
    let ingame = client.ingame && client.scene_state == 2;
    match state.gnome_setup {
        GnomeSetup::Seed(index) if ingame => {
            if !api::interact::cheat(client, SEEDS[index]).is_sent() {
                state.setup_error = Some(format!("Gnome seed was refused: {}", SEEDS[index]));
            }
            state.gnome_setup = if index + 1 == SEEDS.len() {
                GnomeSetup::AwaitFacts
            } else {
                GnomeSetup::Seed(index + 1)
            };
        }
        GnomeSetup::AwaitFacts if ingame && gnome_facts_ready(snapshot) => {
            state.gnome_ready_facts = Some(combat_facts_json(diagnostic_view(snapshot)));
            state.gnome_setup = GnomeSetup::Ready;
        }
        GnomeSetup::Ready => return true,
        _ => {}
    }
    false
}

fn teleport_to_seed(client: &mut client::client::Client, seed: WorldTile, state: &mut LiveState) {
    let command = api::interact::tele_args(seed.level, seed.x, seed.z);
    if !api::interact::cheat(client, &command).is_sent() {
        state.setup_error = Some(format!("Teleport to {seed:?} was refused"));
    }
}

fn frame_hook(
    state: Arc<parking_lot::Mutex<LiveState>>,
    account: String,
    scenario: Scenario,
    door_state_changed: Arc<parking_lot::Condvar>,
    arm: Arc<SlotArm>,
    prime_tower_door: bool,
) -> impl Fn(&mut client::client::Client, &str, crate::SlotFrameInput) + Send + Sync + 'static {
    let prepare_mainland = matches!(
        scenario,
        Scenario::GnomeMaze
            | Scenario::LumbridgeDoor
            | Scenario::TowerTop
            | Scenario::AdmissionImmune
    );
    move |client, username, _hold| {
        if username != account {
            return;
        }
        client.set_draw(true);
        let mut snapshot = GameSnapshot::new();
        snapshot.rebuild(client);
        let tile = snapshot
            .tile()
            .map(|(x, z, level)| WorldTile { x, z, level });
        let mut state = state.lock();
        let seed = state.seed.unwrap_or_else(|| scenario.seed());
        if scenario == Scenario::Yew
            && state.target.is_none()
            && state.teleport_sent
            && tile == Some(seed)
            && client.ingame
            && client.scene_state == 2
        {
            state.target = yew_walk(&snapshot, seed);
        }
        let lumbridge_door = if scenario == Scenario::LumbridgeDoor {
            lumbridge_door_observation(&snapshot)
        } else {
            None
        };
        state.scene = SceneProof {
            ingame: client.ingame,
            scene_state: client.scene_state,
            player_tile: tile,
            target_loc_visible: state.target.as_ref().is_some_and(|target| {
                target.loc_id.is_some_and(|id| {
                    snapshot
                        .locs()
                        .iter()
                        .any(|loc| loc.id == id && loc.tile == target.target)
                })
            }),
            target_operable: state.target.as_ref().and_then(|target| {
                let id = target.loc_id?;
                let loc = snapshot
                    .locs()
                    .iter()
                    .find(|loc| loc.id == id && loc.tile == target.target)?;
                tile.and_then(|from| {
                    api::query::loc_approach::can_operate_from(loc, snapshot.scene(), from)
                })
            }),
            lumbridge_door,
        };
        if let Some(proof) = state.admission_immune.as_mut() {
            if proof.drink_line_tick.is_none()
                && snapshot
                    .chat_lines()
                    .iter()
                    .any(|line| line.text == "You drink some of your antipoison potion.")
            {
                proof.drink_line_tick = Some(snapshot.tick());
            }
        }
        if scenario == Scenario::LumbridgeDoor {
            door_state_changed.notify_all();
        }
        if state.samples.last().and_then(|row| row["tick"].as_u64())
            != Some(u64::from(snapshot.tick()))
        {
            let walking = state.walk_started;
            let elapsed_ms = state
                .first_sample_at
                .get_or_insert_with(Instant::now)
                .elapsed()
                .as_millis();
            let mut sample = json!({
                "tick": snapshot.tick(),
                "elapsed_ms": elapsed_ms,
                "tile": tile,
                "scene": client.scene_state,
                "walking": walking,
                "map_flag": snapshot.map_flag(),
                "actor_moving": snapshot.local_player().map(|p| p.player.actor.moving),
                "last_movement": snapshot.last_server_movement_tick(),
                // content/pack/obj.pack:554 selects ghostskull.
                "ghostskull": snapshot.inv().iter().filter(|(id, _)| *id == 553).map(|(_, qty)| qty).sum::<i32>(),
                "tower_door": snapshot.locs().iter()
                    .filter(|loc| matches!(loc.id, 1536 | 1537)
                        && loc.tile.level == 0
                        && loc.tile.x.abs_diff(3107) <= 1
                        && loc.tile.z.abs_diff(3162) <= 1)
                    .collect::<Vec<_>>(),
            });
            if scenario == Scenario::LumbridgeDoor {
                sample["lumbridge_door"] = door_observation_json(lumbridge_door);
            }
            state.samples.push(sample);
        }
        if prepare_mainland {
            if scenario == Scenario::GnomeMaze
                && state.mainland_setup == MainlandSetup::HopMainland
                && client.ingame
                && client.scene_state == 2
            {
                state.gnome_initial_facts = Some(combat_facts_json(diagnostic_view(&snapshot)));
            }
            if !prepare_mainland_account(
                client,
                &snapshot,
                &arm,
                &mut state,
                scenario != Scenario::LumbridgeDoor,
            ) {
                return;
            }
        }
        if scenario == Scenario::AdmissionImmune && !state.teleport_sent {
            const SEEDS: [&str; 3] = [
                "setstat hitpoints 99",
                "setstat defence 99",
                "give 1doseantipoison 1",
            ];
            if !(client.ingame && client.scene_state == 2) || state.setup_error.is_some() {
                return;
            }
            let proof = state
                .admission_immune
                .as_mut()
                .expect("immune scenario retains its proof state");
            let doses: i32 = snapshot
                .inventory()
                .iter()
                .filter(|item| item.def.id == ANTIPOISON_ID)
                .map(|item| item.count)
                .sum();
            if let Some(&command) = SEEDS.get(proof.seeds_sent) {
                if proof.seeds_sent == 0 && doses != 0 {
                    state.setup_error =
                        Some("fresh account already held an antipoison dose".into());
                } else if api::interact::cheat(client, command).is_sent() {
                    proof.seeds_sent += 1;
                } else {
                    state.setup_error = Some(format!("Immune seed was refused: {command}"));
                }
                return;
            }
            // Wait for observed stats and dose before teleporting to the spiders.
            if doses != 1
                || ![1, 3].into_iter().all(|index| {
                    snapshot
                        .stats()
                        .iter()
                        .any(|stat| stat.index == index && stat.base == 99 && stat.effective == 99)
                })
            {
                return;
            }
        }
        if scenario == Scenario::GnomeMaze && !prepare_gnome_account(client, &snapshot, &mut state)
        {
            return;
        }
        if !(client.ingame && client.scene_state == 2) || state.setup_error.is_some() {
            return;
        }
        if scenario == Scenario::AdmissionImmune {
            let drink_requested = state
                .admission_immune
                .as_ref()
                .is_some_and(|proof| proof.drink_requested && !proof.drink_sent);
            if drink_requested {
                let sent = snapshot
                    .inventory()
                    .iter()
                    .find(|item| item.def.id == ANTIPOISON_ID && item.count > 0)
                    .is_some_and(|item| {
                        matches!(
                            api::interact::Interactions::new(&snapshot, client).interact(
                                api::interact::OpTarget::Item(item),
                                api::interact::ActionSpec::Label("Drink".into()),
                            ),
                            api::interact::SendResult::Sent { .. }
                        )
                    });
                let proof = state
                    .admission_immune
                    .as_mut()
                    .expect("immune scenario retains its proof state");
                if sent {
                    proof.drink_sent = true;
                } else {
                    proof.drink_error =
                        Some("real antipoison Drink interaction was not accepted".into());
                }
                return;
            }
        }
        if prime_tower_door
            && matches!(scenario, Scenario::TowerTop | Scenario::TowerBasement)
            && !state.prime_complete
        {
            if !state.prime_seed_sent {
                if prepare_mainland {
                    teleport_to_seed(client, TOWER_PRIME_START, &mut state);
                } else {
                    let WorldTile { x, z, level } = TOWER_PRIME_START;
                    api::interact::seed_at(client, level, x, z);
                }
                state.prime_seed_sent = true;
                return;
            }
            if snapshot.locs().iter().any(|loc| {
                loc.id == 1537
                    && loc.tile
                        == (WorldTile {
                            x: 3106,
                            z: 3162,
                            level: 0,
                        })
            }) {
                // Preserve the prior tower-entry door state, as in the quest.
                // Never Close or reset a shared-engine door.
                state.prime_complete = true;
            } else if !state.prime_open_sent && tile == Some(TOWER_PRIME_START) {
                if let Some(door) = snapshot.locs().iter().find(|loc| {
                    loc.id == 1536
                        && loc.tile
                            == (WorldTile {
                                x: 3107,
                                z: 3162,
                                level: 0,
                            })
                }) {
                    state.prime_open_sent = matches!(
                        api::interact::Interactions::new(&snapshot, client).interact(
                            api::interact::OpTarget::Loc(door),
                            api::interact::ActionSpec::Label("Open".into()),
                        ),
                        api::interact::SendResult::Sent { .. }
                    );
                }
            }
            return;
        }
        if !state.teleport_sent {
            if matches!(scenario, Scenario::TowerTop | Scenario::TowerBasement) {
                for command in [
                    "setvar priest 4",
                    "give ghostskull 1",
                    "setstat hitpoints 30",
                ] {
                    assert!(api::interact::cheat(client, command).is_sent());
                }
            }
            if prepare_mainland {
                teleport_to_seed(client, seed, &mut state);
            } else {
                api::interact::seed_at(client, seed.level, seed.x, seed.z);
            }
            state.teleport_sent = true;
            return;
        }
        if tile != Some(seed) {
            state.ready = false;
            return;
        }
        state.ready = state.target.is_some()
            && (!matches!(scenario, Scenario::TowerTop | Scenario::TowerBasement)
                || snapshot.inv().iter().any(|&(id, qty)| id == 553 && qty > 0));
    }
}

fn slot_status(play: &Play, account: &str) -> Value {
    play.statuses()
        .into_iter()
        .find(|status| status.username == account)
        .map(|status| {
            json!({
                "username": status.username,
                "ingame": status.ingame,
                "scene_state": status.scene_state,
            })
        })
        .unwrap_or(Value::Null)
}

fn slot_is_ready(play: &Play, account: &str) -> bool {
    play.statuses()
        .iter()
        .any(|status| status.username == account && status.ingame && status.scene_state == 2)
}

fn wait_for_setup(
    play: &Play,
    account: &str,
    state: &Arc<parking_lot::Mutex<LiveState>>,
) -> Result<(), String> {
    let deadline = Instant::now() + SETUP_TIMEOUT;
    loop {
        let (ready, error) = {
            let state = state.lock();
            (state.ready, state.setup_error.clone())
        };
        if let Some(error) = error {
            return Err(error);
        }
        if ready && slot_is_ready(play, account) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "account did not reach the scenario seed in ingame scene_state 2 within {SETUP_TIMEOUT:?}"
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn wait_for_lumbridge_door_closed(
    state: &Arc<parking_lot::Mutex<LiveState>>,
    door_state_changed: &parking_lot::Condvar,
) -> Result<(), String> {
    let deadline = Instant::now() + LUMBRIDGE_DOOR_WAIT_TIMEOUT;
    let mut state = state.lock();
    let mut open_since: Option<(u32, DoorObservation)> = None;
    loop {
        let door = state.scene.lumbridge_door;
        let tick = state
            .samples
            .last()
            .and_then(|sample| sample["tick"].as_u64())
            .and_then(|tick| u32::try_from(tick).ok());
        if lumbridge_door_is_closed(door) {
            state.door_close_wait = Some(match open_since {
                Some((opened_tick, opened_door)) => json!({
                    "waited_for_normal_closure": true,
                    "opened_tick": opened_tick,
                    "closed_tick": tick,
                    "observed_ticks": tick.map(|tick| tick.wrapping_sub(opened_tick)),
                    "opened_door": door_observation_json(Some(opened_door)),
                    "closed_door": door_observation_json(door),
                }),
                None => json!({
                    "waited_for_normal_closure": false,
                    "observed_ticks": 0,
                    "closed_door": door_observation_json(door),
                }),
            });
            return Ok(());
        }
        if let Some(door) = door {
            if !lumbridge_door_is_open(Some(door)) {
                state.door_close_wait = Some(json!({
                    "waited_for_normal_closure": open_since.is_some(),
                    "unexpected_door": door_observation_json(Some(door)),
                }));
                return Err(format!(
                    "expected ordinary door {LUMBRIDGE_DOOR_CLOSED_ID} at {LUMBRIDGE_DOOR_TILE:?} or its open state at {LUMBRIDGE_DOOR_OPEN_TILE:?}, observed {door:?}"
                ));
            }
            if let Some(tick) = tick {
                let (opened_tick, _) = *open_since.get_or_insert((tick, door));
                let elapsed = tick.wrapping_sub(opened_tick);
                if elapsed >= LUMBRIDGE_DOOR_CLOSE_TICKS {
                    state.door_close_wait = Some(json!({
                        "waited_for_normal_closure": true,
                        "opened_tick": opened_tick,
                        "last_open_tick": tick,
                        "observed_ticks": elapsed,
                        "maximum_content_ticks": LUMBRIDGE_DOOR_CLOSE_TICKS,
                        "last_open_door": door_observation_json(Some(door)),
                    }));
                    return Err(format!(
                        "ordinary door {LUMBRIDGE_DOOR_OPEN_ID} stayed open for {elapsed} observed game ticks"
                    ));
                }
            }
        } else {
            state.door_close_wait = Some(json!({
                "waited_for_normal_closure": open_since.is_some(),
                "expected_closed_door_id": LUMBRIDGE_DOOR_CLOSED_ID,
                "expected_closed_door_tile": LUMBRIDGE_DOOR_TILE,
                "observed_door": Value::Null,
            }));
            return Err(format!(
                "ordinary door {LUMBRIDGE_DOOR_CLOSED_ID} was not observed at {LUMBRIDGE_DOOR_TILE:?} before native Walk"
            ));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            state.door_close_wait = Some(match open_since {
                Some((opened_tick, opened_door)) => json!({
                    "waited_for_normal_closure": true,
                    "opened_tick": opened_tick,
                    "last_observed_tick": tick,
                    "observed_ticks": tick.map(|tick| tick.wrapping_sub(opened_tick)),
                    "maximum_content_ticks": LUMBRIDGE_DOOR_CLOSE_TICKS,
                    "opened_door": door_observation_json(Some(opened_door)),
                    "last_open_door": door_observation_json(door),
                    "wall_watchdog": LUMBRIDGE_DOOR_WAIT_TIMEOUT,
                }),
                None => json!({
                    "waited_for_normal_closure": false,
                    "last_observed_tick": tick,
                    "observed_door": door_observation_json(door),
                    "wall_watchdog": LUMBRIDGE_DOOR_WAIT_TIMEOUT,
                }),
            });
            return Err(format!(
                "ordinary door did not close within {LUMBRIDGE_DOOR_CLOSE_TICKS} observed game ticks or {LUMBRIDGE_DOOR_WAIT_TIMEOUT:?}"
            ));
        }
        let _ = door_state_changed.wait_for(&mut state, remaining);
    }
}

fn wait_frame_after(mailbox: &FrameBuf, generation: u64, timeout: Duration) -> Option<FrameOutput> {
    let deadline = Instant::now() + timeout;
    loop {
        if mailbox.generation() > generation {
            if let Some(frame) = mailbox.take() {
                return Some(frame);
            }
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Native pixmap words for one mailbox frame. Conversion and PNG encoding
/// run on the shared background evidence writer; callers only move the
/// already-rendered frame off the mailbox.
fn frame_words(frame: FrameOutput) -> Result<(u32, u32, Vec<i32>), String> {
    match frame {
        FrameOutput::PixMap(pixmap) => {
            let width = u32::try_from(pixmap.width).map_err(|error| error.to_string())?;
            let height = u32::try_from(pixmap.height).map_err(|error| error.to_string())?;
            Ok((width, height, pixmap.pixels))
        }
        FrameOutput::Texture(texture) => {
            Ok((texture.width(), texture.height(), texture.read_back()))
        }
        FrameOutput::Refused(fault) => Err(format!("arrival capture refused: {fault:?}")),
    }
}

fn route_sample(play: &Play, account: &str) -> Option<RouteSample> {
    let navs = play.nav.navs.lock().unwrap();
    let bot = navs.get(account)?;
    let route = bot.compact_route.clone().or_else(|| {
        bot.route
            .as_ref()
            .map(|route| crate::walk_plan::RoutePath::legacy(Arc::clone(route)))
    })?;
    Some(RouteSample {
        request_id: bot.route_request_id,
        generation: bot.route_generation,
        route,
    })
}

fn risk_sample(play: &Play, account: &str) -> Option<Value> {
    let navs = play.nav.navs.lock().unwrap();
    let bot = navs.get(account)?;
    let admission = bot.admission.as_deref()?;
    let assessment = risk_assessment(bot)?;
    Some(json!({
        "request_id": bot.route_request_id,
        "admission": format!("{admission:?}"),
        "verdict": format!("{:?}", assessment.verdict),
        "bound": assessment.bound,
        "complete": assessment.plan.complete,
        "crossings": assessment.crossings.len(),
        "crossing_max_poison": assessment.crossings.iter().map(|row| row.poison).max().unwrap_or(0),
        "hp": assessment.input.hp,
        "hp_max": assessment.input.hp_max,
        "defence": assessment.input.defence,
        "missing_facts": assessment.input.missing_facts(),
        "overflow": assessment.input.overflow(),
        "foods": assessment.input.food_iter().collect::<Vec<_>>(),
        "poison": format!("{:?}", assessment.input.poison),
        "poison_test": format!("{:?}", assessment.poison_test),
        "reason": assessment.reason.as_ref(),
    }))
}

// Successful publication keeps the current assessment; only refusals must be
// retained after the route is cleared. Do not read the refusal cache alone.
fn risk_assessment(
    bot: &crate::script_runtime::NavBot,
) -> Option<&script::combat::risk::RouteAssessment> {
    bot.assessment.as_deref().or(bot.last_assessment.as_deref())
}

fn gnome_risk_proven(assessment: Option<&Value>) -> bool {
    assessment.is_some_and(|row| {
        row["verdict"] == "Survivable"
            && row["bound"]
                .as_f64()
                .is_some_and(|bound| (0.0..=0.01).contains(&bound))
            && row["complete"] == true
            && row["crossings"].as_u64().is_some_and(|count| count > 0)
            && row["missing_facts"] == false
            && row["overflow"] == false
    })
}

fn route_json(sample: Option<&RouteSample>, world: Option<&nav_planner::world::NavWorld>) -> Value {
    let Some((sample, route)) =
        sample.and_then(|sample| Some((sample, sample.route.view_in(world?)?)))
    else {
        return Value::Null;
    };
    let legs = route
        .legs()
        .map(|leg| match leg {
            nav_planner::contract::LegView::Walk(tiles) => json!({"kind": "walk", "tiles": tiles}),
            nav_planner::contract::LegView::Transport(edge) => json!({
                "kind": format!("{:?}", edge.kind()),
                "at": edge.anchor(),
                "to": edge.landing(),
                "loc_id": edge.loc_id(),
                "option": edge.option(),
                "ticks": edge.ticks(),
            }),
            nav_planner::contract::LegView::Operate(action) => json!({
                "kind": "operate",
                "at": action.anchor(),
                "stand": action.stand(),
                "loc_id": action.loc_id(),
                "option": action.option(),
                "ticks": action.ticks(),
            }),
        })
        .collect::<Vec<_>>();
    json!({
        "request_id": sample.request_id,
        "generation": sample.generation,
        "destination": route.destination(),
        "ticks": route.ticks(),
        "legs": legs,
    })
}

fn target_json(walk: Option<&WalkSpec>) -> Value {
    let Some(walk) = walk else {
        return Value::Null;
    };
    json!({
        "tile": walk.target,
        "radius": walk.radius,
        "loc_id": walk.loc_id,
        "loc_name": walk.loc_name,
        "loc_actions": walk.loc_actions,
        "loc_identity_source": walk.loc_id.map(|_| "live GameSnapshot::locs()"),
    })
}

fn scene_json(scene: SceneProof) -> Value {
    let mut value = json!({
        "ingame": scene.ingame,
        "scene_state": scene.scene_state,
        "player_tile": scene.player_tile,
        "target_loc_visible": scene.target_loc_visible,
        "target_operable": scene.target_operable,
    });
    if let Some(door) = scene.lumbridge_door {
        value["lumbridge_door"] = door_observation_json(Some(door));
    }
    value
}

fn receipt_json(result: Option<&Result<WalkReceipt, ActionError>>) -> Value {
    match result {
        Some(Ok(receipt)) => json!({
            "source": "retained result of polling native Walk action handle",
            "request_id": receipt.request_id,
            "evidence": {
                "run": {
                    "slot": receipt.evidence.run.slot,
                    "run": receipt.evidence.run.run,
                    "session": receipt.evidence.run.session,
                },
                "tick": receipt.evidence.tick,
                "sequence": receipt.evidence.sequence,
            },
            "end": format!("{:?}", receipt.end),
            "blocked_zones": receipt.blocked.as_deref().map(|zones| format!("{zones:?}")),
            "detail": receipt.detail.as_deref(),
        }),
        Some(Err(error)) => json!({
            "source": "native Walk action handle returned an error",
            "error": format!("{error:?}"),
        }),
        None => Value::Null,
    }
}

struct EvidenceContext<'a> {
    scenario: Scenario,
    account: &'a str,
    stamp: &'a str,
    nav_pack: &'a Path,
    seed: WorldTile,
    play: &'a Play,
}

impl EvidenceContext<'_> {
    fn document(
        &self,
        phase: &str,
        target: Option<&WalkSpec>,
        scene: SceneProof,
        route: Option<&RouteSample>,
        result: Option<&Result<WalkReceipt, ActionError>>,
        extra_error: Option<&str>,
    ) -> Value {
        json!({
            "task": if self.scenario == Scenario::AdmissionImmune {
                "L-ADMIT-IMMUNE"
            } else {
                "NAV-ARRIVAL-1"
            },
            "scenario": self.scenario.name(),
            "account": self.account,
            "timestamp_utc": self.stamp,
            "phase": phase,
            "client": {"bot_cpu": true, "live": true},
            "setup": {
                "seed_tile": self.seed,
                "slot_status": slot_status(self.play, self.account),
                "scene": scene_json(scene),
            },
            "request": target.map(|walk| json!({
                "type": "native Walk",
                "target": walk.target,
                "radius": walk.radius,
                "loc_id": walk.loc_id,
                "allow_danger_zones": walk.allow_danger_zones,
                "food_guard": walk.food_guard,
                "allow_food": walk.food_guard,
                "allow_teleports": false,
                "allow_wilderness": false,
                "allow_bank_fetch": false,
                "target_identity": target_json(Some(walk)),
            })),
            "route": route_json(route, self.play.nav.world.as_deref()),
            "native_walk_receipt": receipt_json(result),
            "nav_pack": self.nav_pack.display().to_string(),
            "nav_format": nav_planner::pack::FORMAT_ID,
            "harness_error": extra_error,
        })
    }
}

/// Writes a real rendered frame (when one is available) and its matching JSON
/// before the caller performs the corresponding assertion. The frame is
/// already rendered by the slot; conversion, PNG encoding and the PNG write
/// run on a background evidence writer, and this waits bounded for the file
/// before writing the matching JSON, so success contents are unchanged.
pub(super) fn write_capture(
    run_dir: &Path,
    stamp: &str,
    step: &str,
    failed: bool,
    mut report: Value,
    mailbox: &FrameBuf,
) -> bool {
    let stem = if failed {
        format!("{stamp}_FAIL-{step}")
    } else {
        format!("{stamp}_{step}")
    };
    let png_path = run_dir.join(format!("{stem}.png"));
    let json_path = run_dir.join(format!("{stem}.json"));
    let generation = mailbox.generation();
    let framed = wait_frame_after(mailbox, generation, Duration::from_secs(8)).map(frame_words);
    let (png_written, capture) = match framed {
        Some(Ok((width, height, pixels))) => {
            let writer = evidence_writer::EvidenceWriter::new(evidence_writer::DEFAULT_QUEUE_BOUND);
            let job = writer.submit(evidence_writer::EvidenceRequest {
                png_path: png_path.clone(),
                width,
                height,
                pixels,
                color: evidence_writer::PngColor::Rgba,
                sidecar: None,
            });
            match writer.wait(&job, evidence_writer::DEFAULT_FLUSH_WAIT) {
                Some(outcome) if outcome.error().is_none() => (
                    true,
                    json!({
                        "frame_source": "host::FrameBuf actual rendered FrameOutput",
                        "png_file": png_path.file_name().and_then(|name| name.to_str()),
                        "width": outcome.width(),
                        "height": outcome.height(),
                        "png_written": true,
                    }),
                ),
                Some(outcome) => (
                    false,
                    json!({
                        "frame_source": "host::FrameBuf actual rendered FrameOutput",
                        "png_file": png_path.file_name().and_then(|name| name.to_str()),
                        "png_written": false,
                        "png_error": outcome.into_error().unwrap_or_else(|| "unknown".into()),
                    }),
                ),
                None => (
                    false,
                    json!({
                        "frame_source": "host::FrameBuf actual rendered FrameOutput",
                        "png_written": false,
                        "capture_error": "evidence writer did not finish before the capture deadline",
                    }),
                ),
            }
        }
        Some(Err(error)) => (
            false,
            json!({
                "frame_source": "host::FrameBuf actual rendered FrameOutput",
                "png_written": false,
                "capture_error": error,
            }),
        ),
        None => (
            false,
            json!({
                "frame_source": "host::FrameBuf actual rendered FrameOutput",
                "png_written": false,
                "capture_error": "no rendered frame arrived before the capture deadline",
            }),
        ),
    };
    report["capture"] = capture;
    // The PNG is fsynced by the background worker before `wait` returns;
    // fsync the matching JSON the same way so the pair is durable before
    // the caller asserts.
    std::fs::write(
        &json_path,
        serde_json::to_vec_pretty(&report).expect("serialize NAV-ARRIVAL live evidence"),
    )
    .unwrap_or_else(|error| panic!("write evidence {}: {error}", json_path.display()));
    // Windows `FlushFileBuffers` needs a handle with write access: a
    // read-only handle fails with error 5. Open for writing, without
    // truncating, as `local_state::files` does for its quarantine copy.
    std::fs::OpenOptions::new()
        .write(true)
        .open(&json_path)
        .and_then(|file| file.sync_all())
        .unwrap_or_else(|error| panic!("fsync evidence {}: {error}", json_path.display()));
    println!("nav-arrival-evidence-json={}", json_path.display());
    if png_written {
        println!("nav-arrival-evidence-png={}", png_path.display());
    }
    png_written
}

pub(super) fn live_profile(name: String, password: String) -> Profile {
    Profile {
        username: name,
        password: password.into(),
        uid: 274_279_311,
        settings: ProfileSettings::default(),
    }
}

/// The evidence JSON is flushed through a handle that can write. On
/// Windows, `sync_all` on a read-only handle fails with error 5.
#[test]
fn write_capture_flushes_its_json_without_a_frame() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let run_dir =
        std::env::temp_dir().join(format!("nav-arrival-sync-{}-{stamp}", std::process::id()));
    std::fs::create_dir_all(&run_dir).unwrap();
    let mailbox = FrameBuf::new();
    let written = write_capture(
        &run_dir,
        "stamp",
        "sync",
        false,
        json!({ "step": "sync" }),
        &mailbox,
    );
    assert!(!written, "no frame arrived, so no PNG");
    let report: Value =
        serde_json::from_slice(&std::fs::read(run_dir.join("stamp_sync.json")).unwrap()).unwrap();
    assert_eq!(report["step"], "sync");
    assert_eq!(report["capture"]["png_written"], false);
    std::fs::remove_dir_all(&run_dir).unwrap();
}

#[test]
fn arrival_scenes_wait_for_observed_tutorial_completion() {
    for (scenario, prime_tower_door) in [
        (Scenario::LumbridgeDoor, false),
        (Scenario::TowerTop, true),
        (Scenario::GnomeMaze, false),
    ] {
        let mut client = client::client::Client::new_with_revision(
            client::client::ClientConfig {
                host: "127.0.0.1".into(),
                port: 44594,
                cache_dir: "unused".into(),
                members: true,
                lowmem: true,
            },
            client::client::ClientRevision::R289,
        );
        client.set_cheat_admission(client::CheatAdmission::Granted);
        client.ingame = true;
        client.scene_state = 2;
        client.gens.player = 1;
        client.gens.player_info = 1;
        client.gens.session = 1;
        client.map_build_base_x = 3072;
        client.map_build_base_z = 3072;
        client.local_player = Some(client::client::ClientPlayer::at(22, 34));

        let state = Arc::new(parking_lot::Mutex::new(LiveState::default()));
        let frame = frame_hook(
            Arc::clone(&state),
            "alice".into(),
            scenario,
            Arc::new(parking_lot::Condvar::new()),
            SlotArm::new(1, true),
            prime_tower_door,
        );
        let advance = |client: &mut client::client::Client| {
            frame(client, "alice", crate::SlotFrameInput::default());
        };
        advance(&mut client);
        assert_eq!(
            client.cheat_packets_sent(),
            1,
            "{scenario:?}: only the mainland teleport"
        );
        advance(&mut client);
        assert_eq!(
            client.cheat_packets_sent(),
            1,
            "{scenario:?}: still on the island"
        );

        client.scene_state = 1;
        client.map_build_base_x = 3200;
        client.map_build_base_z = 3200;
        client.local_player = Some(client::client::ClientPlayer::at(20, 20));
        client.gens.player += 1;
        client.gens.player_info += 1;
        advance(&mut client);
        assert_eq!(
            client.cheat_packets_sent(),
            1,
            "{scenario:?}: scene still loading"
        );

        client.scene_state = 2;
        advance(&mut client);
        assert_eq!(
            client.cheat_packets_sent(),
            3,
            "{scenario:?}: write and read tutorial"
        );
        client.add_chat(0, "Get tutorial: 1", "");
        client.gens.chat += 1;
        advance(&mut client);
        assert_eq!(
            client.cheat_packets_sent(),
            3,
            "{scenario:?}: tutorial is not complete"
        );
        {
            let state = state.lock();
            assert!(!state.prime_seed_sent && !state.teleport_sent);
            assert!(state.setup_error.is_none());
        }

        client.add_chat(0, "Get tutorial: 1000", "");
        client.gens.chat += 1;
        if scenario == Scenario::LumbridgeDoor {
            advance(&mut client);
            assert_eq!(
                client.cheat_packets_sent(),
                4,
                "only the door-seed teleport"
            );
            assert!(state.lock().teleport_sent);
        } else {
            client.set_iface(
                100,
                client::config::IfType {
                    id: 100,
                    client_code: api::interact::CC_LOGOUT,
                    ..Default::default()
                },
            );
            advance(&mut client);
            advance(&mut client);
            let state = state.lock();
            assert!(matches!(
                state.mainland_setup,
                MainlandSetup::AwaitRelog { from_session: 1 }
            ));
            assert!(!state.prime_seed_sent && !state.teleport_sent);
            assert_eq!(
                client.cheat_packets_sent(),
                3,
                "{scenario:?}: awaiting relog"
            );
        }
    }
}

#[test]
fn gnome_maze_keeps_the_real_food_guard_and_complete_giant_facts() {
    let walk = WalkSpec::gnome_walk();
    let request = walk.request(api::quest_progress::EvidenceStamp {
        run: api::selected::RunKey {
            slot: 1,
            run: 1,
            session: 1,
        },
        tick: 1,
        sequence: 1,
    });
    assert_eq!(
        request.options.allow_danger_zones,
        script::native::WalkBit::Allow
    );
    assert!(request.food_guard && request.allow.food);
    assert!(!request.protect);

    script::require_local_game_data_for_test!(api::selected::ClientRevision::R289);
    let tables = script::combat::guard::shared_tables().expect("selected R289 combat facts");
    let giant = tables.selected().npc_by_config("giant").expect("Giant row");
    assert_eq!(giant.id, 117);
    let risk = script::combat::risk::KindRisk::from_npc(giant, &tables);
    assert_eq!(risk.unknown, script::combat::risk::UnknownKind::Known);
    assert!(risk.max_hit > 0 && risk.attack_roll > 0);
    assert_eq!(risk.rate, 6);
}

#[test]
fn gnome_maze_samples_current_success_before_retained_refusal() {
    use script::combat::risk::{PoisonTest, RouteAssessment, Verdict};

    let assessment = |reason: &str| {
        Arc::new(RouteAssessment {
            verdict: Verdict::Survivable,
            plan: Default::default(),
            crossings: Box::default(),
            more: 0,
            supplies: Box::default(),
            hp_after: 80,
            volley: 0,
            bound: 0.0,
            fire: None,
            death_before_fire: None,
            poison: Default::default(),
            poison_test: PoisonTest::NotNeeded,
            input: Default::default(),
            generation: 1,
            reason: Arc::from(reason),
        })
    };
    let mut bot = crate::script_runtime::NavBot {
        assessment: Some(assessment("current")),
        last_assessment: Some(assessment("retained")),
        ..Default::default()
    };
    assert_eq!(
        risk_assessment(&bot).map(|row| row.reason.as_ref()),
        Some("current")
    );
    bot.assessment = None;
    assert_eq!(
        risk_assessment(&bot).map(|row| row.reason.as_ref()),
        Some("retained")
    );
    bot.last_assessment = None;
    assert!(risk_assessment(&bot).is_none());
}

#[test]
fn gnome_maze_requires_a_complete_admitted_one_percent_assessment() {
    let good = json!({
        "verdict": "Survivable", "bound": 0.009,
        "complete": true, "crossings": 1, "missing_facts": false, "overflow": false,
    });
    assert!(gnome_risk_proven(Some(&good)));
    assert!(!gnome_risk_proven(None));
    for (field, value) in [
        ("verdict", json!("Unknown(MissingFacts)")),
        ("bound", json!(0.01001)),
        ("complete", json!(false)),
        ("crossings", json!(0)),
        ("missing_facts", json!(true)),
        ("overflow", json!(true)),
    ] {
        let mut bad = good.clone();
        bad[field] = value;
        assert!(!gnome_risk_proven(Some(&bad)), "{field}: {bad}");
    }
}

#[test]
#[ignore = "requires LIVE=1, BOT_CPU=1, and the local R289 engine/nav fixtures"]
fn live_native_walk_arrival_retains_arrived_receipt() {
    assert_eq!(std::env::var("LIVE").as_deref(), Ok("1"), "requires LIVE=1");
    assert_eq!(
        std::env::var("BOT_CPU").as_deref(),
        Ok("1"),
        "requires BOT_CPU=1"
    );
    let scenario = Scenario::from_env();
    let supplied_root = absolute_env_path("BOT_EVIDENCE_DIR");
    std::fs::create_dir_all(&supplied_root).expect("create BOT_EVIDENCE_DIR");
    let evidence_root = std::fs::canonicalize(&supplied_root).expect("resolve BOT_EVIDENCE_DIR");
    let _home = required_directory("HOME", &evidence_root);
    let copied_cache = required_directory("BOT_CACHE_DIR", &evidence_root);
    let nav_pack_supplied = absolute_env_path("WORLD_NAV_PACK");
    let nav_pack = std::fs::canonicalize(&nav_pack_supplied).unwrap_or_else(|error| {
        panic!(
            "resolve WORLD_NAV_PACK {}: {error}",
            nav_pack_supplied.display()
        )
    });
    assert!(nav_pack.is_file(), "WORLD_NAV_PACK must be a file");
    let engine_supplied = absolute_env_path("WORLD_ENGINE_DIR");
    let engine_dir = std::fs::canonicalize(&engine_supplied).unwrap_or_else(|error| {
        panic!(
            "resolve WORLD_ENGINE_DIR {}: {error}",
            engine_supplied.display()
        )
    });
    assert!(engine_dir.is_dir(), "WORLD_ENGINE_DIR must be a directory");

    let timestamp = stamp_utc();
    let names = mint_live_names(1);
    let (account, password) = mint_live_entries(&names)
        .into_iter()
        .next()
        .expect("mint one owned live account");
    let task_name = if scenario == Scenario::AdmissionImmune {
        "L-ADMIT-IMMUNE"
    } else {
        "NAV-ARRIVAL-1"
    };
    let run_dir = evidence_root.join(format!(
        "{task_name}_{}_{}_{}",
        scenario.name(),
        account,
        timestamp
    ));
    std::fs::create_dir_all(&run_dir).expect("create per-account capture directory");

    let port = std::env::var("BOT_GAME_PORT")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(45594);
    let http_port = std::env::var("BOT_HTTP_PORT")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(2080);
    let options = ProfileOptions {
        profile: Some("local-289".into()),
        revision: Some("289".into()),
        host: Some("127.0.0.1".into()),
        asset_host: Some("127.0.0.1".into()),
        port: Some(port),
        http_port: Some(http_port),
        engine_dir: Some(engine_dir),
        cache_dir: Some(copied_cache.clone()),
        unpack_dir: Some(copied_cache),
        #[cfg(feature = "test-support")]
        vault_path: Some(_home.join("vault-nav-arrival")),
        nav_pack: Some(nav_pack.clone()),
        ..ProfileOptions::default()
    };
    let template = options
        .resolve_preset(None)
        .expect("resolve explicit local-289 profile")
        .prepare_template()
        .expect("prepare local-289 live template with copied cache");
    let immune_world = (scenario == Scenario::AdmissionImmune).then(|| {
        template
            .world()
            .expect("template contains the selected R289 nav pack")
    });
    let immune_fixture = immune_world.as_deref().map(first_kind_134_fixture);
    let run_seed = immune_fixture.map_or_else(|| scenario.seed(), |fixture| fixture.origin);
    if scenario == Scenario::AdmissionImmune {
        IMMUNE_NAV_INSTALL.call_once(|| {
            assert!(api::hostlog::install_sink(&IMMUNE_NAV_LINES));
        });
    }
    let state = Arc::new(parking_lot::Mutex::new(LiveState {
        seed: Some(run_seed),
        target: match scenario {
            Scenario::Return => Some(WalkSpec::return_walk()),
            Scenario::TowerTop | Scenario::TowerBasement => Some(WalkSpec::crypt_walk()),
            Scenario::LumbridgeDoor => Some(WalkSpec {
                target: LUMBRIDGE_DOOR_TARGET,
                radius: 0,
                allow_danger_zones: false,
                food_guard: false,
                loc_id: None,
                loc_name: None,
                loc_actions: Vec::new(),
            }),
            Scenario::GnomeMaze => Some(WalkSpec::gnome_walk()),
            Scenario::AdmissionImmune => {
                let fixture = immune_fixture.expect("immune route fixture was resolved");
                Some(WalkSpec {
                    target: fixture.destination,
                    radius: 0,
                    allow_danger_zones: true,
                    food_guard: false,
                    loc_id: None,
                    loc_name: None,
                    loc_actions: Vec::new(),
                })
            }
            Scenario::Yew => None,
        },
        admission_immune: (scenario == Scenario::AdmissionImmune)
            .then(AdmissionImmuneState::default),
        ..LiveState::default()
    }));
    let mailbox = FrameBuf::new();
    let frame_mailbox = Arc::clone(&mailbox);
    let frame_state = Arc::clone(&state);
    let door_state_changed = Arc::new(parking_lot::Condvar::new());
    let profile = live_profile(account.clone(), password);
    let arm = SlotArm::new(profile.uid, true);
    let frame_door_state_changed = Arc::clone(&door_state_changed);
    let frame_account = account.clone();
    let mut play = run_with_template(
        template,
        false, // The fixture owns its teleports, including across the Gnome relog.
        vec![],
        move |username| {
            if username == frame_account {
                (None, Some(Arc::clone(&frame_mailbox)))
            } else {
                (None, None)
            }
        },
        frame_hook(
            frame_state,
            account.clone(),
            scenario,
            frame_door_state_changed,
            Arc::clone(&arm),
            std::env::var("NAV_ARRIVAL_PRIME_TOWER_DOOR").as_deref() == Ok("1"),
        ),
    )
    .expect("start one-slot live Play");
    play.try_spawn_slot(profile, None, Some(Arc::clone(&mailbox)), Some(arm))
        .expect("spawn the owned arrival account");

    let setup_result = wait_for_setup(&play, &account, &state).and_then(|()| {
        if scenario == Scenario::LumbridgeDoor {
            wait_for_lumbridge_door_closed(&state, &door_state_changed)
        } else {
            Ok(())
        }
    });
    if let Err(error) = &setup_result {
        state.lock().setup_error = Some(error.clone());
    }
    let (target, setup_scene, setup_error) = {
        let state = state.lock();
        (state.target.clone(), state.scene, state.setup_error.clone())
    };
    let evidence = EvidenceContext {
        scenario,
        account: &account,
        stamp: &timestamp,
        seed: run_seed,
        nav_pack: &nav_pack,
        play: &play,
    };
    let setup_ok = setup_result.is_ok()
        && setup_error.is_none()
        && target.is_some()
        && setup_scene.ingame
        && setup_scene.scene_state == 2
        && setup_scene.player_tile == Some(run_seed)
        && (scenario != Scenario::Yew || setup_scene.target_loc_visible)
        && (scenario != Scenario::LumbridgeDoor
            || lumbridge_door_is_closed(setup_scene.lumbridge_door))
        && slot_is_ready(&play, &account);
    let mut setup_report = evidence.document(
        "ready-before-native-script",
        target.as_ref(),
        setup_scene,
        None,
        None,
        setup_error.as_deref(),
    );
    if scenario == Scenario::LumbridgeDoor {
        setup_report["lumbridge_door_close_wait"] =
            state.lock().door_close_wait.clone().unwrap_or(Value::Null);
    }
    if scenario == Scenario::GnomeMaze {
        let state = state.lock();
        setup_report["gnome_initial_combat_facts"] = state.gnome_initial_facts.clone().into();
        setup_report["gnome_ready_combat_facts"] = state.gnome_ready_facts.clone().into();
    }
    let setup_png = write_capture(
        &run_dir,
        &timestamp,
        if setup_ok { "01-origin" } else { "setup" },
        !setup_ok,
        setup_report,
        &mailbox,
    );
    assert!(
        setup_ok,
        "account must be ingame with scene_state 2 at {run_seed:?} before Walk: {setup_error:?}"
    );
    assert!(
        setup_png,
        "save the real pre-script scene PNG before walking"
    );
    let walk = target.expect("setup evidence checked a selected native Walk target");
    if scenario == Scenario::AdmissionImmune {
        run_admission_immune_proof(
            &evidence,
            &run_dir,
            &mailbox,
            &state,
            &walk,
            immune_world
                .as_ref()
                .expect("immune scenario loaded its navigation world"),
            immune_fixture.expect("immune scenario found its kind-134 route"),
        );
        return;
    }

    let start_handle = play.script_start_handle();
    match start_handle.start_test_script(
        &account,
        Box::new(NativeWalkScript {
            state: Arc::clone(&state),
            walk: walk.clone(),
            handle: None,
        }),
        None,
    ) {
        Ok(run) => {
            if play.script_native_run(&account) != Some(run) {
                state.lock().start_error = Some("installed native run key was not retained".into());
            }
            play.wake(&account);
        }
        Err(error) => state.lock().start_error = Some(error),
    }

    let deadline = Instant::now() + WALK_TIMEOUT;
    let mut route = None;
    let mut risk = None;
    let mut timed_out = false;
    loop {
        if route.is_none() {
            route = route_sample(&play, &account);
        }
        if scenario == Scenario::GnomeMaze && risk.is_none() {
            risk = risk_sample(&play, &account);
        }
        let (terminal, start_error) = {
            let state = state.lock();
            (state.receipt.is_some(), state.start_error.clone())
        };
        if terminal || start_error.is_some() {
            break;
        }
        if Instant::now() >= deadline {
            timed_out = true;
            state.lock().start_error = Some(format!("native Walk wait exceeded {WALK_TIMEOUT:?}"));
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if let Some(sample) = route_sample(&play, &account) {
        route = Some(sample);
    }
    let (scene, result, start_error) = {
        let state = state.lock();
        (
            state.scene,
            state.receipt.clone(),
            state.start_error.clone(),
        )
    };
    let arrived = matches!(result.as_ref(), Some(Ok(receipt)) if receipt.end == WalkEnd::Arrived);
    let samples = state.lock().samples.clone();
    std::fs::write(
        run_dir.join("tick-samples.json"),
        serde_json::to_vec_pretty(&samples).unwrap(),
    )
    .expect("write observed game ticks");
    let door_walk =
        (scenario == Scenario::LumbridgeDoor).then(|| lumbridge_door_walk_evidence(&samples));
    let door_crossing_proven = scenario != Scenario::LumbridgeDoor
        || (lumbridge_door_is_closed(setup_scene.lumbridge_door)
            && door_walk.is_some_and(|proof| {
                proof.opened_during_walk
                    && proof.player_on_door_tile_after_open
                    && proof.player_at_target_after_door_tile
            }));
    let mut final_report = evidence.document(
        if arrived {
            "native-walk-terminal"
        } else {
            "native-walk-failure"
        },
        Some(&walk),
        scene,
        route.as_ref(),
        result.as_ref(),
        start_error.as_deref(),
    );
    if scenario == Scenario::GnomeMaze {
        let state = state.lock();
        final_report["gnome_initial_combat_facts"] = state.gnome_initial_facts.clone().into();
        final_report["gnome_start_combat_facts"] = state.gnome_start_facts.clone().into();
        final_report["gnome_admission"] = risk.clone().into();
    }
    if let Some(proof) = door_walk {
        final_report["lumbridge_door_crossing"] = json!({
            "source": "observed GameSnapshot::locs() and per-game-tick player tiles",
            "driver": "native Walk; harness sends no door interaction",
            "closed_door_id": LUMBRIDGE_DOOR_CLOSED_ID,
            "closed_door_tile": LUMBRIDGE_DOOR_TILE,
            "closed_door_before_walk": door_observation_json(setup_scene.lumbridge_door),
            "open_door_id": LUMBRIDGE_DOOR_OPEN_ID,
            "open_door_tile": LUMBRIDGE_DOOR_OPEN_TILE,
            "walk_start": scenario.seed(),
            "walk_target": walk.target,
            "opened_during_walk": proof.opened_during_walk,
            "player_on_door_tile_after_open": proof.player_on_door_tile_after_open,
            "player_at_target_after_door_tile": proof.player_at_target_after_door_tile,
            "passed": door_crossing_proven,
            "content_timed_close_wait": state.lock().door_close_wait.clone(),
        });
    }
    let final_png = write_capture(
        &run_dir,
        &timestamp,
        "02-final-walk",
        !arrived || timed_out || start_error.is_some() || !door_crossing_proven,
        final_report,
        &mailbox,
    );

    assert!(
        final_png,
        "save the real final-scene PNG and matching receipt JSON"
    );
    assert!(
        !timed_out,
        "native Walk did not produce a retained terminal receipt: {result:?}"
    );
    assert!(
        start_error.is_none(),
        "native Walk script failed to start: {start_error:?}"
    );
    assert!(
        arrived,
        "the native Walk receipt must end at WalkEnd::Arrived, not another host/Traveller terminal: {result:?}"
    );
    assert!(
        door_crossing_proven,
        "lumbridge-door requires the native Walk to observe the closed door, its opened state, the door tile, and the target in order"
    );
    assert!(
        scenario != Scenario::GnomeMaze || gnome_risk_proven(risk.as_ref()),
        "Gnome timing requires a real complete 1% admission, not an override: {risk:?}"
    );
    assert!(
        scene.ingame && scene.scene_state == 2 && scene.player_tile.is_some(),
        "final evidence must be from a ready live scene: {scene:?}"
    );
    let end = scene.player_tile.expect("final scene tile asserted above");
    assert_eq!(end.level, walk.target.level, "arrival plane");
    if scenario == Scenario::Return {
        assert!(
            chebyshev(end, walk.target) <= u32::from(walk.radius),
            "Return ended outside the requested anchor radius"
        );
    }
    if scenario == Scenario::Yew {
        assert!(walk.loc_id.is_some() && walk.loc_name.is_some());
        assert_eq!(
            scene.target_operable,
            Some(true),
            "the radius-1 yew walk must end on a legal full-footprint stand"
        );
        println!(
            "nav-arrival-yew-fixture id={} name={:?} tile={:?} actions={:?}",
            walk.loc_id.expect("Yew target has selected loc id"),
            walk.loc_name,
            walk.target,
            walk.loc_actions
        );
    }
}
