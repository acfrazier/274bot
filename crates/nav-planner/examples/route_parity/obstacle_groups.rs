//! Obstacle case groups for the route parity corpus. Rows record what the
//! search reported for each operable obstacle; the correctness invariants
//! live in the nav-planner test lane.
use super::cases::QuestAccounts;
use super::{first, quest, tile, Case, Corpus};
use api_read::snapshot::WorldTile;
use nav_planner::router::FindOptions;
use nav_planner::world::NavWorld;
use nav_planner::world_state::WorldState;
use serde_json::{json, Value};

/// One obstacle row's inputs; grouped so the row builder stays under the
/// positional-argument limit.
struct ObstacleRow<'a> {
    name: String,
    id: i32,
    from: WorldTile,
    to: WorldTile,
    state: &'a WorldState,
    account: &'a str,
    options: FindOptions,
}

fn obstacle_row(world: &NavWorld, cases: &mut Vec<Value>, row: ObstacleRow<'_>) {
    let mut built = first(
        world,
        Case {
            name: &row.name,
            from: row.from,
            goals: &[row.to],
            options: row.options,
            state: row.state,
            account: row.account,
        },
    );
    built["crossing_edges"] = json!(world
        .graph
        .edges()
        .map(|edge| edge.to_owned())
        .filter(|edge| {
            edge.loc_id == row.id && edge.takeoff == Some(row.from) && edge.to == row.to
        })
        .map(|edge| json!({"edge": format!("{edge:?}"), "allowed": row.state.allows(&edge)}))
        .collect::<Vec<_>>());
    cases.push(built);
}

fn obstacle_stile_cases(corpus: &Corpus, accounts: &QuestAccounts, cases: &mut Vec<Value>) {
    for (direction, from, to) in [
        ("north", tile(2817, 3561, 0), tile(2817, 3564, 0)),
        ("south", tile(2817, 3564, 0), tile(2817, 3561, 0)),
    ] {
        obstacle_row(
            &corpus.world,
            cases,
            ObstacleRow {
                name: format!("obstacle_stile_{direction}"),
                id: 3730,
                from,
                to,
                state: &accounts.observed,
                account: "unresolved",
                options: corpus.legacy,
            },
        );
    }
}

fn lower_obstacle_state(
    corpus: &Corpus,
    accounts: &QuestAccounts,
    account: &str,
    progress: i32,
    agility: i32,
    worn: bool,
) -> Result<WorldState, String> {
    let mut state = if progress < 0 {
        accounts.observed.clone()
    } else if account == "complete_colour" {
        quest::quest_state(&corpus.data, &[])?
    } else {
        quest::quest_state(&corpus.data, &[("troll", "troll_quest", progress)])?
    };
    state.stats.insert(16, agility);
    state.inv.insert(3105, 1);
    if worn {
        state.worn.insert(3105);
    }
    Ok(state)
}

fn obstacle_lower_cases(
    corpus: &Corpus,
    accounts: &QuestAccounts,
    cases: &mut Vec<Value>,
) -> Result<(), String> {
    for x in [2856, 2857] {
        for (direction, from, to) in [
            ("north", tile(x, 3611, 0), tile(x, 3613, 0)),
            ("south", tile(x, 3613, 0), tile(x, 3611, 0)),
        ] {
            for (account, progress, agility, worn) in [
                ("ready", 10, 15, true),
                ("stage50", 50, 15, true),
                ("complete_colour", 50, 15, true),
                ("stage9", 9, 15, true),
                ("agility14", 10, 14, true),
                ("carried_boots", 10, 15, false),
                ("unresolved", -1, 15, true),
            ] {
                let state =
                    lower_obstacle_state(corpus, accounts, account, progress, agility, worn)?;
                obstacle_row(
                    &corpus.world,
                    cases,
                    ObstacleRow {
                        name: format!("obstacle_lower_{x}_{direction}_{account}"),
                        id: 3748,
                        from,
                        to,
                        state: &state,
                        account,
                        options: corpus.legacy,
                    },
                );
            }
        }
    }
    Ok(())
}

fn obstacle_upper_cases(corpus: &Corpus, accounts: &QuestAccounts, cases: &mut Vec<Value>) {
    for (west, east, top_west, zs) in [
        (2858, 2861, true, [3626, 3627]),
        (2877, 2880, false, [3622, 3623]),
    ] {
        for z in zs {
            for (direction, id, from, to) in [
                (
                    "east",
                    if top_west { 3790 } else { 3791 },
                    tile(west, z, 0),
                    tile(east, z, 0),
                ),
                (
                    "west",
                    if top_west { 3791 } else { 3790 },
                    tile(east, z, 0),
                    tile(west, z, 0),
                ),
            ] {
                for agility in [14, 15] {
                    let mut state = accounts.observed.clone();
                    state.stats.insert(16, agility);
                    obstacle_row(
                        &corpus.world,
                        cases,
                        ObstacleRow {
                            name: format!("obstacle_upper_{west}_{z}_{direction}_agility{agility}"),
                            id,
                            from,
                            to,
                            state: &state,
                            account: "skill_only",
                            options: corpus.legacy,
                        },
                    );
                }
            }
        }
    }
}

fn obstacle_wall_cases(
    corpus: &Corpus,
    accounts: &QuestAccounts,
    cases: &mut Vec<Value>,
) -> Result<(), String> {
    for (id, from, to) in [
        (2049, tile(2556, 3299, 0), tile(2559, 3299, 0)),
        (2048, tile(2556, 3300, 0), tile(2559, 3300, 0)),
        (2048, tile(2559, 3299, 0), tile(2556, 3299, 0)),
        (2049, tile(2559, 3300, 0), tile(2556, 3300, 0)),
    ] {
        for (account, stage) in [
            ("stage15", 15),
            ("stage16", 16),
            ("stage17", 17),
            ("unresolved", -1),
        ] {
            let state = if stage < 0 {
                accounts.observed.clone()
            } else {
                quest::quest_state(&corpus.data, &[("biohazard", "biohazard", stage)])?
            };
            obstacle_row(
                &corpus.world,
                cases,
                ObstacleRow {
                    name: format!("obstacle_wall_{}_{}_{account}", from.x, from.z),
                    id,
                    from,
                    to,
                    state: &state,
                    account,
                    options: corpus.legacy,
                },
            );
        }
    }
    Ok(())
}

fn obstacle_window_tower_cases(
    corpus: &Corpus,
    accounts: &QuestAccounts,
    cases: &mut Vec<Value>,
) -> Result<(), String> {
    for agility in [17, 18] {
        let mut state = accounts.observed.clone();
        state.stats.insert(16, agility);
        obstacle_row(
            &corpus.world,
            cases,
            ObstacleRow {
                name: format!("obstacle_window_agility{agility}"),
                id: 2299,
                from: tile(2548, 3119, 0),
                to: tile(2548, 3117, 1),
                state: &state,
                account: "skill_only",
                options: corpus.legacy,
            },
        );
    }
    for (account, stage) in [("stage12", 12), ("stage13", 13), ("unresolved", -1)] {
        let state = if stage < 0 {
            accounts.observed.clone()
        } else {
            quest::quest_state(&corpus.data, &[("itwatchtower", "itwatchtower", stage)])?
        };
        obstacle_row(
            &corpus.world,
            cases,
            ObstacleRow {
                name: format!("obstacle_tower_ladder_{account}"),
                id: 2796,
                from: tile(2549, 3112, 1),
                to: tile(2549, 3112, 2),
                state: &state,
                account,
                options: corpus.legacy,
            },
        );
    }
    Ok(())
}

fn obstacle_cellar_cases(corpus: &Corpus, accounts: &QuestAccounts, cases: &mut Vec<Value>) {
    for (id, z) in [(2866, 9873), (2865, 9874)] {
        for (direction, from, to) in [
            ("east", tile(2902, z, 0), tile(2903, z, 0)),
            ("west", tile(2903, z, 0), tile(2902, z, 0)),
        ] {
            for (account, worn) in [("worn_gloves", true), ("carried_gloves", false)] {
                let mut state = accounts.observed.clone();
                state.inv.insert(1059, 1);
                if worn {
                    state.worn.insert(1059);
                }
                obstacle_row(
                    &corpus.world,
                    cases,
                    ObstacleRow {
                        name: format!("obstacle_cellar_{z}_{direction}_{account}"),
                        id,
                        from,
                        to,
                        state: &state,
                        account,
                        options: corpus.legacy,
                    },
                );
            }
        }
    }
}

fn obstacle_strict_cases(corpus: &Corpus, cases: &mut Vec<Value>) -> Result<(), String> {
    let mut troll = quest::quest_state(&corpus.data, &[("troll", "troll_quest", 10)])?;
    troll.stats.insert(16, 15);
    troll.worn.insert(3105);
    troll.combat_level = Some(3);
    troll.quests.insert("Death Plateau".into());
    obstacle_row(
        &corpus.world,
        cases,
        ObstacleRow {
            name: "obstacle_troll_hut_to_arena_strict".into(),
            id: 0,
            from: tile(2820, 3555, 0),
            to: tile(2896, 3618, 0),
            state: &troll,
            account: "stage10_boots_agility15_combat3",
            options: FindOptions::default(),
        },
    );
    let mut tower = quest::quest_state(&corpus.data, &[("itwatchtower", "itwatchtower", 12)])?;
    tower.stats.insert(16, 18);
    tower.combat_level = Some(3);
    obstacle_row(
        &corpus.world,
        cases,
        ObstacleRow {
            name: "obstacle_tower_street_to_wizard_strict".into(),
            id: 0,
            from: tile(2612, 3093, 0),
            to: tile(2544, 3112, 2),
            state: &tower,
            account: "stage12_agility18_combat3",
            options: FindOptions::default(),
        },
    );
    Ok(())
}

/// Reused locs and additional operable stands follow the same handlers.
/// Keep these input rows on both packs, even when the baseline has no edge.
const REUSED_OBSTACLE_ROWS: [(i32, WorldTile, WorldTile); 19] = [
    (
        3730,
        WorldTile {
            x: 2816,
            z: 3563,
            level: 0,
        },
        WorldTile {
            x: 2817,
            z: 3561,
            level: 0,
        },
    ),
    (
        3730,
        WorldTile {
            x: 2816,
            z: 3562,
            level: 0,
        },
        WorldTile {
            x: 2817,
            z: 3564,
            level: 0,
        },
    ),
    (
        3730,
        WorldTile {
            x: 2818,
            z: 3562,
            level: 0,
        },
        WorldTile {
            x: 2817,
            z: 3564,
            level: 0,
        },
    ),
    (
        3748,
        WorldTile {
            x: 2822,
            z: 3635,
            level: 0,
        },
        WorldTile {
            x: 2820,
            z: 3635,
            level: 0,
        },
    ),
    (
        3748,
        WorldTile {
            x: 2820,
            z: 3635,
            level: 0,
        },
        WorldTile {
            x: 2822,
            z: 3635,
            level: 0,
        },
    ),
    (
        3748,
        WorldTile {
            x: 2833,
            z: 3629,
            level: 0,
        },
        WorldTile {
            x: 2833,
            z: 3627,
            level: 0,
        },
    ),
    (
        3748,
        WorldTile {
            x: 2833,
            z: 3627,
            level: 0,
        },
        WorldTile {
            x: 2833,
            z: 3629,
            level: 0,
        },
    ),
    (
        3748,
        WorldTile {
            x: 2834,
            z: 3629,
            level: 0,
        },
        WorldTile {
            x: 2834,
            z: 3627,
            level: 0,
        },
    ),
    (
        3748,
        WorldTile {
            x: 2834,
            z: 3627,
            level: 0,
        },
        WorldTile {
            x: 2834,
            z: 3629,
            level: 0,
        },
    ),
    (
        3748,
        WorldTile {
            x: 2911,
            z: 3686,
            level: 0,
        },
        WorldTile {
            x: 2909,
            z: 3686,
            level: 0,
        },
    ),
    (
        3748,
        WorldTile {
            x: 2909,
            z: 3686,
            level: 0,
        },
        WorldTile {
            x: 2911,
            z: 3686,
            level: 0,
        },
    ),
    (
        3748,
        WorldTile {
            x: 2911,
            z: 3687,
            level: 0,
        },
        WorldTile {
            x: 2909,
            z: 3687,
            level: 0,
        },
    ),
    (
        3748,
        WorldTile {
            x: 2909,
            z: 3687,
            level: 0,
        },
        WorldTile {
            x: 2911,
            z: 3687,
            level: 0,
        },
    ),
    (
        2299,
        WorldTile {
            x: 2932,
            z: 4719,
            level: 0,
        },
        WorldTile {
            x: 2548,
            z: 3117,
            level: 1,
        },
    ),
    (
        2796,
        WorldTile {
            x: 2548,
            z: 3111,
            level: 1,
        },
        WorldTile {
            x: 2549,
            z: 3112,
            level: 2,
        },
    ),
    (
        2796,
        WorldTile {
            x: 2550,
            z: 3111,
            level: 1,
        },
        WorldTile {
            x: 2549,
            z: 3112,
            level: 2,
        },
    ),
    (
        2796,
        WorldTile {
            x: 2932,
            z: 4711,
            level: 1,
        },
        WorldTile {
            x: 2549,
            z: 3112,
            level: 2,
        },
    ),
    (
        2796,
        WorldTile {
            x: 2933,
            z: 4712,
            level: 1,
        },
        WorldTile {
            x: 2549,
            z: 3112,
            level: 2,
        },
    ),
    (
        2796,
        WorldTile {
            x: 2934,
            z: 4711,
            level: 1,
        },
        WorldTile {
            x: 2549,
            z: 3112,
            level: 2,
        },
    ),
];

fn obstacle_reused_cases(corpus: &Corpus, cases: &mut Vec<Value>) -> Result<(), String> {
    let mut reused = quest::quest_state(
        &corpus.data,
        &[
            ("troll", "troll_quest", 10),
            ("itwatchtower", "itwatchtower", 12),
        ],
    )?;
    reused.worn.extend([3105, 1059]);
    for (id, from, to) in REUSED_OBSTACLE_ROWS {
        obstacle_row(
            &corpus.world,
            cases,
            ObstacleRow {
                name: format!("obstacle_reused_{id}_{}_{}_{}", from.x, from.z, from.level),
                id,
                from,
                to,
                state: &reused,
                account: "ready",
                options: corpus.legacy,
            },
        );
    }
    Ok(())
}

pub fn obstacle_cases(corpus: &Corpus, accounts: &QuestAccounts) -> Result<Vec<Value>, String> {
    let mut cases = Vec::new();
    obstacle_stile_cases(corpus, accounts, &mut cases);
    obstacle_lower_cases(corpus, accounts, &mut cases)?;
    obstacle_upper_cases(corpus, accounts, &mut cases);
    obstacle_wall_cases(corpus, accounts, &mut cases)?;
    obstacle_window_tower_cases(corpus, accounts, &mut cases)?;
    obstacle_cellar_cases(corpus, accounts, &mut cases);
    obstacle_strict_cases(corpus, &mut cases)?;
    obstacle_reused_cases(corpus, &mut cases)?;
    Ok(cases)
}
