//! Quest-evidence, tab, gate and zone-grant case groups for the route parity
//! corpus. Each builder returns its rows in the original corpus order.
use super::cases::QuestAccounts;
use super::{first, many, quest, tile, Case, Corpus};
use api::selected::InclusiveRange;
use api::snapshot::WorldTile;
use nav_planner::router::{find_blocking_zones, FindOptions};
use nav_planner::transport::EdgeFacts;
use nav_planner::world_state::{WorldState, QUEST_COMPLETE_COLOUR};
use nav_planner::zones::ZoneExempt;
use serde_json::{json, Value};

pub fn quest_evidence_cases(
    corpus: &Corpus,
    accounts: &QuestAccounts,
) -> Result<Vec<Value>, String> {
    let mut cases = Vec::new();
    for (account, colour) in [
        ("yellow_colour_only", 0xF8F800),
        ("red_colour_only", 0xF80000),
    ] {
        let mut state = accounts.observed.clone();
        state.quest_evidence =
            quest::quest_state_with_colours(&corpus.data, &[], &[("legends", colour)], false)?
                .quest_evidence;
        for (direction, from, to) in [
            (
                "inside_to_outside",
                tile(2726, 3368, 0),
                tile(2729, 3348, 0),
            ),
            (
                "outside_to_inside",
                tile(2729, 3348, 0),
                tile(2726, 3368, 0),
            ),
        ] {
            cases.push(first(
                &corpus.world,
                Case {
                    name: &format!("legends_guild_{direction}_{account}"),
                    from,
                    goals: &[to],
                    options: corpus.legacy,
                    state: &state,
                    account,
                },
            ));
        }
    }
    Ok(cases)
}

pub fn ikov_cases(corpus: &Corpus, accounts: &QuestAccounts) -> Result<Vec<Value>, String> {
    let data = &corpus.data;
    // quest_ikov/scripts/quest_ikov.rs2:1-7 permits either direction from stage 10.
    // Non-authoritative tab colours alone do not prove that varp window.
    let mut ikov_accounts = Vec::new();
    for stage in [0, 9, 10, 80, 90] {
        let colours = if stage >= 80 {
            vec![("ikov", QUEST_COMPLETE_COLOUR)]
        } else {
            Vec::new()
        };
        ikov_accounts.push((
            format!("observed_stage{stage}"),
            quest::quest_state_with_colours(data, &[("ikov", "ikov", stage)], &colours, false)?,
        ));
    }
    for (account, colour) in [
        ("yellow_colour_only", 0xF8F800),
        ("green_colour_only", QUEST_COMPLETE_COLOUR),
    ] {
        ikov_accounts.push((
            account.to_string(),
            quest::quest_state_with_colours(data, &[], &[("ikov", colour)], false)?,
        ));
    }
    ikov_accounts.push(("no_evidence".into(), accounts.observed.clone()));
    let mut cases = Vec::new();
    for (account, state) in &ikov_accounts {
        for (direction, from, to) in [
            (
                "outside_to_inside",
                tile(3176, 3482, 0),
                tile(3176, 3479, 0),
            ),
            (
                "inside_to_outside",
                tile(3176, 3479, 0),
                tile(3176, 3482, 0),
            ),
        ] {
            cases.push(first(
                &corpus.world,
                Case {
                    name: &format!("ikov_lucien_house_{direction}_{account}"),
                    from,
                    goals: &[to],
                    options: corpus.legacy,
                    state,
                    account,
                },
            ));
        }
    }
    let ikov_started = quest::quest_state_with_colours(data, &[("ikov", "ikov", 10)], &[], false)?;
    cases.push(first(
        &corpus.world,
        Case {
            name: "ikov_catherby_to_lucien_house_observed_stage10",
            from: tile(2809, 3441, 0),
            goals: &[tile(3176, 3476, 0)],
            options: corpus.legacy,
            state: &ikov_started,
            account: "observed_stage10",
        },
    ));
    Ok(cases)
}

pub fn phoenix_cases(corpus: &Corpus, accounts: &QuestAccounts) -> Result<Vec<Value>, String> {
    let data = &corpus.data;
    // quest_blackarmgang.rs2:14-19: the northbound exit is always open;
    // entering from the north requires this quest's phoenixgang 9..10.
    let mut phoenix_accounts = Vec::new();
    for stage in [0, 8, 9, 10] {
        phoenix_accounts.push((
            format!("observed_stage{stage}"),
            quest::quest_state_with_colours(
                data,
                &[("blackarmgang", "phoenixgang", stage)],
                &[],
                false,
            )?,
        ));
    }
    phoenix_accounts.push((
        "foreign_evidence".into(),
        quest::quest_state_with_colours(data, &[("ikov", "ikov", 10)], &[], false)?,
    ));
    phoenix_accounts.push(("no_evidence".into(), accounts.observed.clone()));
    let mut cases = Vec::new();
    for (account, state) in &phoenix_accounts {
        for (direction, from, to) in [
            (
                "outside_to_inside",
                tile(3247, 9780, 0),
                tile(3247, 9779, 0),
            ),
            (
                "inside_to_outside",
                tile(3247, 9779, 0),
                tile(3247, 9780, 0),
            ),
        ] {
            cases.push(first(
                &corpus.world,
                Case {
                    name: &format!("phoenix_hideout_{direction}_{account}"),
                    from,
                    goals: &[to],
                    options: corpus.legacy,
                    state,
                    account,
                },
            ));
        }
    }
    Ok(cases)
}

/// Green-completion tab rows; a const table keeps the row builder under the
/// per-function call limit while preserving the original corpus order.
const COMPLETED_TAB_ROWS: [(&str, WorldTile, WorldTile, i32); 15] = [
    (
        "shanks_to_khazard",
        WorldTile {
            x: 2763,
            z: 2961,
            level: 1,
        },
        WorldTile {
            x: 2680,
            z: 3150,
            level: 0,
        },
        518,
    ),
    (
        "shanks_to_sarim",
        WorldTile {
            x: 2763,
            z: 2961,
            level: 1,
        },
        WorldTile {
            x: 3047,
            z: 3235,
            level: 0,
        },
        518,
    ),
    (
        "tree_to_village",
        WorldTile {
            x: 2460,
            z: 3445,
            level: 0,
        },
        WorldTile {
            x: 2542,
            z: 3169,
            level: 0,
        },
        1293,
    ),
    (
        "tree_to_battlefield",
        WorldTile {
            x: 2460,
            z: 3445,
            level: 0,
        },
        WorldTile {
            x: 2555,
            z: 3259,
            level: 0,
        },
        1293,
    ),
    (
        "tree_to_varrock",
        WorldTile {
            x: 2460,
            z: 3445,
            level: 0,
        },
        WorldTile {
            x: 3179,
            z: 3507,
            level: 0,
        },
        1293,
    ),
    (
        "lucien_inward",
        WorldTile {
            x: 3176,
            z: 3482,
            level: 0,
        },
        WorldTile {
            x: 3176,
            z: 3479,
            level: 0,
        },
        102,
    ),
    (
        "lucien_outward",
        WorldTile {
            x: 3176,
            z: 3479,
            level: 0,
        },
        WorldTile {
            x: 3176,
            z: 3482,
            level: 0,
        },
        102,
    ),
    (
        "ikov_trap_north",
        WorldTile {
            x: 2648,
            z: 9857,
            level: 0,
        },
        WorldTile {
            x: 2648,
            z: 9858,
            level: 0,
        },
        92,
    ),
    (
        "ikov_trap_south",
        WorldTile {
            x: 2648,
            z: 9858,
            level: 0,
        },
        WorldTile {
            x: 2648,
            z: 9857,
            level: 0,
        },
        92,
    ),
    (
        "ikov_fire_north",
        WorldTile {
            x: 2646,
            z: 9870,
            level: 0,
        },
        WorldTile {
            x: 2646,
            z: 9871,
            level: 0,
        },
        93,
    ),
    (
        "ikov_fire_south",
        WorldTile {
            x: 2646,
            z: 9871,
            level: 0,
        },
        WorldTile {
            x: 2646,
            z: 9870,
            level: 0,
        },
        93,
    ),
    (
        "drezel_east",
        WorldTile {
            x: 3415,
            z: 3489,
            level: 2,
        },
        WorldTile {
            x: 3416,
            z: 3489,
            level: 2,
        },
        3463,
    ),
    (
        "drezel_west",
        WorldTile {
            x: 3416,
            z: 3489,
            level: 2,
        },
        WorldTile {
            x: 3415,
            z: 3489,
            level: 2,
        },
        3463,
    ),
    (
        "death_castle_north",
        WorldTile {
            x: 2894,
            z: 3566,
            level: 0,
        },
        WorldTile {
            x: 2894,
            z: 3567,
            level: 0,
        },
        3743,
    ),
    (
        "death_castle_south",
        WorldTile {
            x: 2894,
            z: 3567,
            level: 0,
        },
        WorldTile {
            x: 2894,
            z: 3566,
            level: 0,
        },
        3743,
    ),
];

fn completed_tab_row(
    corpus: &Corpus,
    green: &WorldState,
    name: &str,
    from: WorldTile,
    to: WorldTile,
    loc: i32,
) -> Value {
    let mut row = first(
        &corpus.world,
        Case {
            name: &format!("completed_tab_{name}"),
            from,
            goals: &[to],
            options: corpus.legacy,
            state: green,
            account: "green_rows_and_legacy_names",
        },
    );
    row["required_loc"] = json!(loc);
    row["uses_required_loc"] = json!(row["routes"][0]
        .as_str()
        .is_some_and(|route| route.contains(&format!("loc_id: {loc},"))));
    row
}

pub fn completed_tab_cases(corpus: &Corpus) -> Result<Vec<Value>, String> {
    let green = quest::completed_quest_state(&corpus.data)?;
    let mut cases = Vec::new();
    for (name, from, to, loc) in COMPLETED_TAB_ROWS {
        cases.push(completed_tab_row(corpus, &green, name, from, to, loc));
    }
    Ok(cases)
}

pub fn gate_cases(corpus: &Corpus, accounts: &QuestAccounts) -> Vec<Value> {
    let mut cases = Vec::new();
    for (gate, west, east) in [
        ("fortress", tile(3025, 3511, 1), tile(3026, 3511, 1)),
        ("shipyard_left", tile(2944, 3041, 0), tile(2945, 3041, 0)),
        ("shipyard_right", tile(2944, 3042, 0), tile(2945, 3042, 0)),
        ("guidor_left", tile(3263, 3405, 0), tile(3264, 3405, 0)),
        ("guidor_right", tile(3263, 3406, 0), tile(3264, 3406, 0)),
    ] {
        for (direction, from, to) in [("east", west, east), ("west", east, west)] {
            let mut gate_accounts = vec![
                ("complete", &accounts.complete),
                ("unresolved", &accounts.observed),
                ("direct", &accounts.direct),
            ];
            if gate.starts_with("shipyard") {
                gate_accounts.extend([
                    ("password", &accounts.password),
                    ("unreleased", &accounts.unreleased),
                ]);
            } else if gate.starts_with("guidor") {
                gate_accounts.push(("searching", &accounts.searching));
            }
            for (account, state) in gate_accounts {
                cases.push(first(
                    &corpus.world,
                    Case {
                        name: &format!("gate_{gate}_{direction}_{account}"),
                        from,
                        goals: &[to],
                        options: corpus.legacy,
                        state,
                        account,
                    },
                ));
            }
        }
    }
    cases
}

pub fn guidor_range_cases(corpus: &Corpus) -> Result<Vec<Value>, String> {
    let mut cases = Vec::new();
    for (account, min, max, held) in [
        ("stage12", 12, 12, None),
        ("stage13", 13, 13, None),
        ("stage14", 14, 14, None),
        ("journal12_to16", 12, 16, None),
        ("stage12_ethenea", 12, 12, Some(415)),
        ("stage12_liquid_honey", 12, 12, Some(416)),
        ("stage12_sulphuric_broline", 12, 12, Some(417)),
        ("stage14_ethenea", 14, 14, Some(415)),
        ("stage14_liquid_honey", 14, 14, Some(416)),
        ("stage14_sulphuric_broline", 14, 14, Some(417)),
        ("journal12_to16_ethenea", 12, 16, Some(415)),
    ] {
        let mut state = quest::quest_state_with_ranges(
            &corpus.data,
            &[(
                "biohazard",
                "biohazard",
                InclusiveRange {
                    min: Some(min),
                    max: Some(max),
                },
            )],
            &[],
            true,
        )?;
        if let Some(item) = held {
            state.inv.insert(item, 1);
        }
        for (leaf, west, east) in [
            ("left", tile(3263, 3405, 0), tile(3264, 3405, 0)),
            ("right", tile(3263, 3406, 0), tile(3264, 3406, 0)),
        ] {
            for (direction, from, to) in [("east", west, east), ("west", east, west)] {
                cases.push(first(
                    &corpus.world,
                    Case {
                        name: &format!("gate_guidor_{leaf}_{direction}_{account}"),
                        from,
                        goals: &[to],
                        options: corpus.legacy,
                        state: &state,
                        account,
                    },
                ));
            }
        }
    }
    Ok(cases)
}

pub fn legends_crossing_cases(corpus: &Corpus, accounts: &QuestAccounts) -> Vec<Value> {
    let mut cases = Vec::new();
    for (name, from, to) in [
        (
            "legends_guild_inside_to_outside",
            tile(2726, 3368, 0),
            tile(2729, 3348, 0),
        ),
        (
            "legends_guild_outside_to_inside",
            tile(2729, 3348, 0),
            tile(2726, 3368, 0),
        ),
    ] {
        let mut row = first(
            &corpus.world,
            Case {
                name,
                from,
                goals: &[to],
                options: corpus.legacy,
                state: &accounts.legends_started,
                account: "legends_started",
            },
        );
        row["crossing_edges"] = json!(corpus
            .world
            .graph
            .edges()
            .filter(|edge| {
                [2391, 2392].contains(&edge.loc_id()) && accounts.legends_started.allows(*edge)
            })
            .map(|edge| json!({"edge": format!("{:?}", edge.to_owned()), "allowed": true}))
            .collect::<Vec<_>>());
        cases.push(row);
    }
    cases
}

pub fn zone_grant_cases(corpus: &Corpus, accounts: &QuestAccounts) -> Result<Vec<Value>, String> {
    let legends_exit = tile(2729, 3348, 0);
    let sindarpos = tile(2850, 3497, 0);
    // Keep grant discovery independent of newly provable quest-window detours.
    // The actual route cases below retain all observed account evidence.
    let mut zone_witness_state = accounts.legends_started.clone();
    zone_witness_state.quest_evidence = None;
    let blockers = find_blocking_zones(
        nav_planner::router::SearchEnv {
            collision: &corpus.world.collision,
            graph: &corpus.world.graph,
            state: &zone_witness_state,
            avoid: &[],
        },
        legends_exit,
        sindarpos,
        FindOptions::default(),
    )
    .ok_or("Legends exit to Sindarpos has no blocking-zone witness")?;
    let zone_grants = ZoneExempt::named(&blockers)
        .map_err(|error| format!("too many Legends route zones: {error:?}"))?;
    let mut cases = Vec::new();
    let mut refused = first(
        &corpus.world,
        Case {
            name: "legends_exit_to_sindarpos_no_zone_grant",
            from: legends_exit,
            goals: &[sindarpos],
            options: FindOptions::default(),
            state: &accounts.legends_started,
            account: "legends_started",
        },
    );
    refused["zone_witness"] = json!(blockers
        .iter()
        .map(|key| format!("{key:?}"))
        .collect::<Vec<_>>());
    cases.push(refused);
    cases.push(first(
        &corpus.world,
        Case {
            name: "legends_exit_to_sindarpos_named_zone_grants",
            from: legends_exit,
            goals: &[sindarpos],
            options: FindOptions {
                zones: zone_grants,
                ..FindOptions::default()
            },
            state: &accounts.legends_started,
            account: "legends_started_named_zones",
        },
    ));
    cases.push(first(
        &corpus.world,
        Case {
            name: "legends_guild_to_sindarpos_named_zone_grants",
            from: tile(2726, 3368, 0),
            goals: &[sindarpos],
            options: FindOptions {
                zones: zone_grants,
                ..FindOptions::default()
            },
            state: &accounts.legends_started,
            account: "legends_started_named_zones",
        },
    ));
    Ok(cases)
}

pub fn kharazi_cases(corpus: &Corpus, accounts: &QuestAccounts) -> Vec<Value> {
    let kharazi_center = tile(2806, 2930, 0);
    let mut kharazi_goals = Vec::new();
    for x in kharazi_center.x - 3..=kharazi_center.x + 3 {
        for z in kharazi_center.z - 3..=kharazi_center.z + 3 {
            let goal = tile(x, z, kharazi_center.level);
            if corpus.world.collision.standable(goal) {
                kharazi_goals.push(goal);
            }
        }
    }
    let mut cases = vec![
        many(
            &corpus.world,
            Case {
                name: "legends_gandius_to_kharazi_radius3",
                from: tile(2971, 2969, 0),
                goals: &kharazi_goals,
                options: corpus.legacy,
                state: &accounts.legends_ready,
                account: "legends_complete_tools",
            },
        ),
        first(
            &corpus.world,
            Case {
                name: "legends_gandius_to_exact_blocked_target",
                from: tile(2971, 2969, 0),
                goals: &[kharazi_center],
                options: corpus.legacy,
                state: &accounts.legends_ready,
                account: "legends_complete_tools",
            },
        ),
    ];
    let mut no_machette = accounts.legends_ready.clone();
    no_machette.inv.remove(&975);
    cases.push(many(
        &corpus.world,
        Case {
            name: "legends_gandius_to_kharazi_without_machette",
            from: tile(2971, 2969, 0),
            goals: &kharazi_goals,
            options: corpus.legacy,
            state: &no_machette,
            account: "legends_complete_no_machette",
        },
    ));
    cases
}
