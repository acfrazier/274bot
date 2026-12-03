//! R289 live proofs for the W2 record-only escape observer, protected upkeep,
//! and poison eat/cure maintenance on native walks.
//!
//! These cells use throwaway accounts and the selected R289 pack. Poison is
//! seeded only on the account; the captured poison hitmark, guard actions, and
//! condition transitions are observed from the engine.

use super::combat_proof::{CaptureRegistration, CombatCapture};
use super::nav_arrival_live_tests::{absolute_env_path, live_profile, required_directory};
use super::{mint_live_entries, mint_live_names, run_with_template, ProfileOptions, SlotArm};
use api::snapshot::{GameSnapshot, WorldTile};
use host::FrameBuf;
use script::native::walk::Walk;
use script::native::{
    ActionError, ActionHandle, NativeTick, Script, ScriptFailure, ScriptFlow, WalkAllow, WalkBit,
    WalkEnd, WalkOptions, WalkReceipt, WalkRequest,
};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex, Once};
use std::task::Poll;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAINLAND: (i32, i32, i32) = (3220, 3220, 0);
const LOBSTER_ID: i32 = 379;
const ANTIPOISON_ID: i32 = 179;
const HP_STAT: i32 = 3;
const DEFENCE_STAT: i32 = 1;
const PRAYER_STAT: i32 = 5;
const SETUP_TIMEOUT: Duration = Duration::from_secs(180);
const WALK_TIMEOUT: Duration = Duration::from_secs(12 * 60);
const POST_WALK_TIMEOUT: Duration = Duration::from_secs(45);
const PRAYER_STABLE_TICKS: usize = 3;
const POISON_DRAIN: &str = "~stat_drain hitpoints 12 0";
const POISON_SEED: &str = "~poison 27";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Case {
    Fire,
    Protect,
    Poison,
}

impl Case {
    fn name(self) -> &'static str {
        match self {
            Self::Fire => "fire-record-only",
            Self::Protect => "protect-crossing",
            Self::Poison => "poison-eat-cure",
        }
    }

    fn seed_commands(self) -> &'static [&'static str] {
        match self {
            Self::Fire => &[
                "setstat attack 1",
                "setstat strength 1",
                "setstat defence 1",
                "setstat prayer 43",
                "setstat hitpoints 20",
                "give lobster 8",
                POISON_DRAIN,
            ],
            Self::Protect => &[
                "setstat attack 1",
                "setstat strength 1",
                "setstat defence 1",
                "setstat prayer 43",
                "setstat hitpoints 40",
                "give lobster 8",
            ],
            Self::Poison => &[
                "setstat attack 1",
                "setstat strength 1",
                "setstat defence 1",
                "setstat prayer 43",
                "setstat hitpoints 20",
                "give lobster 8",
                "give 1doseantipoison 1",
            ],
        }
    }

    fn fixture(self, world: &nav_planner::world::NavWorld) -> Fixture {
        match self {
            Self::Fire => group_crossing(world, "death-plateau-throwers"),
            // White wolves are aggressive melee NPCs; low-combat account state
            // makes the server's ordinary hunt logic produce a prayer witness.
            Self::Protect => npc_crossing(world, 96),
            Self::Poison => npc_crossing(world, 134),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum FixtureKey {
    Npc(u16),
    Group(nav_planner::zones::ZoneKey),
}

#[derive(Clone, Debug)]
struct Fixture {
    key: FixtureKey,
    zone_index: u16,
    npc_id: i32,
    kind_id: String,
    kind_label: String,
    bounds: [i32; 4],
    spawn: WorldTile,
    origin: WorldTile,
    destination: WorldTile,
}

impl Fixture {
    fn matches_tile(&self, table: &nav_planner::zones::ZoneTable, tile: WorldTile) -> bool {
        table.at(tile).any(|index| match self.key {
            FixtureKey::Npc(expected) => index == expected,
            FixtureKey::Group(expected) => table.key(index) == expected,
        })
    }

    fn evidence(&self) -> Value {
        json!({
            "key": format!("{:?}", self.key),
            "zone_index": self.zone_index,
            "npc_id": self.npc_id,
            "kind_id": self.kind_id,
            "kind_label": self.kind_label,
            "bounds": self.bounds,
            "spawn": self.spawn,
            "origin": self.origin,
            "destination": self.destination,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SetupStage {
    #[default]
    HopMainland,
    AwaitHop,
    AwaitTutorial,
    AwaitRelog {
        from_session: u64,
    },
    Seed(usize),
    AwaitSeed,
    AwaitOrigin,
    DrainPoison,
    AwaitDrained,
    AwaitPoisonMark,
    Ready,
}

#[derive(Default)]
struct LiveState {
    setup_stage: SetupStage,
    setup_error: Option<String>,
    ready: bool,
    samples: Vec<Value>,
    commands: Vec<Value>,
    poison_hitmark: Option<Value>,
    first_result: Option<Result<WalkReceipt, ActionError>>,
    second_result: Option<Result<WalkReceipt, ActionError>>,
    first_started: bool,
    second_started: bool,
    start_second: bool,
    start_error: Option<String>,
    first_tick: Option<u64>,
    second_tick: Option<u64>,
}

#[derive(Default)]
struct NetLogs(Mutex<Vec<Value>>);

static NET_LOGS: NetLogs = NetLogs(Mutex::new(Vec::new()));
static NET_LOGS_INSTALLED: Once = Once::new();

impl api::hostlog::Sink for NetLogs {
    fn test_nav_trace_enabled(&self) -> bool {
        true
    }

    fn record(&self, record: &api::hostlog::Record<'_>) {
        if matches!(record.source, api::hostlog::Source::Nav) {
            self.0
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push(json!({
                    "slot": record.slot,
                    "tick": record.tick,
                    "message": record.message,
                }));
        }
    }
}

fn install_net_log_sink() {
    NET_LOGS_INSTALLED.call_once(|| {
        assert!(
            api::hostlog::install_sink(&NET_LOGS),
            "W2 requires its navigation evidence sink"
        );
    });
}

fn nav_logs_since(offset: usize, account: &str) -> Vec<Value> {
    NET_LOGS
        .0
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .iter()
        .skip(offset)
        .filter(|row| row["slot"].as_str() == Some(account))
        .cloned()
        .collect()
}

fn npc_crossing(world: &nav_planner::world::NavWorld, npc_id: i32) -> Fixture {
    let table = world
        .graph
        .zones
        .as_ref()
        .expect("R289 pack contains the content-derived zone table");
    let kinds = table.kinds();
    let state = nav_planner::WorldState::empty().with_map_members(true);
    let options = nav_planner::router::FindOptions {
        zones: nav_planner::zones::ZoneExempt::all(),
        ..Default::default()
    };
    for (index, zone) in table.zones().iter().enumerate() {
        let Some(kind) = kinds.get(usize::from(zone.kind)) else {
            continue;
        };
        if kind.npc_id != npc_id || zone.level > 3 {
            continue;
        }
        let zone_index = u16::try_from(index).expect("zone index fits the pack format");
        let level = i32::from(zone.level);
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
                if table.at(origin).any(|candidate| candidate == zone_index)
                    || table
                        .at(destination)
                        .any(|candidate| candidate == zone_index)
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
                let Ok(route_view) = nav_planner::producer::route_view(world, &route) else {
                    continue;
                };
                if route_crosses(route_view, table, FixtureKey::Npc(zone_index)) {
                    return Fixture {
                        key: FixtureKey::Npc(zone_index),
                        zone_index,
                        npc_id,
                        kind_id: kind.id.to_string(),
                        kind_label: kind.label.to_string(),
                        bounds: [zone.min_x, zone.min_z, zone.max_x, zone.max_z],
                        spawn: WorldTile {
                            x: zone.spawn_x,
                            z: zone.spawn_z,
                            level,
                        },
                        origin,
                        destination,
                    };
                }
            }
        }
    }
    panic!("R289 pack has no walk-only crossing for NPC {npc_id}")
}

fn group_crossing(world: &nav_planner::world::NavWorld, group_id: &str) -> Fixture {
    let table = world
        .graph
        .zones
        .as_ref()
        .expect("R289 pack contains the content-derived zone table");
    let group_key = table
        .resolve(group_id)
        .unwrap_or_else(|| panic!("R289 pack has no zone group {group_id}"));
    let kinds = table.kinds();
    let state = nav_planner::WorldState::empty().with_map_members(true);
    let options = nav_planner::router::FindOptions {
        zones: nav_planner::zones::ZoneExempt::all(),
        ..Default::default()
    };
    for (index, zone) in table.zones().iter().enumerate() {
        let zone_index = u16::try_from(index).expect("zone index fits the pack format");
        if table.key(zone_index) != group_key || zone.level > 3 {
            continue;
        }
        let Some(kind) = kinds.get(usize::from(zone.kind)) else {
            continue;
        };
        let level = i32::from(zone.level);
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
                if fixture_tile_matches(table, FixtureKey::Group(group_key), origin)
                    || fixture_tile_matches(table, FixtureKey::Group(group_key), destination)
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
                let Ok(route_view) = nav_planner::producer::route_view(world, &route) else {
                    continue;
                };
                if route_crosses(route_view, table, FixtureKey::Group(group_key)) {
                    return Fixture {
                        key: FixtureKey::Group(group_key),
                        zone_index,
                        npc_id: kind.npc_id,
                        kind_id: kind.id.to_string(),
                        kind_label: kind.label.to_string(),
                        bounds: [zone.min_x, zone.min_z, zone.max_x, zone.max_z],
                        spawn: WorldTile {
                            x: zone.spawn_x,
                            z: zone.spawn_z,
                            level,
                        },
                        origin,
                        destination,
                    };
                }
            }
        }
    }
    panic!("R289 pack zone group {group_id} has no walk-only crossing")
}

fn fixture_tile_matches(
    table: &nav_planner::zones::ZoneTable,
    key: FixtureKey,
    tile: WorldTile,
) -> bool {
    table.at(tile).any(|index| match key {
        FixtureKey::Npc(expected) => index == expected,
        FixtureKey::Group(expected) => table.key(index) == expected,
    })
}

fn route_crosses(
    route: nav_planner::contract::RouteView<'_>,
    table: &nav_planner::zones::ZoneTable,
    key: FixtureKey,
) -> bool {
    route.legs().any(|leg| match leg {
        nav_planner::contract::LegView::Walk(tiles) => tiles
            .iter()
            .any(|tile| fixture_tile_matches(table, key, *tile)),
        nav_planner::contract::LegView::Transport(edge) => {
            fixture_tile_matches(table, key, edge.anchor())
                || fixture_tile_matches(table, key, edge.landing())
        }
    })
}

fn seed_ready(case: Case, snapshot: &GameSnapshot) -> bool {
    let stat = |index| snapshot.stats().iter().find(|row| row.index == index);
    let hp = stat(HP_STAT).map(|row| row.effective).unwrap_or_default();
    let prayer = stat(PRAYER_STAT);
    let defence = stat(DEFENCE_STAT);
    let attack = stat(0);
    let strength = stat(2);
    let lobsters = inventory_count(snapshot, LOBSTER_ID);
    let antipoison = inventory_count(snapshot, ANTIPOISON_ID);
    let combat_stats_ready = prayer.is_some_and(|row| row.base >= 43 && row.effective > 0)
        && defence.is_some_and(|row| row.base == 1)
        && attack.is_some_and(|row| row.base == 1)
        && strength.is_some_and(|row| row.base == 1)
        && lobsters >= 8;
    combat_stats_ready
        && match case {
            Case::Fire => (8..=9).contains(&hp),
            Case::Protect => hp >= 30,
            Case::Poison => hp >= 18 && antipoison == 1,
        }
}

fn inventory_count(snapshot: &GameSnapshot, item_id: i32) -> i32 {
    snapshot
        .inventory()
        .iter()
        .filter(|item| item.def.id == item_id)
        .map(|item| item.count)
        .sum()
}

fn stat_value(snapshot: &GameSnapshot, index: i32) -> Option<(i32, i32)> {
    snapshot
        .stats()
        .iter()
        .find(|row| row.index == index)
        .map(|row| (row.base, row.effective))
}

fn sample_snapshot(snapshot: &GameSnapshot, client: &client::client::Client, tick: u32) -> Value {
    let tile = snapshot
        .tile()
        .map(|(x, z, level)| WorldTile { x, z, level });
    let prayers = snapshot
        .varps()
        .iter()
        .filter(|row| (83..=97).contains(&row.index) && row.value == 1)
        .map(|row| row.index)
        .collect::<Vec<_>>();
    let hitmarks = snapshot.hitmarks().map(|marks| {
        marks
            .marks
            .iter()
            .map(|mark| {
                json!({
                    "kind": mark.kind,
                    "value": mark.value,
                    "cycle": mark.cycle,
                    "loop_cycle": marks.loop_cycle,
                })
            })
            .collect::<Vec<_>>()
    });
    let (hp_base, hp) = stat_value(snapshot, HP_STAT).unwrap_or_default();
    let (prayer_base, prayer) = stat_value(snapshot, PRAYER_STAT).unwrap_or_default();
    json!({
        "tick": tick,
        "session": client.gens.session,
        "player_generation": client.gens.player_info,
        "tile": tile,
        "ingame": client.ingame,
        "scene_state": client.scene_state,
        "hp_base": hp_base,
        "hp": hp,
        "prayer_base": prayer_base,
        "prayer": prayer,
        "lobsters": inventory_count(snapshot, LOBSTER_ID),
        "antipoison": inventory_count(snapshot, ANTIPOISON_ID),
        "prayer_varps": (83..=97).map(|index| json!({
            "index": index,
            "value": snapshot.varps().iter().find(|row| row.index == index).map(|row| row.value),
        })).collect::<Vec<_>>(),
        "active_prayers": prayers,
        "hitmarks": hitmarks,
        "map_flag": snapshot.map_flag(),
        "last_movement": snapshot.last_server_movement_tick(),
    })
}

fn send_cheat(
    client: &mut client::client::Client,
    state: &mut LiveState,
    tick: u32,
    command: &str,
) -> bool {
    let accepted = api::interact::cheat(client, command).is_sent();
    state.commands.push(json!({
        "tick": tick,
        "command": command,
        "accepted": accepted,
    }));
    if !accepted {
        state.setup_error = Some(format!("engine refused setup command {command:?}"));
    }
    accepted
}

fn frame_hook(
    state: Arc<Mutex<LiveState>>,
    account: String,
    case: Case,
    fixture: Fixture,
    arm: Arc<SlotArm>,
) -> impl Fn(&mut client::client::Client, &str, crate::SlotFrameInput) + Send + Sync + 'static {
    move |client, username, _input| {
        if username != account {
            return;
        }
        client.set_draw(true);
        let mut snapshot = GameSnapshot::new();
        snapshot.rebuild(client);
        let tile = snapshot
            .tile()
            .map(|(x, z, level)| WorldTile { x, z, level });
        // The fresh view counts lifetime player edges. Join runtime receipts
        // on the session clock anchored at the successful login instead.
        let tick = snapshot.tick_health().server_ticks as u32;
        let hp = stat_value(&snapshot, HP_STAT).map(|(_, effective)| effective);
        let fresh_poison_hitmark = snapshot.hitmarks().and_then(|marks| {
            marks
                .marks
                .iter()
                .find(|mark| mark.kind == 2 && mark.value > 0)
                .map(|mark| {
                    json!({
                        "tick": tick,
                        "kind": mark.kind,
                        "value": mark.value,
                        "cycle": mark.cycle,
                        "loop_cycle": marks.loop_cycle,
                    })
                })
        });
        let mut state = state.lock().unwrap_or_else(|error| error.into_inner());
        if state
            .samples
            .last()
            .is_some_and(|row| row["session"].as_u64() != Some(client.gens.session))
        {
            if state.ready {
                state.start_error = Some("session changed during the W2 proof".into());
                return;
            }
            state.samples.clear();
        }
        let last = state.samples.last_mut();
        match last {
            Some(row) if row["tick"].as_u64() == Some(u64::from(tick)) => {
                // Scene loading can finish without a new PLAYER_INFO edge.
                // Keep the coherent scene observation for that edge.
                if row["scene_state"] != client.scene_state {
                    *row = sample_snapshot(&snapshot, client, tick);
                }
            }
            _ => state.samples.push(sample_snapshot(&snapshot, client, tick)),
        }
        if state.setup_error.is_some() || !client.ingame || client.scene_state != 2 {
            return;
        }
        match state.setup_stage {
            SetupStage::HopMainland => {
                let command = api::interact::tele_args(MAINLAND.2, MAINLAND.0, MAINLAND.1);
                if send_cheat(client, &mut state, tick, &command) {
                    state.setup_stage = SetupStage::AwaitHop;
                }
            }
            SetupStage::AwaitHop
                if tile
                    == Some(WorldTile {
                        x: MAINLAND.0,
                        z: MAINLAND.1,
                        level: MAINLAND.2,
                    }) =>
            {
                if send_cheat(client, &mut state, tick, "setvar tutorial 1000")
                    && send_cheat(client, &mut state, tick, "getvar tutorial")
                {
                    state.setup_stage = SetupStage::AwaitTutorial;
                }
            }
            SetupStage::AwaitTutorial
                if snapshot
                    .chat_lines()
                    .iter()
                    .any(|line| line.text.eq_ignore_ascii_case("get tutorial: 1000"))
                    || snapshot
                        .chat_modal_texts()
                        .iter()
                        .any(|line| line.eq_ignore_ascii_case("get tutorial: 1000")) =>
            {
                let ifaces = Arc::clone(&client.ifaces);
                if !api::interact::logout(client, &ifaces) {
                    state.setup_error = Some("tutorial logout interface was unavailable".into());
                } else {
                    arm.arm_explicit_login();
                    state.setup_stage = SetupStage::AwaitRelog {
                        from_session: client.gens.session,
                    };
                }
            }
            SetupStage::AwaitRelog { from_session }
                if client.gens.session != from_session && !snapshot.stats().is_empty() =>
            {
                state.setup_stage = SetupStage::Seed(0);
            }
            SetupStage::Seed(index) => {
                let commands = case.seed_commands();
                if let Some(command) = commands.get(index) {
                    if send_cheat(client, &mut state, tick, command) {
                        state.setup_stage = if index + 1 == commands.len() {
                            SetupStage::AwaitSeed
                        } else {
                            SetupStage::Seed(index + 1)
                        };
                    }
                }
            }
            SetupStage::AwaitSeed if seed_ready(case, &snapshot) => {
                let command = api::interact::tele_args(
                    fixture.origin.level,
                    fixture.origin.x,
                    fixture.origin.z,
                );
                if send_cheat(client, &mut state, tick, &command) {
                    state.setup_stage = SetupStage::AwaitOrigin;
                }
            }
            SetupStage::AwaitOrigin if tile == Some(fixture.origin) => {
                state.setup_stage = if case == Case::Poison {
                    SetupStage::DrainPoison
                } else {
                    state.ready = true;
                    SetupStage::Ready
                };
            }
            SetupStage::DrainPoison => {
                if send_cheat(client, &mut state, tick, POISON_DRAIN) {
                    state.setup_stage = SetupStage::AwaitDrained;
                }
            }
            SetupStage::AwaitDrained if hp.is_some_and(|value| (1..=9).contains(&value)) => {
                if send_cheat(client, &mut state, tick, POISON_SEED) {
                    state.setup_stage = SetupStage::AwaitPoisonMark;
                }
            }
            SetupStage::AwaitPoisonMark if fresh_poison_hitmark.is_some() => {
                state.poison_hitmark = fresh_poison_hitmark;
                state.ready = true;
                state.setup_stage = SetupStage::Ready;
            }
            _ => {}
        }
    }
}

fn slot_is_ready(play: &super::Play, account: &str) -> bool {
    play.statuses()
        .iter()
        .any(|status| status.username == account && status.ingame && status.scene_state == 2)
}

fn wait_for_setup(
    play: &super::Play,
    account: &str,
    state: &Arc<Mutex<LiveState>>,
) -> Result<(), String> {
    let deadline = Instant::now() + SETUP_TIMEOUT;
    loop {
        let (ready, error) = {
            let state = state.lock().unwrap_or_else(|error| error.into_inner());
            (state.ready, state.setup_error.clone())
        };
        if let Some(error) = error {
            return Err(error);
        }
        if ready && slot_is_ready(play, account) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!("W2 account setup exceeded {SETUP_TIMEOUT:?}"));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    First,
    Cure,
}

struct NativeWalkScript {
    state: Arc<Mutex<LiveState>>,
    case: Case,
    first_target: WorldTile,
    second_target: WorldTile,
    handle: Option<ActionHandle<Walk>>,
    active_phase: Option<Phase>,
}

impl Script for NativeWalkScript {
    fn tick(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        let begin = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            match self.active_phase {
                None if !state.first_started => {
                    state.first_started = true;
                    state.first_tick = Some(tick.cx.evidence().tick);
                    Some(Phase::First)
                }
                None if state.start_second && !state.second_started => {
                    state.second_started = true;
                    state.second_tick = Some(tick.cx.evidence().tick);
                    Some(Phase::Cure)
                }
                _ => None,
            }
        };
        if let Some(phase) = begin {
            let target = match phase {
                Phase::First => self.first_target,
                Phase::Cure => self.second_target,
            };
            let request = walk_request(self.case, phase, target, tick.cx.evidence());
            match tick.actions.begin::<Walk>(request, &mut tick.cx) {
                Ok(handle) => {
                    self.active_phase = Some(phase);
                    self.handle = Some(handle);
                }
                Err(error) => {
                    let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
                    state.start_error = Some(format!("native Walk begin failed: {error:?}"));
                }
            }
        }
        if let (Some(handle), Some(phase)) = (&self.handle, self.active_phase) {
            if let Poll::Ready(result) = tick.actions.poll(handle, &mut tick.cx) {
                let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
                match phase {
                    Phase::First => state.first_result = Some(result),
                    Phase::Cure => state.second_result = Some(result),
                }
                self.handle = None;
                self.active_phase = None;
            }
        }
        Ok(ScriptFlow::Continue)
    }
}

fn walk_request(
    case: Case,
    phase: Phase,
    target: WorldTile,
    required_after: api::quest_progress::EvidenceStamp,
) -> WalkRequest {
    let (protect, food_guard, cure_guard, allow_food) = match (case, phase) {
        (Case::Protect, Phase::First) => (true, true, false, true),
        (Case::Poison, Phase::First) | (Case::Fire, Phase::First) => (false, true, false, true),
        (Case::Poison, Phase::Cure) => (false, false, true, false),
        (Case::Fire | Case::Protect, Phase::Cure) => unreachable!("only poison has a cure leg"),
    };
    WalkRequest {
        target,
        candidate_goals: None,
        loc_id: None,
        radius: 0,
        arrival: nav_planner::arrival::ArrivalKind::Reach,
        options: WalkOptions {
            allow_danger_zones: WalkBit::Allow,
            ..WalkOptions::default()
        },
        required_after,
        evidence: None,
        cross: Box::default(),
        avoid: Box::default(),
        protect,
        food_guard,
        cure_guard,
        allow: WalkAllow {
            prayer: true,
            food: allow_food,
            escape: false,
        },
        dialogue_prefer: None,
    }
}

#[derive(Clone)]
struct RouteSample {
    request_id: u64,
    generation: u64,
    route: crate::walk_plan::RoutePath,
}

fn route_sample(play: &super::Play, account: &str) -> Option<RouteSample> {
    let navs = play
        .nav
        .navs
        .lock()
        .unwrap_or_else(|error| error.into_inner());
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

fn route_value(sample: &RouteSample, world: &nav_planner::world::NavWorld) -> Option<Value> {
    let route = sample.route.view_in(world)?;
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
        })
        .collect::<Vec<_>>();
    Some(json!({
        "request_id": sample.request_id,
        "generation": sample.generation,
        "destination": route.destination(),
        "ticks": route.ticks(),
        "legs": legs,
    }))
}

fn condition_sample(play: &super::Play, account: &str) -> Option<Value> {
    let navs = play
        .nav
        .navs
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let bot = navs.get(account)?;
    let condition = bot.condition.published();
    Some(json!({
        "tick": condition.tick,
        "poison": format!("{:?}", condition.poison),
        "poison_active": matches!(
            condition.poison,
            api::condition::PoisonState::Onset { .. } | api::condition::PoisonState::Poisoned { .. }
        ),
        "poison_resolved": matches!(
            condition.poison,
            api::condition::PoisonState::Clear | api::condition::PoisonState::Immune { .. }
        ),
        "antipoison_doses": condition.cures.antipoison,
        "cure_policy": format!("{:?}", bot.cure_poison),
        "walk_guard": bot.walk_guard.is_some(),
        "walk_guard_off": bot.walk_guard_off.is_some(),
        "native_end": bot.native_end.as_ref().map(|(_, end)| format!("{end:?}")),
    }))
}

fn guard_settled(play: &super::Play, account: &str) -> bool {
    let navs = play
        .nav
        .navs
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    navs.get(account)
        .is_some_and(|bot| bot.walk_guard.is_none() && bot.walk_guard_off.is_none())
}

fn collect_observations(
    play: &super::Play,
    account: &str,
    world: &nav_planner::world::NavWorld,
    routes: &mut Vec<Value>,
    conditions: &mut Vec<Value>,
) {
    if let Some(sample) = route_sample(play, account) {
        if let Some(value) = route_value(&sample, world) {
            if routes.last() != Some(&value) {
                routes.push(value);
            }
        }
    }
    if let Some(sample) = condition_sample(play, account) {
        if conditions.last().and_then(|row| row["tick"].as_u64()) != sample["tick"].as_u64() {
            conditions.push(sample);
        }
    }
}

fn sync_cure_policy(
    play: &super::Play,
    account: &str,
    arm: &SlotArm,
    policy: vault::CurePoison,
) -> Result<(), String> {
    arm.set_cure_poison(policy);
    let expected = match policy {
        vault::CurePoison::WhenNeeded => script::survival::CurePoison::WhenNeeded,
        vault::CurePoison::Always => script::survival::CurePoison::Always,
        vault::CurePoison::Never => script::survival::CurePoison::Never,
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let observed = play
            .nav
            .navs
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(account)
            .map(|bot| bot.cure_poison);
        if observed == Some(expected) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!("slot did not mirror CurePoison::{expected:?}"));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn start_native_walk(
    play: &mut super::Play,
    account: &str,
    state: Arc<Mutex<LiveState>>,
    case: Case,
    fixture: &Fixture,
) -> Result<(), String> {
    let handle = play.script_start_handle();
    let run = handle
        .start_test_script(
            account,
            Box::new(NativeWalkScript {
                state: Arc::clone(&state),
                case,
                first_target: fixture.destination,
                second_target: fixture.origin,
                handle: None,
                active_phase: None,
            }),
            None,
        )
        .map_err(|error| format!("install native walk script: {error}"))?;
    if play.script_native_run(account) != Some(run) {
        return Err("installed native walk run key was not retained".into());
    }
    play.wake(account);
    Ok(())
}

fn wait_for_postwalk(
    play: &super::Play,
    account: &str,
    case: Case,
    state: &Arc<Mutex<LiveState>>,
    capture: &Arc<Mutex<CombatCapture>>,
    destination: WorldTile,
) -> bool {
    let deadline = Instant::now() + POST_WALK_TIMEOUT;
    loop {
        let cure_settled = case != Case::Poison
            || condition_sample(play, account).is_some_and(|sample| {
                sample["poison_resolved"] == true && sample["antipoison_doses"] == 0
            });
        let prayer_settled = case != Case::Protect || {
            let state = state.lock().unwrap_or_else(|error| error.into_inner());
            let capture = capture.lock().unwrap_or_else(|error| error.into_inner());
            prayer_off_stable(&state.samples, &capture.actions, destination)
        };
        let settled = guard_settled(play, account);
        if settled && cure_settled && prayer_settled {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn prayer_action_rows(actions: &[Value]) -> Vec<(i32, u32, Vec<i32>)> {
    actions
        .iter()
        .filter(|action| {
            action["kind"] == "guard"
                && action["op"] == "if-button"
                && action["accepted"] == true
                && action["dispatch"] == "sent"
        })
        .filter_map(|action| {
            let component = i32::try_from(action["component_id"].as_i64()?).ok()?;
            let tick = u32::try_from(action["snapshot_tick"].as_u64()?).ok()?;
            let before = action["snapshot"]["prayer_varps"]
                .as_array()?
                .iter()
                .filter(|row| row["value"].as_i64() == Some(1))
                .filter_map(|row| i32::try_from(row["index"].as_i64()?).ok())
                .collect();
            Some((component, tick, before))
        })
        .collect()
}

fn prayer_off_stable(samples: &[Value], actions: &[Value], destination: WorldTile) -> bool {
    let clicks = prayer_action_rows(actions);
    let Some((component, on_tick, _)) = clicks.iter().find(|(_, _, active)| active.is_empty())
    else {
        return false;
    };
    let Some((_, off_tick, _)) = clicks
        .iter()
        .find(|(button, tick, active)| button == component && tick > on_tick && !active.is_empty())
    else {
        return false;
    };
    let destination = json!(destination);
    if !samples.iter().any(|sample| {
        sample["tile"] == destination
            && sample["tick"]
                .as_u64()
                .is_some_and(|tick| tick <= u64::from(*off_tick))
    }) {
        return false;
    }

    let mut clear_edges = 0;
    let mut last_clear = u64::from(*off_tick);
    for sample in samples {
        let Some(tick) = sample["tick"].as_u64().filter(|tick| *tick > last_clear) else {
            continue;
        };
        match sample["active_prayers"].as_array() {
            Some(prayers) if prayers.is_empty() => {
                clear_edges += 1;
                last_clear = tick;
            }
            Some(_) if clear_edges == 0 => {} // Wait for the off click's echo.
            _ => return false,
        }
    }
    clear_edges >= PRAYER_STABLE_TICKS
}

fn receipt_value(result: Option<&Result<WalkReceipt, ActionError>>) -> Value {
    match result {
        Some(Ok(receipt)) => json!({
            "request_id": receipt.request_id,
            "end": format!("{:?}", receipt.end),
            "goal": receipt.goal,
            "escape": receipt.escape.map(|escape| format!("{escape:?}")),
            "detail": receipt.detail.as_deref(),
        }),
        Some(Err(error)) => json!({"error": format!("{error:?}")}),
        None => Value::Null,
    }
}

fn arrived_without_escape(result: Option<&Result<WalkReceipt, ActionError>>) -> bool {
    matches!(result, Some(Ok(receipt)) if receipt.end == WalkEnd::Arrived && receipt.escape.is_none())
}

fn result_request_id(result: Option<&Result<WalkReceipt, ActionError>>) -> Option<u64> {
    match result? {
        Ok(receipt) => Some(receipt.request_id),
        Err(_) => None,
    }
}

fn nav_guard_state(play: &super::Play, account: &str) -> Value {
    let navs = play
        .nav
        .navs
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let Some(bot) = navs.get(account) else {
        return Value::Null;
    };
    json!({
        "walk_guard": bot.walk_guard.is_some(),
        "walk_guard_off": bot.walk_guard_off.is_some(),
        "native_end": bot.native_end.as_ref().map(|(_, end)| format!("{end:?}")),
        "route_generation": bot.route_generation,
        "route_request_id": bot.route_request_id,
    })
}

fn field_u64(message: &str, name: &str) -> Option<u64> {
    let rest = message.split_once(name)?.1;
    let digits = rest
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>();
    digits.parse().ok()
}

fn field_i32(message: &str, name: &str) -> Option<i32> {
    let rest = message.split_once(name)?.1;
    let value = rest
        .chars()
        .take_while(|character| character.is_ascii_digit() || *character == '-')
        .collect::<String>();
    value.parse().ok()
}

fn fire_log(logs: &[Value]) -> Option<&Value> {
    logs.iter().find(|row| {
        row["message"]
            .as_str()
            .is_some_and(|message| message.starts_with("walk-net would-fire "))
    })
}

fn fire_route_is_stable(routes: &[Value], request_id: u64, generation: u64, tick: u32) -> bool {
    let before = routes
        .iter()
        .filter(|route| {
            route["request_id"].as_u64() == Some(request_id)
                && route["generation"].as_u64() == Some(generation)
        })
        .filter(|route| {
            route["observed_tick"]
                .as_u64()
                .is_some_and(|observed| observed <= u64::from(tick))
        })
        .next_back();
    let Some(before) = before else {
        return false;
    };
    let mut followed = false;
    for after in routes.iter().filter(|route| {
        route["request_id"].as_u64() == Some(request_id)
            && route["observed_tick"]
                .as_u64()
                .is_some_and(|observed| observed > u64::from(tick))
    }) {
        if after["generation"].as_u64() != Some(generation) || after["route"] != before["route"] {
            return false;
        }
        followed = true;
    }
    followed
}

fn observed_tick(state: &Arc<Mutex<LiveState>>) -> u32 {
    state
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .samples
        .last()
        .and_then(|sample| sample["tick"].as_u64())
        .and_then(|tick| u32::try_from(tick).ok())
        .unwrap_or_default()
}

fn collect_route_history(
    play: &super::Play,
    account: &str,
    world: &nav_planner::world::NavWorld,
    state: &Arc<Mutex<LiveState>>,
    history: &mut Vec<Value>,
) {
    let Some(sample) = route_sample(play, account) else {
        return;
    };
    let Some(route) = route_value(&sample, world) else {
        return;
    };
    let observation = json!({
        "observed_tick": observed_tick(state),
        "request_id": sample.request_id,
        "generation": sample.generation,
        "route": route,
    });
    if history.last() != Some(&observation) {
        history.push(observation);
    }
}

fn wait_for_walks_with_history(
    play: &mut super::Play,
    account: &str,
    state: &Arc<Mutex<LiveState>>,
    case: Case,
    arm: &SlotArm,
    world: &nav_planner::world::NavWorld,
) -> (Vec<Value>, Vec<Value>, Vec<Value>, bool) {
    let mut route_history = Vec::new();
    let mut routes = Vec::new();
    let mut conditions = Vec::new();
    let mut phase_deadline = Instant::now() + WALK_TIMEOUT;
    let mut second_requested = false;
    let mut timed_out = false;
    loop {
        collect_route_history(play, account, world, state, &mut route_history);
        collect_observations(play, account, world, &mut routes, &mut conditions);
        let (first_done, second_done, start_error) = {
            let state = state.lock().unwrap_or_else(|error| error.into_inner());
            (
                state.first_result.is_some(),
                state.second_result.is_some(),
                state.start_error.clone(),
            )
        };
        if case == Case::Poison && first_done && !second_requested {
            if let Err(error) = sync_cure_policy(play, account, arm, vault::CurePoison::WhenNeeded)
            {
                state
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .start_error = Some(error);
                break;
            }
            state
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .start_second = true;
            play.wake(account);
            second_requested = true;
            phase_deadline = Instant::now() + WALK_TIMEOUT;
        }
        if (case == Case::Poison && second_done) || (case != Case::Poison && first_done) {
            break;
        }
        if start_error.is_some() {
            break;
        }
        if Instant::now() >= phase_deadline {
            timed_out = true;
            state
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .start_error = Some(format!("native walk exceeded {WALK_TIMEOUT:?}"));
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    collect_route_history(play, account, world, state, &mut route_history);
    collect_observations(play, account, world, &mut routes, &mut conditions);
    (route_history, routes, conditions, timed_out)
}

fn route_crossed_fixture(
    routes: &[Value],
    request_id: u64,
    fixture: &Fixture,
    world: &nav_planner::world::NavWorld,
) -> bool {
    let Some(table) = world.graph.zones.as_ref() else {
        return false;
    };
    let Some(route) = routes
        .iter()
        .find(|route| route["request_id"].as_u64() == Some(request_id))
    else {
        return false;
    };
    route["legs"].as_array().is_some_and(|legs| {
        legs.iter().any(|leg| {
            leg["tiles"].as_array().is_some_and(|tiles| {
                tiles.iter().any(|tile| {
                    let Some(x) = tile["x"]
                        .as_i64()
                        .and_then(|value| i32::try_from(value).ok())
                    else {
                        return false;
                    };
                    let Some(z) = tile["z"]
                        .as_i64()
                        .and_then(|value| i32::try_from(value).ok())
                    else {
                        return false;
                    };
                    let Some(level) = tile["level"]
                        .as_i64()
                        .and_then(|value| i32::try_from(value).ok())
                    else {
                        return false;
                    };
                    fixture.matches_tile(table, WorldTile { x, z, level })
                })
            })
        })
    })
}

fn prayer_on_in_fixture(
    samples: &[Value],
    fixture: &Fixture,
    world: &nav_planner::world::NavWorld,
    on_tick: u32,
    off_tick: u32,
) -> Option<Value> {
    let table = world.graph.zones.as_ref()?;
    samples
        .iter()
        .find(|sample| {
            let Some(tick) = sample["tick"]
                .as_u64()
                .and_then(|tick| u32::try_from(tick).ok())
            else {
                return false;
            };
            tick > on_tick
                && tick < off_tick
                && sample["active_prayers"]
                    .as_array()
                    .is_some_and(|prayers| !prayers.is_empty())
                && sample["tile"].as_object().is_some_and(|tile| {
                    let Some(x) = tile["x"]
                        .as_i64()
                        .and_then(|value| i32::try_from(value).ok())
                    else {
                        return false;
                    };
                    let Some(z) = tile["z"]
                        .as_i64()
                        .and_then(|value| i32::try_from(value).ok())
                    else {
                        return false;
                    };
                    let Some(level) = tile["level"]
                        .as_i64()
                        .and_then(|value| i32::try_from(value).ok())
                    else {
                        return false;
                    };
                    fixture.matches_tile(table, WorldTile { x, z, level })
                })
        })
        .cloned()
}

fn guard_upkeep_at<'a>(logs: &'a [Value], tick: u64, op: &str) -> Option<(&'a Value, &'a str)> {
    logs.iter().find_map(|row| {
        let message = row["message"].as_str()?;
        (field_u64(message, "tick=") == Some(tick) && message.contains(op))
            .then_some((row, message))
    })
}

fn eat_settled(actions: &[Value], samples: &[Value], upkeep_logs: &[Value]) -> Option<Value> {
    actions
        .iter()
        .filter(|action| {
            action["kind"] == "guard"
                && action["op"] == "eat"
                && action["accepted"] == true
                && action["dispatch"] == "sent"
                && action["item"].as_str() == Some("Lobster")
        })
        .find_map(|action| {
            let tick = action["snapshot_tick"].as_u64()?;
            let snapshot = &action["snapshot"];
            let hp_before = snapshot["stats"]
                .as_array()?
                .iter()
                .find(|row| row["index"] == HP_STAT)?["effective"]
                .as_i64()?;
            let food_before: i64 = snapshot["inventory"]
                .as_array()?
                .iter()
                .filter(|row| row["id"] == LOBSTER_ID)
                .filter_map(|row| row["count"].as_i64())
                .sum();
            let (upkeep, message) = guard_upkeep_at(upkeep_logs, tick, "op=Eat")?;
            let pulse = field_i32(message, "poison=")?;
            let line = field_i32(message, "eat_floor=")?;
            if pulse <= 0 || line < pulse || hp_before <= 0 || hp_before > i64::from(line) {
                return None;
            }
            let after = samples.iter().find(|sample| {
                sample["tick"]
                    .as_u64()
                    .is_some_and(|at| at > tick && at <= tick.saturating_add(4))
                    && sample["hp"].as_i64().is_some_and(|hp| hp > hp_before)
                    && sample["lobsters"]
                        .as_i64()
                        .is_some_and(|count| count < food_before)
            })?;
            Some(json!({
                "action": action,
                "before": {"tick": tick, "hp": hp_before, "lobsters": food_before},
                "after": after,
                "upkeep": upkeep,
            }))
        })
}

fn run_live(case: Case) {
    assert_eq!(
        std::env::var("LIVE").as_deref(),
        Ok("1"),
        "W2 requires LIVE=1"
    );
    install_net_log_sink();

    let evidence_root = absolute_env_path("BOT_EVIDENCE_DIR");
    std::fs::create_dir_all(&evidence_root).expect("create W2 evidence root");
    let evidence_root = evidence_root
        .canonicalize()
        .expect("canonicalize W2 evidence root");
    let _home = required_directory("HOME", &evidence_root);
    let cache = required_directory("BOT_CACHE_DIR", &evidence_root);
    let engine_dir = absolute_env_path("WORLD_ENGINE_DIR")
        .canonicalize()
        .expect("resolve R289 engine directory");
    let nav_pack = absolute_env_path("WORLD_NAV_PACK")
        .canonicalize()
        .expect("resolve R289 navigation pack");
    let port = std::env::var("BOT_GAME_PORT")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(44594);
    let http_port = std::env::var("BOT_HTTP_PORT")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(1080);
    let options = ProfileOptions {
        profile: Some("local-289".into()),
        revision: Some("289".into()),
        host: Some("127.0.0.1".into()),
        asset_host: Some("127.0.0.1".into()),
        port: Some(port),
        http_port: Some(http_port),
        engine_dir: Some(engine_dir),
        cache_dir: Some(cache.clone()),
        unpack_dir: Some(cache),
        #[cfg(feature = "test-support")]
        vault_path: Some(_home.join("vault-walk-net")),
        nav_pack: Some(nav_pack.clone()),
        ..ProfileOptions::default()
    };
    let template = options
        .resolve_preset(None)
        .expect("resolve explicit local-289 profile")
        .prepare_template()
        .expect("prepare local-289 live template");
    let world = template
        .world()
        .expect("template contains R289 navigation world");
    let fixture = case.fixture(world.as_ref());

    let names = mint_live_names(1);
    let (account, password) = mint_live_entries(&names)
        .into_iter()
        .next()
        .expect("mint one owned W2 live account");
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("W2 evidence clock")
        .as_nanos()
        .to_string();
    let run_dir = evidence_root.join(format!("W2_{}_{}_{}", case.name(), account, stamp));
    std::fs::create_dir_all(&run_dir).expect("create per-account W2 evidence directory");
    let capture = Arc::new(Mutex::new(CombatCapture::default()));
    let _registration = CaptureRegistration::install(&account, Arc::clone(&capture));
    let log_offset = NET_LOGS
        .0
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .len();
    let state = Arc::new(Mutex::new(LiveState::default()));
    let mailbox = FrameBuf::new();
    let frame_mailbox = Arc::clone(&mailbox);
    let frame_state = Arc::clone(&state);
    let frame_account = account.clone();
    let mut profile = live_profile(account.clone(), password);
    if case == Case::Poison {
        profile.settings.survival.cure_poison = vault::CurePoison::Never;
    }
    let arm = SlotArm::new(profile.uid, true);
    let frame_arm = Arc::clone(&arm);
    let frame_fixture = fixture.clone();
    let mut play = run_with_template(
        template,
        false,
        vec![],
        move |username| {
            if username == frame_account {
                (None, Some(Arc::clone(&frame_mailbox)))
            } else {
                (None, None)
            }
        },
        frame_hook(frame_state, account.clone(), case, frame_fixture, frame_arm),
    )
    .expect("start one-slot W2 live Play");
    play.try_spawn_slot(profile, None, Some(Arc::clone(&mailbox)), Some(arm.clone()))
        .expect("spawn the owned W2 account");

    let setup_result = wait_for_setup(&play, &account, &state);
    if let Err(error) = &setup_result {
        state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .setup_error = Some(error.clone());
    }
    let setup_state = state.lock().unwrap_or_else(|error| error.into_inner());
    let setup_ok = setup_result.is_ok()
        && setup_state.ready
        && setup_state.setup_error.is_none()
        && slot_is_ready(&play, &account)
        && setup_state.samples.last().is_some_and(|sample| {
            sample["tile"] == json!(fixture.origin)
                && sample["scene_state"] == 2
                && sample["ingame"] == true
        });
    let mut setup_report = json!({
        "case": case.name(),
        "account": account,
        "fixture": fixture.evidence(),
        "setup_ok": setup_ok,
        "setup_error": setup_state.setup_error.clone(),
        "setup_stage": format!("{:?}", setup_state.setup_stage),
        "commands": setup_state.commands.clone(),
        "samples": setup_state.samples.clone(),
        "poison_hitmark": setup_state.poison_hitmark.clone(),
        "profile_cure_policy": format!("{:?}", arm.cure_poison()),
        "slot_status": play.statuses().iter().find(|row| row.username == account).map(|row| json!({
            "ingame": row.ingame,
            "scene_state": row.scene_state,
        })),
    });
    drop(setup_state);
    let stamp_label = stamp.clone();
    let setup_png = super::nav_arrival_live_tests::write_capture(
        &run_dir,
        &stamp_label,
        "01-origin",
        !setup_ok,
        setup_report.take(),
        &mailbox,
    );
    assert!(
        setup_ok,
        "owned account must reach the W2 fixture: {setup_result:?}"
    );
    assert!(setup_png, "save the real pre-walk scene PNG");

    if case == Case::Poison {
        let current = condition_sample(&play, &account).expect("slot condition was published");
        assert_eq!(
            current["poison_active"], true,
            "engine poison state must be observed"
        );
        assert_eq!(
            current["antipoison_doses"], 1,
            "the account must hold one own dose"
        );
        assert_eq!(
            current["cure_policy"], "Never",
            "first food walk must not consume the cure dose"
        );
    }

    let script_result = start_native_walk(&mut play, &account, Arc::clone(&state), case, &fixture);
    if let Err(error) = &script_result {
        state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .start_error = Some(error.clone());
    }
    let (route_history, routes, mut conditions, timed_out) = if script_result.is_ok() {
        wait_for_walks_with_history(&mut play, &account, &state, case, &arm, world.as_ref())
    } else {
        (Vec::new(), Vec::new(), Vec::new(), false)
    };
    let postwalk_settled = script_result.is_ok()
        && wait_for_postwalk(&play, &account, case, &state, &capture, fixture.destination);
    if let Some(condition) = condition_sample(&play, &account) {
        if conditions.last() != Some(&condition) {
            conditions.push(condition);
        }
    }
    let (
        first_result,
        second_result,
        start_error,
        samples,
        poison_hitmark,
        setup_commands,
        first_tick,
        second_tick,
    ) = {
        let state = state.lock().unwrap_or_else(|error| error.into_inner());
        (
            state.first_result.clone(),
            state.second_result.clone(),
            state.start_error.clone(),
            state.samples.clone(),
            state.poison_hitmark.clone(),
            state.commands.clone(),
            state.first_tick,
            state.second_tick,
        )
    };
    let logs = nav_logs_since(log_offset, &account);
    let (actions, frames, capture_invalid) = {
        let capture = capture.lock().unwrap_or_else(|error| error.into_inner());
        (
            capture.actions.clone(),
            capture.frames.clone(),
            capture.invalid_reason.clone(),
        )
    };
    let final_guard_state = nav_guard_state(&play, &account);
    let first_arrived = arrived_without_escape(first_result.as_ref());
    let second_arrived = case != Case::Poison || arrived_without_escape(second_result.as_ref());
    let no_start_error = start_error.is_none();
    let guard_eats = actions
        .iter()
        .filter(|action| action["kind"] == "guard" && action["op"] == "eat")
        .cloned()
        .collect::<Vec<_>>();
    let guard_drinks = actions
        .iter()
        .filter(|action| action["kind"] == "guard" && action["op"] == "drink")
        .cloned()
        .collect::<Vec<_>>();
    let upkeep_logs = logs
        .iter()
        .filter(|row| {
            row["message"]
                .as_str()
                .is_some_and(|message| message.starts_with("walk-net upkeep "))
        })
        .cloned()
        .collect::<Vec<_>>();
    let poison_logs = logs
        .iter()
        .filter(|row| {
            row["message"]
                .as_str()
                .is_some_and(|message| message.starts_with("walk-net poison "))
        })
        .cloned()
        .collect::<Vec<_>>();

    let fire_rows = logs
        .iter()
        .filter(|row| {
            row["message"]
                .as_str()
                .is_some_and(|message| message.starts_with("walk-net would-fire "))
        })
        .collect::<Vec<_>>();
    let fire = fire_log(&logs);
    let fire_event_proved = if case == Case::Fire {
        fire.is_some_and(|row| {
            let message = row["message"].as_str().unwrap_or_default();
            let hp = field_i32(message, "hp=");
            let floor = field_i32(message, "floor=");
            let event_generation = field_u64(message, "generation=");
            hp.zip(floor).is_some_and(|(hp, floor)| hp <= floor)
                && event_generation.is_some()
                && message.contains("reason=EscapeDisabled")
        }) && fire_rows.len() == 1
    } else {
        true
    };
    let fire_followed_route = if case == Case::Fire {
        let request_id = result_request_id(first_result.as_ref());
        let message = fire.and_then(|row| row["message"].as_str());
        let generation = message.and_then(|message| field_u64(message, "generation="));
        let tick = message
            .and_then(|message| field_u64(message, "tick="))
            .and_then(|value| u32::try_from(value).ok());
        request_id
            .zip(generation)
            .zip(tick)
            .is_some_and(|((request_id, generation), tick)| {
                fire_route_is_stable(&route_history, request_id, generation, tick)
                    && samples.iter().any(|sample| {
                        sample["tile"] == json!(fixture.destination)
                            && sample["tick"]
                                .as_u64()
                                .is_some_and(|observed| observed > u64::from(tick))
                    })
            })
    } else {
        true
    };
    let no_stand_mutation = !actions
        .iter()
        .any(|action| action["kind"] == "guard" && action["op"].as_str() == Some("stand"));

    let prayer_clicks = prayer_action_rows(&actions);
    let prayer_on_click = prayer_clicks
        .iter()
        .find(|(_, _, active)| active.is_empty());
    let prayer_off_click = prayer_on_click.and_then(|(component, on_tick, _)| {
        prayer_clicks.iter().find(|(button, tick, active)| {
            button == component && tick > on_tick && !active.is_empty()
        })
    });
    let prayer_on_in_zone =
        prayer_on_click
            .zip(prayer_off_click)
            .and_then(|((_, on_tick, _), (_, off_tick, _))| {
                prayer_on_in_fixture(&samples, &fixture, world.as_ref(), *on_tick, *off_tick)
            });
    let prayer_off_observed =
        case != Case::Protect || prayer_off_stable(&samples, &actions, fixture.destination);
    let protect_proved = case != Case::Protect
        || (first_arrived
            && route_crossed_fixture(
                &routes,
                result_request_id(first_result.as_ref()).unwrap_or_default(),
                &fixture,
                world.as_ref(),
            )
            && prayer_on_click.is_some()
            && prayer_off_click.is_some()
            && prayer_on_in_zone.is_some()
            && prayer_off_observed
            && postwalk_settled);

    let eat_witness = if case == Case::Poison {
        eat_settled(&actions, &samples, &upkeep_logs)
    } else {
        None
    };
    let first_poison_state = conditions
        .iter()
        .find(|sample| sample["poison_active"] == true && sample["antipoison_doses"] == 1);
    let cure_witness = if case == Case::Poison {
        guard_drinks.iter().find_map(|drink| {
            if drink["accepted"] != true
                || drink["dispatch"] != "sent"
                || !drink["item"]
                    .as_str()
                    .is_some_and(|item| item.starts_with("Antipoison("))
            {
                return None;
            }
            let admitted = drink["snapshot_tick"].as_u64()?;
            let (upkeep, _) = guard_upkeep_at(&upkeep_logs, admitted, "op=Drink")?;
            let clear = conditions.iter().find(|sample| {
                sample["tick"].as_u64().is_some_and(|tick| tick > admitted)
                    && sample["poison_resolved"] == true
                    && sample["antipoison_doses"] == 0
            })?;
            Some(json!({"drink": drink, "clear_condition": clear, "upkeep": upkeep}))
        })
    } else {
        None
    };
    let poison_proved = case != Case::Poison
        || (poison_hitmark.is_some()
            && first_arrived
            && second_arrived
            && first_poison_state.is_some()
            && eat_witness.is_some()
            && cure_witness.is_some()
            && postwalk_settled);
    let fire_proved = case != Case::Fire || (fire_event_proved && fire_followed_route);
    let outcome = no_start_error
        && !timed_out
        && capture_invalid.is_none()
        && first_arrived
        && second_arrived
        && postwalk_settled
        && no_stand_mutation
        && fire_proved
        && protect_proved
        && poison_proved;

    let final_report = json!({
        "case": case.name(),
        "account": account,
        "fixture": fixture.evidence(),
        "outcome": outcome,
        "timed_out": timed_out,
        "start_error": start_error,
        "setup_commands": setup_commands,
        "walk_start_host_ticks": {
            "first": first_tick,
            "second": second_tick,
        },
        "first_receipt": receipt_value(first_result.as_ref()),
        "second_receipt": receipt_value(second_result.as_ref()),
        "route_history": route_history,
        "routes": routes,
        "condition_samples": conditions,
        "frame_samples": samples,
        "poison_hitmark": poison_hitmark,
        "nav_logs": logs,
        "walk_net_poison_logs": poison_logs,
        "walk_net_upkeep_logs": upkeep_logs,
        "combat_actions": actions,
        "combat_frames": frames,
        "capture_invalid_reason": capture_invalid,
        "guard_eats": guard_eats,
        "guard_drinks": guard_drinks,
        "eat_witness": eat_witness,
        "cure_witness": cure_witness,
        "first_poison_state": first_poison_state,
        "prayer_clicks": prayer_clicks.iter().map(|(component, tick, before)| json!({
            "component_id": component,
            "tick": tick,
            "prayers_before": before,
        })).collect::<Vec<_>>(),
        "prayer_on_in_zone": prayer_on_in_zone,
        "prayer_off_stable": prayer_off_observed,
        "postwalk_settled": postwalk_settled,
        "final_guard_state": final_guard_state,
        "fire_event_proved": fire_event_proved,
        "fire_route_followed_without_mutation": fire_followed_route,
        "fire_log": fire,
        "no_stand_mutation": no_stand_mutation,
        "w1b_w1c_poison_evidence": {
            "w1b_actual_poison_hitmark": poison_hitmark,
            "w1c_condition_before_cure": first_poison_state,
            "w1c_condition_after_cure": cure_witness,
        },
    });
    let final_png = super::nav_arrival_live_tests::write_capture(
        &run_dir,
        &stamp,
        "02-final",
        !outcome,
        final_report,
        &mailbox,
    );
    assert!(final_png, "save the real final scene PNG");
    assert!(
        outcome,
        "W2 {} evidence failed; inspect {}",
        case.name(),
        run_dir.display()
    );
}

#[test]
fn prayer_oracle_requires_a_post_arrival_off_and_stable_echo() {
    let destination = WorldTile {
        x: 2876,
        z: 3435,
        level: 0,
    };
    let click = |snapshot_tick: u32, value: i32| {
        json!({
            "kind": "guard", "op": "if-button", "component_id": 5623,
            "accepted": true, "dispatch": "sent",
            "tick": snapshot_tick - 4, "snapshot_tick": snapshot_tick,
            "snapshot": {"prayer_varps": [{"index": 97, "value": value}]},
        })
    };
    let at = |tick: u32, active: &[i32]| json!({"tick": tick, "tile": destination, "active_prayers": active});
    let actions = [click(9, 0), click(17, 1)];
    let mut samples = [at(17, &[97]), at(18, &[]), at(19, &[]), at(20, &[])];
    assert!(prayer_off_stable(&samples, &actions, destination));

    let too_early = [click(9, 0), click(16, 1)];
    assert!(!prayer_off_stable(&samples, &too_early, destination));
    samples[2] = at(19, &[97]);
    assert!(!prayer_off_stable(&samples, &actions, destination));
}

#[test]
fn poison_eat_oracle_requires_a_sent_bite_with_live_settlement_at_the_line() {
    let mut action = json!({
        "kind": "guard", "op": "eat", "item": "Lobster",
        "accepted": true, "dispatch": "sent",
        "tick": 34, "snapshot_tick": 38,
        "snapshot": {
            "stats": [{"index": HP_STAT, "effective": 2}],
            "inventory": [{"id": LOBSTER_ID, "count": 8}],
        },
    });
    let upkeep = [json!({
        "message": "walk-net upkeep generation=4 tick=38 hp=2 eat_floor=6 poison=6 owner=Script op=Eat { name: \"Lobster\" }",
    })];
    let mut after = json!({"tick": 40, "hp": 14, "lobsters": 7});
    let witness = |action: &Value, sample: &Value, upkeep: &[Value]| {
        eat_settled(
            std::slice::from_ref(action),
            std::slice::from_ref(sample),
            upkeep,
        )
        .is_some()
    };
    assert!(witness(&action, &after, &upkeep));
    assert!(!witness(&action, &after, &[]));
    after["lobsters"] = json!(8);
    assert!(!witness(&action, &after, &upkeep));
    after["lobsters"] = json!(7);
    after["hp"] = json!(2);
    assert!(!witness(&action, &after, &upkeep));
    after["hp"] = json!(14);
    after["tick"] = json!(38);
    assert!(!witness(&action, &after, &upkeep));
    after["tick"] = json!(40);
    action["dispatch"] = json!("blocked");
    assert!(!witness(&action, &after, &upkeep));
}

#[test]
#[ignore = "requires LIVE=1 and the local R289 engine"]
fn live_w2_fire_record_only() {
    if !api::test_support::game_data_available() {
        return;
    }
    run_live(Case::Fire);
}

#[test]
#[ignore = "requires LIVE=1 and the local R289 engine"]
fn live_w2_protect_crossing() {
    if !api::test_support::game_data_available() {
        return;
    }
    run_live(Case::Protect);
}

#[test]
#[ignore = "requires LIVE=1 and the local R289 engine"]
fn live_w2_poison_eat_and_cure() {
    if !api::test_support::game_data_available() {
        return;
    }
    run_live(Case::Poison);
}
