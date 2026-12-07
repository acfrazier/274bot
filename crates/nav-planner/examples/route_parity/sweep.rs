//! Whole-grid sweep support for the route parity example.
use super::{find_many_with, tile, FindOptions, NavWorld, WorldState};
use api_read::snapshot::WorldTile;
use nav_planner::zones::ZoneExempt;
use std::path::Path;

/// Whole-grid sweep origins: the Ape Atoll tiles, then mainland controls.
const SWEEP_ORIGINS: &[(&str, i32, i32)] = &[
    ("ape_landing", 2801, 2707),
    ("ape_dungeon", 2764, 9103),
    ("ape_village", 2805, 2761),
    ("cavern_east", 2801, 9169),
    ("cavern_temple", 2807, 9201),
    ("cavern_west", 2765, 9164),
    ("warehouse_west", 2749, 2768),
    ("lumbridge", 3222, 3218),
    ("falador", 2964, 3378),
    ("ardougne", 2662, 3305),
    ("brimhaven", 2772, 3178),
    ("catherby", 2808, 3441),
];

fn fnv_step(hash: &mut u64, value: i32) {
    for byte in value.to_le_bytes() {
        *hash ^= u64::from(byte);
        *hash = hash.wrapping_mul(0x100_0000_01b3);
    }
}

/// One sweep row: cost, ordered transport loc ids, and a hash over every walk
/// tile and transport (loc, takeoff, landing) in order.
fn sweep_row(route: &nav_planner::router::Route) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut locs = Vec::new();
    for leg in &route.legs {
        match leg {
            nav_planner::router::Leg::Walk { tiles } => {
                for tile in tiles {
                    for value in [tile.x, tile.z, tile.level] {
                        fnv_step(&mut hash, value);
                    }
                }
            }
            nav_planner::router::Leg::Transport { edge } => {
                locs.push(edge.loc_id.to_string());
                for value in [
                    -1,
                    edge.loc_id,
                    edge.at.x,
                    edge.at.z,
                    edge.at.level,
                    edge.to.x,
                    edge.to.z,
                    edge.to.level,
                ] {
                    fnv_step(&mut hash, value);
                }
            }
            nav_planner::router::Leg::Operate { action } => {
                locs.push(format!("operate:{}", action.loc_id));
                for value in [
                    -2,
                    action.loc_id,
                    action.at.x,
                    action.at.z,
                    action.at.level,
                    action.stand.x,
                    action.stand.z,
                    action.stand.level,
                    i32::from(action.option),
                ] {
                    fnv_step(&mut hash, value);
                }
            }
        }
    }
    format!("{}\t{}\t{hash:016x}", route.ticks, locs.join(">"))
}

fn sweep_targets(
    collision: &nav_planner::collision::WorldCollision,
    stride: usize,
) -> Vec<WorldTile> {
    let mut targets = Vec::new();
    for z in (collision.origin.z..collision.origin.z + collision.height as i32).step_by(stride) {
        for x in (collision.origin.x..collision.origin.x + collision.width as i32).step_by(stride) {
            let target = tile(x, z, 0);
            if collision.walkable(target) {
                targets.push(target);
            }
        }
    }
    targets
}

fn origin_selected(name: &str, only: Option<&String>) -> bool {
    match only {
        Some(list) => list.split(',').any(|item| item == name),
        None => true,
    }
}

fn sweep_origins(only: Option<&String>) -> Vec<(&'static str, i32, i32)> {
    SWEEP_ORIGINS
        .iter()
        .copied()
        .filter(|(name, _, _)| origin_selected(name, only))
        .collect()
}

fn sweep_origin_section(
    world: &NavWorld,
    state: &WorldState,
    targets: &[WorldTile],
    zones: ZoneExempt,
    origin: (&'static str, i32, i32),
) -> String {
    let (name, x, z) = origin;
    let search = find_many_with(
        &world.collision,
        &world.graph,
        tile(x, z, 0),
        targets,
        FindOptions {
            zones,
            ..FindOptions::default()
        },
        state,
    );
    let mut section = String::new();
    for (index, target) in targets.iter().enumerate() {
        let row = match search.route(index) {
            Ok(route) => sweep_row(&route),
            Err(error) => format!("{error:?}"),
        };
        section.push_str(&format!("{name}\t{},{}\t{row}\n", target.x, target.z));
    }
    section
}

fn sweep_spawn_handles<'scope, 'env>(
    scope: &'scope std::thread::Scope<'scope, 'env>,
    world: &'scope NavWorld,
    state: &'scope WorldState,
    targets: &'scope [WorldTile],
    zones: ZoneExempt,
    origins: &[(&'static str, i32, i32)],
) -> Vec<std::thread::ScopedJoinHandle<'scope, String>> {
    let mut handles = Vec::with_capacity(origins.len());
    for &origin in origins {
        handles
            .push(scope.spawn(move || sweep_origin_section(world, state, targets, zones, origin)));
    }
    handles
}

fn parse_stride(value: &str) -> Result<usize, String> {
    value.parse().map_err(|error| format!("stride: {error}"))
}

pub fn sweep(args: &[String]) -> Result<(), String> {
    let [pack, out, rest @ ..] = args else {
        return Err(
            "usage: route_parity --sweep PACK OUTPUT_TSV [STRIDE] [ZONES|ALLZONES] [ORIGIN,..]"
                .into(),
        );
    };
    let stride = match rest.first() {
        Some(value) => parse_stride(value)?,
        None => 3,
    };
    let zones = if rest.get(1).is_some_and(|value| value == "ALLZONES") {
        ZoneExempt::all()
    } else {
        ZoneExempt::NONE
    };
    let world = NavWorld::load_pack(Path::new(pack)).map_err(|error| format!("load: {error:?}"))?;
    let state = WorldState {
        map_members: true,
        stats: (0..21).map(|skill| (skill, 99)).collect(),
        ..WorldState::empty()
    };
    let targets = sweep_targets(&world.collision, stride);
    let origins = sweep_origins(rest.get(2));
    eprintln!("targets {} origins {}", targets.len(), origins.len());
    let sections: Vec<String> = std::thread::scope(|scope| {
        let handles = sweep_spawn_handles(scope, &world, &state, &targets, zones, &origins);
        let mut sections = Vec::with_capacity(handles.len());
        for handle in handles {
            sections.push(handle.join().expect("sweep origin"));
        }
        sections
    });
    std::fs::write(out, sections.concat()).map_err(|error| error.to_string())
}
