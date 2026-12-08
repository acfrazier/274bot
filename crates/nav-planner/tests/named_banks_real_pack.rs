//! Regression tests for `named_banks::resolve_in_world`:
//! - Rejects wall-separated stands and sealed behind-the-counter teller
//!   enclosures when the catalog anchor sits inside a bank booth footprint.
//! - Verifies all 21 catalog banks resolve to open, standable player-side tiles
//!   on a real 289 navpack.

use std::collections::{HashSet, VecDeque};

use api_read::named_banks::{
    bank_catalog, BankDefinition, BankOperation, BankPlacement, BankPlacementFacts,
    BankPlacementKind,
};
use api_read::snapshot::WorldTile;
use nav_planner::collision::{
    pack_walk, WorldCollision, LEVELS, SQ_BLOCKED, WALL_NORTH, WALL_SOUTH,
};
use nav_planner::movement::step_ok;
use nav_planner::named_banks::resolve_in_world;
use nav_planner::world::NavWorld;

const PACK_ENV: &str = "NAV_PACK";

fn tile(x: i32, z: i32) -> WorldTile {
    WorldTile { x, z, level: 0 }
}

fn reachable_area(collision: &WorldCollision, start: WorldTile, cap: usize) -> usize {
    if !collision.standable(start) {
        return 0;
    }
    let mut seen = HashSet::with_capacity(cap);
    let mut queue = VecDeque::with_capacity(cap);
    seen.insert(start);
    queue.push_back(start);
    while let Some(cur) = queue.pop_front() {
        if seen.len() >= cap {
            break;
        }
        for d in [(0, 1), (1, 0), (0, -1), (-1, 0)] {
            let next = WorldTile {
                x: cur.x + d.0,
                z: cur.z + d.1,
                level: cur.level,
            };
            if !seen.contains(&next) && step_ok(collision, cur, d) && collision.standable(next) {
                seen.insert(next);
                if seen.len() >= cap {
                    break;
                }
                queue.push_back(next);
            }
        }
    }
    seen.len()
}

/// A booth row separating a sealed 3x2 teller enclosure (south, lower z) from
/// an open lobby (north, higher z). Without reachability ranking, tie-breaking
/// on `(dist_sq, x, z)` picked the smaller-z sealed teller tile.
#[test]
fn resolve_in_world_prefers_open_lobby_over_sealed_teller_enclosure() {
    const TEST_CATALOG: &[BankDefinition] = &[BankDefinition {
        name: "Test bank",
        tile: WorldTile {
            x: 3005,
            z: 3005,
            level: 0,
        },
        approach: None,
        skill: None,
        quest: None,
        setting: None,
        object: Some(BankOperation {
            name: "Bank booth",
            op: "Use-quickly",
        }),
        open_first: None,
        npc: None,
        choose: None,
    }];

    let origin = tile(2999, 2999);
    let width = 18usize;
    let height = 18usize;
    let mut flags = vec![0u32; LEVELS * width * height];
    let mut set_flag = |x: i32, z: i32, flag: u32| {
        let lx = (x - origin.x) as usize;
        let lz = (z - origin.z) as usize;
        flags[lz * width + lx] = flag;
    };

    for x in 2999..=3016 {
        for z in 2999..=3016 {
            let border = x == 2999 || x == 3016 || z == 2999 || z == 3016;
            if border {
                set_flag(x, z, SQ_BLOCKED);
            }
        }
    }
    for x in 3003..=3007 {
        set_flag(x, 3005, SQ_BLOCKED);
        set_flag(x, 3002, SQ_BLOCKED);
    }
    for z in 3002..=3005 {
        set_flag(3003, z, SQ_BLOCKED);
        set_flag(3007, z, SQ_BLOCKED);
    }
    set_flag(3005, 3005, SQ_BLOCKED | WALL_NORTH);
    set_flag(3005, 3006, WALL_SOUTH);

    let (walk, blocked) = pack_walk(&flags);
    let collision = WorldCollision {
        origin,
        width,
        height,
        walk,
        blocked,
        flags: None,
    };

    let placements = [
        BankPlacement {
            name: "Test bank".into(),
            kind: BankPlacementKind::Object,
            id: 2213,
            x: 3004,
            z: 3005,
            level: 0,
            width: 1,
            length: 1,
        },
        BankPlacement {
            name: "Test bank".into(),
            kind: BankPlacementKind::Object,
            id: 2213,
            x: 3005,
            z: 3005,
            level: 0,
            width: 1,
            length: 1,
        },
        BankPlacement {
            name: "Test bank".into(),
            kind: BankPlacementKind::Object,
            id: 2213,
            x: 3006,
            z: 3005,
            level: 0,
            width: 1,
            length: 1,
        },
    ];

    let facts = resolve_in_world(TEST_CATALOG, &placements, &collision);
    let bank = facts
        .banks()
        .iter()
        .find(|bank| bank.name == "Test bank")
        .expect("resolved bank");
    assert!(bank.routable);
    assert_eq!(
        bank.tile,
        tile(3004, 3006),
        "must reject both behind-counter (z=3004) and wall-separated (3005,3006)"
    );
}

#[test]
#[ignore = "requires NAV_PACK pointing to a real 289 pack; absence fails"]
fn all_real_289_named_banks_resolve_to_open_player_side_stands() {
    let path = std::env::var_os(PACK_ENV)
        .unwrap_or_else(|| panic!("{PACK_ENV} must name the real 289 pack"));
    let world = NavWorld::load_pack(std::path::Path::new(&path)).expect("decode real 289 pack");
    let data_path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../api/data/game-data/289.json");
    let raw = std::fs::read_to_string(&data_path)
        .unwrap_or_else(|err| panic!("read {}: {err}", data_path.display()));
    let value: serde_json::Value = serde_json::from_str(&raw).expect("parse 289.json");
    let placements: BankPlacementFacts =
        serde_json::from_value(value["bank_placements"].clone()).expect("bank_placements");
    let catalog = bank_catalog().expect("load bank catalog");
    let facts = resolve_in_world(catalog, &placements.rows, &world.collision);

    assert_eq!(facts.banks().len(), catalog.len());
    for bank in facts.banks() {
        let area = reachable_area(&world.collision, bank.tile, 64);
        eprintln!(
            "  {:<24} routable={:<5} stand=({},{},{}) area={}",
            bank.name, bank.routable, bank.tile.x, bank.tile.z, bank.tile.level, area
        );
        if bank.routable {
            assert!(
                world.collision.standable(bank.tile),
                "{} resolved to non-standable {:?}",
                bank.name,
                bank.tile
            );
            assert!(
                area >= 32,
                "{} resolved to confined/behind-counter tile {:?} (reachable area {})",
                bank.name,
                bank.tile,
                area
            );
        }
    }
}
