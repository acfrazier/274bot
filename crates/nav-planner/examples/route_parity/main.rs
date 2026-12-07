//! Deterministic full route witnesses for the retained 289 corpus.
//! This is not a timing benchmark. It records costs and complete leg sequences.
//! An optional GAME_DATA_JSON argument compares retained data with the embedded
//! candidate data without changing the account evidence cases.
//!
//! `route_parity --sweep PACK OUTPUT_TSV [STRIDE] [ALLZONES] [ORIGINS]` is the
//! whole-grid path comparison: for each origin it floods every walkable level-0
//! target on a stride and writes one row per target with the cost, the ordered
//! transport loc ids and a hash of the complete tile and transport sequence.
//! Run it on two packs with the same binary and diff the files, so a changed
//! path is visible even when its cost is equal.

#[path = "../router_timing/rich_state.rs"]
mod rich_state;
use rich_state::rich_state;
#[path = "../router_timing/live_state.rs"]
mod live_state;
use live_state::live_state;

mod cases;
mod obstacle_groups;
mod quest;
mod quest_groups;
mod sweep;
use sweep::sweep;

use api_read::snapshot::WorldTile;
use nav_planner::contract::PackId;
use nav_planner::router::{find_first_with, find_many_with, FindOptions};
use nav_planner::transport::StateVarId;
use nav_planner::world::NavWorld;
use nav_planner::world_state::{LocState, WorldState};
use nav_planner::zones::ZoneExempt;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

fn tile(x: i32, z: i32, level: i32) -> WorldTile {
    WorldTile { x, z, level }
}

fn synthetic_observed(base: &WorldState, pack: PackId, value: Option<u8>) -> WorldState {
    let observed = value
        .map(|value| vec![(StateVarId(0), value)])
        .unwrap_or_default()
        .into_boxed_slice();
    WorldState {
        loc_state: Some(Box::new(LocState { pack, observed })),
        ..base.clone()
    }
}

struct Case<'a> {
    name: &'a str,
    from: WorldTile,
    goals: &'a [WorldTile],
    options: FindOptions,
    state: &'a WorldState,
    account: &'a str,
}

fn base(case: &Case<'_>) -> Value {
    json!({
        "name": case.name,
        "source": format!("{:?}", case.from),
        "goals": case.goals.iter().map(|goal| format!("{goal:?}")).collect::<Vec<_>>(),
        "account": case.account,
        "policy": format!("{:?}", case.options),
    })
}

fn many(world: &NavWorld, case: Case<'_>) -> Value {
    let search = find_many_with(
        &world.collision,
        &world.graph,
        case.from,
        case.goals,
        case.options,
        case.state,
    );
    let mut row = base(&case);
    row["kind"] = json!("many");
    row["routes"] = json!((0..case.goals.len())
        .map(|index| format!("{:?}", search.route(index)))
        .collect::<Vec<_>>());
    row["settled"] = json!(search.settled());
    row["costs"] = json!((0..case.goals.len())
        .map(|index| search.route(index).ok().map(|route| route.ticks))
        .collect::<Vec<_>>());
    row
}

fn first(world: &NavWorld, case: Case<'_>) -> Value {
    let search = find_first_with(
        &world.collision,
        &world.graph,
        case.from,
        case.goals,
        case.options,
        case.state,
    );
    let mut row = base(&case);
    row["kind"] = json!("first");
    row["routes"] = json!([format!("{:?}", search.route())]);
    row["settled"] = json!(search.settled());
    row["costs"] = json!([search.route().ok().map(|route| route.ticks)]);
    row["proof"] = json!(format!("{:?}", search.proof()));
    row
}

fn observed_item_state() -> WorldState {
    let mut state = WorldState::empty();
    state.map_members = true;
    state.inventory_ready = true;
    state.equipment_ready = true;
    state
}

struct Corpus {
    world: NavWorld,
    data: Arc<api_read::game_data::SelectedGameData>,
    banks: Vec<WorldTile>,
    radius: Vec<WorldTile>,
    empty: WorldState,
    members: WorldState,
    rich: WorldState,
    low: WorldState,
    live: WorldState,
    unknown_items: WorldState,
    observed_empty: WorldState,
    carried_axe: WorldState,
    worn_axe: WorldState,
    entrana_approach: [WorldTile; 1],
    port_sarim: [WorldTile; 1],
    legacy: FindOptions,
    rat_closed: WorldState,
    rat_open: WorldState,
    rat_unknown: WorldState,
}

impl Corpus {
    fn load(args: &[String]) -> Result<Self, String> {
        let world =
            NavWorld::load_pack(Path::new(&args[0])).map_err(|error| format!("load: {error:?}"))?;
        let data = load_game_data(args)?;
        world
            .bind_named_bank_facts(&data)
            .map_err(|error| format!("banks: {error:?}"))?;
        let banks = bank_tiles(&world)?;
        let radius = radius_tiles(&world);
        let empty = WorldState::empty();
        let members = WorldState {
            map_members: true,
            ..WorldState::empty()
        };
        let rich = rich_account(&data)?;
        let mut low = rich.clone();
        low.combat_level = Some(3);
        let live = live_state();
        let axes = axe_states(&data)?;
        let mut unknown_items = WorldState::empty();
        unknown_items.map_members = true;
        let entrana_approach = [tile(2818, 3352, 0)];
        let port_sarim = [tile(3092, 3242, 0)];
        let legacy = FindOptions {
            zones: ZoneExempt::all(),
            ..FindOptions::default()
        };
        let rats = rat_states(&world, &rich)?;
        Ok(Self {
            world,
            data,
            banks,
            radius,
            empty,
            members,
            rich,
            low,
            live,
            unknown_items,
            observed_empty: axes.0,
            carried_axe: axes.1,
            worn_axe: axes.2,
            entrana_approach,
            port_sarim,
            legacy,
            rat_closed: rats.0,
            rat_open: rats.1,
            rat_unknown: rats.2,
        })
    }
}

fn radius_tiles(world: &NavWorld) -> Vec<WorldTile> {
    let center = tile(2553, 3406, 0);
    let mut radius = Vec::new();
    for x in center.x - 10..=center.x + 10 {
        for z in center.z - 10..=center.z + 10 {
            let goal = tile(x, z, 0);
            if world.collision.standable(goal) {
                radius.push(goal);
            }
        }
    }
    radius
}

fn rich_account(data: &api_read::game_data::SelectedGameData) -> Result<WorldState, String> {
    let mut rich = rich_state();
    let rich_colours: Vec<_> = data
        .quest_identity()
        .ok_or("quest facts unavailable")?
        .rows
        .iter()
        .filter(|row| rich.quests.contains(row.display.as_str()))
        .map(|row| {
            (
                row.id.as_str(),
                nav_planner::world_state::QUEST_COMPLETE_COLOUR,
            )
        })
        .collect();
    rich.quest_evidence =
        quest::quest_state_with_colours(data, &[], &rich_colours, false)?.quest_evidence;
    Ok(rich)
}

fn load_game_data(args: &[String]) -> Result<Arc<api_read::game_data::SelectedGameData>, String> {
    let revision = client_data::io::ClientRevision::R289;
    if let Some(path) = args.get(2) {
        let bytes = std::fs::read(path).map_err(|error| format!("read game data: {error}"))?;
        api_read::game_data::decode_game_data(&bytes, revision, Path::new(path))
    } else {
        api_read::game_data::for_revision(revision)
    }
    .map_err(|error| format!("game data: {error}"))
}

fn bank_tiles(world: &NavWorld) -> Result<Vec<WorldTile>, String> {
    let banks: Vec<_> = world
        .named_bank_facts()
        .ok_or("missing banks")?
        .banks()
        .iter()
        .filter(|bank| bank.routable)
        .map(|bank| bank.tile)
        .collect();
    if banks.is_empty() {
        return Err("empty bank corpus".into());
    }
    Ok(banks)
}

fn axe_states(
    data: &api_read::game_data::SelectedGameData,
) -> Result<(WorldState, WorldState, WorldState), String> {
    let bronze_axe_id = data
        .item_by_alias("bronze_axe")
        .ok_or("missing bronze axe game-data item")?
        .id;
    let observed_empty = observed_item_state();
    let mut carried_axe = observed_item_state();
    carried_axe.inv.insert(bronze_axe_id, 1);
    let mut worn_axe = observed_item_state();
    worn_axe.worn.insert(bronze_axe_id);
    Ok((observed_empty, carried_axe, worn_axe))
}

fn rat_states(
    world: &NavWorld,
    rich: &WorldState,
) -> Result<(WorldState, WorldState, WorldState), String> {
    let rat_pack = nav_planner::producer::identity(world)
        .map_err(|error| format!("identity: {error:?}"))?
        .pack();
    let rat_closed = synthetic_observed(rich, rat_pack, Some(0));
    let rat_open = synthetic_observed(rich, rat_pack, Some(1));
    let rat_unknown = synthetic_observed(rich, rat_pack, None);
    Ok((rat_closed, rat_open, rat_unknown))
}

fn main() -> Result<(), String> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|value| value == "--sweep") {
        return sweep(&args[1..]);
    }
    if !(2..=3).contains(&args.len()) {
        return Err("usage: route_parity PACK OUTPUT_JSON [GAME_DATA_JSON]".into());
    }
    let mut corpus = Corpus::load(&args)?;
    let cases = cases::build(&mut corpus)?;
    let mut transports: Vec<_> = corpus
        .world
        .graph
        .edges()
        .map(|edge| edge.to_owned())
        .map(|edge| format!("{edge:?}"))
        .collect();
    transports.sort_unstable();
    let result = json!({
        "schema": "274bot-route-parity-v1",
        "revision": 289,
        "cases": cases,
        "transports": transports,
    });
    std::fs::write(
        &args[1],
        serde_json::to_vec_pretty(&result).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())
}
