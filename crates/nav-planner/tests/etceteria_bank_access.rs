//! Regression tests for Etceteria island counter-enclosed NPC banker access (#7):
//! `scripts/areas/area_miscellania/scripts/misc_banker.rs2:25-30` (`p_aprange(2)`)
//! and `maps/m40_60.jm2:6333-6436,7467` (`misc_banker` 1360 behind `banktable` 590).

use std::path::PathBuf;

use api_read::named_banks::{BankDefinition, BankOperation, BankPlacement, BankPlacementKind};
use api_read::snapshot::WorldTile;
use nav_planner::bank_fetch::{
    bank_access_tiles, is_bank_access, nearest_bank_access, plan_bank_fetch, BankFetchRequest,
    BankStep,
};
use nav_planner::collision::{
    pack_walk, WorldCollision, LEVELS, SQ_BLOCKED, WALL_EAST, WALL_SOUTH, WALL_WEST,
};
use nav_planner::named_banks::resolve_in_world;
use nav_planner::pack::{BankAccess, BankStand};
use nav_planner::router::{find_with, FindOptions, MissingReq, SearchEnv};
use nav_planner::transport::TransportGraph;
use nav_planner::world::NavWorld;
use nav_planner::WorldState;

const COUNTER_CATALOG: &[BankDefinition] = &[BankDefinition {
    name: "Counter NPC bank",
    tile: WorldTile {
        x: 105,
        z: 105,
        level: 0,
    },
    approach: None,
    skill: None,
    quest: None,
    setting: None,
    object: None,
    open_first: None,
    npc: Some(BankOperation {
        name: "Banker",
        op: "Bank",
    }),
    choose: None,
}];

const REAL_ETCETERIA_CATALOG: &[BankDefinition] = &[BankDefinition {
    name: "Etceteria",
    tile: WorldTile {
        x: 2621,
        z: 3895,
        level: 0,
    },
    approach: None,
    skill: None,
    quest: None,
    setting: None,
    object: None,
    open_first: None,
    npc: Some(BankOperation {
        name: "Banker",
        op: "Bank",
    }),
    choose: None,
}];

fn tile(x: i32, z: i32) -> WorldTile {
    WorldTile { x, z, level: 0 }
}

fn npc_stand(at: WorldTile) -> BankStand {
    BankStand {
        name: "Banker".into(),
        tile: at,
        access: BankAccess::Npc {
            name: "Banker".into(),
            op: 3,
            choose: None,
        },
    }
}

fn booth_stand(at: WorldTile) -> BankStand {
    BankStand {
        name: "Bank booth".into(),
        tile: at,
        access: BankAccess::Booth { op: 2 },
    }
}

fn build_collision(
    origin: WorldTile,
    width: usize,
    height: usize,
    cells: &[(i32, i32, u32)],
) -> WorldCollision {
    let mut flags = vec![0u32; LEVELS * width * height];
    for &(x, z, flag) in cells {
        let lx = (x - origin.x) as usize;
        let lz = (z - origin.z) as usize;
        flags[lz * width + lx] |= flag;
    }
    let (walk, blocked) = pack_walk(&flags);
    WorldCollision {
        origin,
        width,
        height,
        walk,
        blocked,
        flags: None,
    }
}

fn etceteria_fixture(extra: &[(i32, i32, u32)]) -> WorldCollision {
    let mut cells = vec![
        (104, 104, SQ_BLOCKED),
        (104, 105, SQ_BLOCKED),
        (104, 106, SQ_BLOCKED),
        (105, 106, SQ_BLOCKED),
        (105, 107, SQ_BLOCKED | WALL_SOUTH),
        (105, 104, SQ_BLOCKED),
        (105, 103, SQ_BLOCKED),
        (106, 104, WALL_WEST),
        (106, 105, WALL_WEST),
        (106, 106, WALL_WEST),
    ];
    cells.extend_from_slice(extra);
    build_collision(tile(100, 100), 12, 12, &cells)
}

fn load_real_289_pack() -> Option<NavWorld> {
    let path = std::env::var_os("BOT_NAV_PACK").or_else(|| std::env::var_os("NAV_PACK"))?;
    if path.is_empty() {
        return None;
    }
    Some(NavWorld::load_pack(&PathBuf::from(path)).expect("load 289 navpack"))
}

#[test]
fn enclosed_counter_npc_bank_admits_only_unobstructed_two_tile_in_line_stand() {
    let collision = etceteria_fixture(&[]);
    let stand = npc_stand(tile(105, 105));
    let access: Vec<_> = bank_access_tiles(&collision, &stand).collect();
    assert_eq!(access, vec![tile(103, 105)]);
    assert!(is_bank_access(&collision, &stand, tile(103, 105)));
    assert!(!is_bank_access(&collision, &stand, tile(104, 106)));
    assert!(!is_bank_access(&collision, &stand, tile(107, 105)));
    assert_eq!(
        nearest_bank_access(&collision, std::slice::from_ref(&stand), tile(101, 105)),
        Some(tile(103, 105))
    );

    let graph = TransportGraph::default();
    let state = WorldState::empty();
    let fetch = plan_bank_fetch(
        BankFetchRequest {
            missing: &[MissingReq::Carry { id: 995, count: 50 }],
            bank: &[(995, 200)],
            stands: std::slice::from_ref(&stand),
            from: tile(101, 105),
            options: FindOptions::default(),
        },
        SearchEnv {
            collision: &collision,
            graph: &graph,
            state: &state,
            avoid: &[],
        },
    )
    .expect("plan fetch across 2-tile counter");
    assert_eq!(
        fetch.steps,
        vec![
            BankStep::Walk {
                x: 103,
                z: 105,
                level: 0
            },
            BankStep::Open,
            BankStep::WithdrawX { id: 995 },
            BankStep::WithdrawXAmount { id: 995, count: 50 },
            BankStep::Close,
        ]
    );
}

#[test]
fn booth_and_open_floor_npc_stands_keep_distance_one_reach() {
    let enclosed = etceteria_fixture(&[]);
    let booth = booth_stand(tile(105, 105));
    assert_eq!(bank_access_tiles(&enclosed, &booth).count(), 0);

    let open_east = build_collision(
        tile(100, 100),
        12,
        12,
        &[
            (104, 105, SQ_BLOCKED),
            (105, 106, SQ_BLOCKED),
            (105, 104, SQ_BLOCKED),
        ],
    );
    let teller = npc_stand(tile(105, 105));
    let access: Vec<_> = bank_access_tiles(&open_east, &teller).collect();
    assert_eq!(access, vec![tile(106, 105)]);
}

#[test]
fn counter_wall_between_counter_and_lobby_blocks_two_tile_npc_access() {
    let walled_lobby = etceteria_fixture(&[(103, 105, WALL_EAST)]);
    let stand = npc_stand(tile(105, 105));
    assert_eq!(bank_access_tiles(&walled_lobby, &stand).count(), 0);
}

#[test]
fn resolve_in_world_picks_two_tile_in_line_stand_for_counter_enclosed_npc_bank() {
    let collision = etceteria_fixture(&[(106, 104, SQ_BLOCKED), (106, 106, SQ_BLOCKED)]);
    let placements = [BankPlacement {
        name: "Counter NPC bank".into(),
        kind: BankPlacementKind::Npc,
        id: 1360,
        x: 105,
        z: 105,
        level: 0,
        width: 1,
        length: 1,
    }];
    let facts = resolve_in_world(COUNTER_CATALOG, &placements, &collision);
    let bank = &facts.banks()[0];
    assert!(bank.routable);
    assert_eq!(bank.tile, tile(103, 105));
}

#[test]
fn real_289_pack_etceteria_banker_plans_two_tile_counter_fetch() {
    let Some(world) = load_real_289_pack() else {
        return;
    };
    let etceteria_tile = WorldTile {
        x: 2621,
        z: 3895,
        level: 0,
    };
    let stand = world
        .banks()
        .iter()
        .find(|s| s.tile == etceteria_tile)
        .expect("packed Etceteria misc_banker stand at (2621, 3895, 0)");
    let expected_access = WorldTile {
        x: 2619,
        z: 3895,
        level: 0,
    };
    let access: Vec<_> = bank_access_tiles(&world.collision, stand).collect();
    assert_eq!(access, vec![expected_access]);

    let real_etceteria_placements = [BankPlacement {
        name: "Etceteria".into(),
        kind: BankPlacementKind::Npc,
        id: 1360,
        x: etceteria_tile.x,
        z: etceteria_tile.z,
        level: etceteria_tile.level,
        width: 1,
        length: 1,
    }];
    let resolved = resolve_in_world(
        REAL_ETCETERIA_CATALOG,
        &real_etceteria_placements,
        &world.collision,
    );
    assert!(resolved.banks()[0].routable);
    assert_eq!(
        resolved.banks()[0].tile,
        WorldTile {
            x: 2620,
            z: 3896,
            level: 0,
        },
        "Adjacent named-bank resolution stays inside the Etceteria lobby and rejects outdoor east-wall diagonals"
    );

    for packed in world.banks() {
        let count = bank_access_tiles(&world.collision, packed).count();
        assert!(
            count <= 4,
            "stand {:?} exceeded 4-tile cursor cap: {count}",
            packed.tile
        );
    }
    for shilo in [
        WorldTile {
            x: 2851,
            z: 2954,
            level: 0,
        },
        WorldTile {
            x: 2853,
            z: 2955,
            level: 0,
        },
    ] {
        let shilo_stand = world
            .banks()
            .iter()
            .find(|s| s.tile == shilo)
            .expect("packed Shilo banker");
        for candidate in bank_access_tiles(&world.collision, shilo_stand) {
            let cheb = (candidate.x - shilo.x)
                .abs()
                .max((candidate.z - shilo.z).abs());
            assert_eq!(
                cheb, 1,
                "Shilo opnpc3 banker must stay Chebyshev 1: {candidate:?}"
            );
        }
    }

    let from = WorldTile {
        x: 2615,
        z: 3895,
        level: 0,
    };
    let state = WorldState::empty();
    let fetch = plan_bank_fetch(
        BankFetchRequest {
            missing: &[MissingReq::Carry {
                id: 995,
                count: 100,
            }],
            bank: &[(995, 100)],
            stands: world.banks(),
            from,
            options: FindOptions::default(),
        },
        SearchEnv {
            collision: &world.collision,
            graph: &world.graph,
            state: &state,
            avoid: &[],
        },
    )
    .expect("Etceteria island banker supplies bank fetch across 2-tile counter");
    assert_eq!(
        fetch.steps.first(),
        Some(&BankStep::Walk {
            x: expected_access.x,
            z: expected_access.z,
            level: expected_access.level,
        })
    );
    let route = find_with(
        &world.collision,
        &world.graph,
        from,
        expected_access,
        FindOptions::default(),
        &state,
    )
    .expect("Etceteria customer stand is reachable through the bank door");
    assert_eq!(route.dest, expected_access);
}
