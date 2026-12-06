//! Case-group builders for the route parity corpus. Each builder returns its
//! rows in the original corpus order; `build` concatenates the groups.
use super::obstacle_groups::obstacle_cases;
use super::quest_groups::{
    completed_tab_cases, gate_cases, guidor_range_cases, ikov_cases, kharazi_cases,
    legends_crossing_cases, phoenix_cases, quest_evidence_cases, zone_grant_cases,
};
use super::{first, many, quest, tile, Case, Corpus};
use api::quest_progress::EvidenceStamp;
use api::selected::RunKey;
use api::snapshot::{GameSnapshot, QuestStatusView, SnapshotView};
use nav_planner::quest_gates::QuestEvidence;
use nav_planner::router::{find_blocking_zones, FindOptions};
use nav_planner::world_state::{WorldState, QUEST_COMPLETE_COLOUR};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Account states the quest-evidence group builds and later groups reuse.
pub struct QuestAccounts {
    pub complete: WorldState,
    pub direct: WorldState,
    pub password: WorldState,
    pub unreleased: WorldState,
    pub searching: WorldState,
    pub observed: WorldState,
    pub legends_started: WorldState,
    pub legends_ready: WorldState,
}

pub fn quest_accounts(data: &api::game_data::SelectedGameData) -> Result<QuestAccounts, String> {
    let complete = quest::quest_state(data, &[])?;
    let direct = quest::quest_state(
        data,
        &[
            ("grandtree", "grandtree", 80),
            ("mm", "mm_main", 2),
            ("biohazard", "biohazard", 14),
        ],
    )?;
    let password = quest::quest_state(
        data,
        &[("grandtree", "grandtree", 80), ("mm", "mm_main", 1)],
    )?;
    let unreleased = quest::quest_state(
        data,
        &[("grandtree", "grandtree", 79), ("mm", "mm_main", 2)],
    )?;
    let searching = quest::quest_state(data, &[("biohazard", "biohazard", 10)])?;
    let observed = WorldState {
        map_members: true,
        inventory_ready: true,
        equipment_ready: true,
        combat_level: Some(126),
        ..WorldState::empty()
    };
    let mut legends_started = observed.clone();
    legends_started.quest_evidence =
        quest::quest_state(data, &[("legends", "legendsquest", 1)])?.quest_evidence;
    legends_started.combat_level = Some(40);
    legends_started.quests.insert("The Grand Tree".into());
    legends_started.varps.insert(139, 1);
    let mut legends_ready = complete.clone();
    legends_ready.inv.insert(714, 1);
    legends_ready.inv.insert(975, 1);
    legends_ready.inv.insert(1349, 1);
    Ok(QuestAccounts {
        complete,
        direct,
        password,
        unreleased,
        searching,
        observed,
        legends_started,
        legends_ready,
    })
}

pub fn build(corpus: &mut Corpus) -> Result<Vec<Value>, String> {
    let accounts = quest_accounts(&corpus.data)?;
    let mut cases = initial_cases(corpus);
    let zones = corpus.world.graph.zones.take();
    cases.extend(rat_item_cases(corpus));
    cases.extend(entrana_ape_cases(corpus));
    corpus.world.graph.zones = zones;
    extend_mid_groups(corpus, &mut cases, &accounts)?;
    cases.extend(obstacle_cases(corpus, &accounts)?);
    cases.extend(cart_cases(corpus));
    cases.extend(heroes_guild_cases(corpus)?);
    Ok(cases)
}

fn extend_mid_groups(
    corpus: &Corpus,
    cases: &mut Vec<Value>,
    accounts: &QuestAccounts,
) -> Result<(), String> {
    cases.extend(zone_refusal_cases(corpus));
    cases.extend(danger_cases(corpus));
    cases.extend(waterfall_cases(corpus));
    cases.extend(quest_evidence_cases(corpus, accounts)?);
    cases.extend(ikov_cases(corpus, accounts)?);
    cases.extend(phoenix_cases(corpus, accounts)?);
    cases.extend(completed_tab_cases(corpus)?);
    cases.extend(gate_cases(corpus, accounts));
    cases.extend(guidor_range_cases(corpus)?);
    cases.extend(legends_crossing_cases(corpus, accounts));
    cases.extend(zone_grant_cases(corpus, accounts)?);
    cases.extend(kharazi_cases(corpus, accounts));
    Ok(())
}

fn initial_cases(corpus: &Corpus) -> Vec<Value> {
    vec![
        many(
            &corpus.world,
            Case {
                name: "reachable_lumbridge_falador",
                from: tile(3222, 3218, 0),
                goals: &[tile(2965, 3379, 0)],
                options: corpus.legacy,
                state: &corpus.empty,
                account: "empty",
            },
        ),
        many(
            &corpus.world,
            Case {
                name: "bank_pick_all_stands",
                from: tile(3016, 9840, 0),
                goals: &corpus.banks,
                options: corpus.legacy,
                state: &corpus.rich,
                account: "rich126",
            },
        ),
        first(
            &corpus.world,
            Case {
                name: "radius_walk_candidates",
                from: tile(2615, 3332, 0),
                goals: &corpus.radius,
                options: corpus.legacy,
                state: &corpus.rich,
                account: "rich126",
            },
        ),
        many(
            &corpus.world,
            Case {
                name: "teleports_on_real_state",
                from: tile(3222, 3218, 0),
                goals: &[tile(2817, 3443, 0)],
                options: FindOptions {
                    allow_teleports: true,
                    ..corpus.legacy
                },
                state: &corpus.rich,
                account: "rich126",
            },
        ),
        many(
            &corpus.world,
            Case {
                name: "unreachable_fail_closed",
                from: tile(3222, 3218, 0),
                goals: &[tile(2817, 3443, 0)],
                options: corpus.legacy,
                state: &corpus.empty,
                account: "empty",
            },
        ),
        first(
            &corpus.world,
            Case {
                name: "stronghold_middle_booth_abandoned_no_path",
                from: tile(2452, 3481, 1),
                goals: &[tile(2449, 3480, 1), tile(2449, 3482, 1)],
                options: FindOptions {
                    allow_wilderness: true,
                    allow_bank_fetch: true,
                    ..corpus.legacy
                },
                state: &corpus.members,
                account: "members_empty",
            },
        ),
    ]
}

fn rat_item_cases(corpus: &Corpus) -> Vec<Value> {
    vec![
        many(
            &corpus.world,
            Case {
                name: "clock_tower_rat_gate_unobserved",
                from: tile(2596, 9657, 0),
                goals: &[tile(2594, 9657, 0)],
                options: corpus.legacy,
                state: &corpus.rich,
                account: "rat-unobserved",
            },
        ),
        many(
            &corpus.world,
            Case {
                name: "clock_tower_rat_gate_unobserved_far",
                from: tile(2562, 9655, 0),
                goals: &[tile(2594, 9657, 0)],
                options: corpus.legacy,
                state: &corpus.rich,
                account: "rat-unobserved-far",
            },
        ),
        many(
            &corpus.world,
            Case {
                name: "clock_tower_rat_gate_closed",
                from: tile(2596, 9657, 0),
                goals: &[tile(2594, 9657, 0)],
                options: corpus.legacy,
                state: &corpus.rat_closed,
                account: "rat-closed",
            },
        ),
        many(
            &corpus.world,
            Case {
                name: "clock_tower_rat_gate_open",
                from: tile(2596, 9657, 0),
                goals: &[tile(2594, 9657, 0)],
                options: corpus.legacy,
                state: &corpus.rat_open,
                account: "rat-open",
            },
        ),
        many(
            &corpus.world,
            Case {
                name: "clock_tower_rat_gate_unknown",
                from: tile(2596, 9657, 0),
                goals: &[tile(2594, 9657, 0)],
                options: corpus.legacy,
                state: &corpus.rat_unknown,
                account: "rat-unknown",
            },
        ),
    ]
}

fn entrana_ape_cases(corpus: &Corpus) -> Vec<Value> {
    vec![
        many(
            &corpus.world,
            Case {
                name: "entrana_outbound_unknown_item_observation",
                from: tile(3092, 3242, 0),
                goals: &corpus.entrana_approach,
                options: corpus.legacy,
                state: &corpus.unknown_items,
                account: "items-unobserved",
            },
        ),
        many(
            &corpus.world,
            Case {
                name: "entrana_outbound_observed_empty",
                from: tile(3092, 3242, 0),
                goals: &corpus.entrana_approach,
                options: corpus.legacy,
                state: &corpus.observed_empty,
                account: "items-observed-empty",
            },
        ),
        many(
            &corpus.world,
            Case {
                name: "entrana_outbound_carried_bronze_axe",
                from: tile(3092, 3242, 0),
                goals: &corpus.entrana_approach,
                options: corpus.legacy,
                state: &corpus.carried_axe,
                account: "bronze-axe-carried",
            },
        ),
        many(
            &corpus.world,
            Case {
                name: "entrana_outbound_worn_bronze_axe",
                from: tile(3092, 3242, 0),
                goals: &corpus.entrana_approach,
                options: corpus.legacy,
                state: &corpus.worn_axe,
                account: "bronze-axe-worn",
            },
        ),
        many(
            &corpus.world,
            Case {
                name: "entrana_return_with_carried_bronze_axe",
                from: tile(2818, 3352, 0),
                goals: &corpus.port_sarim,
                options: corpus.legacy,
                state: &corpus.carried_axe,
                account: "bronze-axe-carried",
            },
        ),
        many(
            &corpus.world,
            Case {
                name: "ape_cavern_east_to_village",
                from: tile(2801, 9169, 0),
                goals: &[tile(2805, 2761, 0)],
                options: corpus.legacy,
                state: &corpus.rich,
                account: "rich126",
            },
        ),
        many(
            &corpus.world,
            Case {
                name: "ape_cavern_temple_to_village",
                from: tile(2807, 9201, 0),
                goals: &[tile(2805, 2761, 0)],
                options: corpus.legacy,
                state: &corpus.rich,
                account: "rich126",
            },
        ),
        many(
            &corpus.world,
            Case {
                name: "ape_cavern_west_to_warehouse",
                from: tile(2765, 9164, 0),
                goals: &[tile(2749, 2768, 0)],
                options: corpus.legacy,
                state: &corpus.rich,
                account: "rich126",
            },
        ),
        many(
            &corpus.world,
            Case {
                name: "ape_landing_to_village_no_path",
                from: tile(2801, 2707, 0),
                goals: &[tile(2805, 2761, 0)],
                options: corpus.legacy,
                state: &corpus.rich,
                account: "rich126",
            },
        ),
        many(
            &corpus.world,
            Case {
                name: "ape_landing_to_dungeon_ladder",
                from: tile(2801, 2707, 0),
                goals: &[tile(2764, 9103, 0)],
                options: corpus.legacy,
                state: &corpus.rich,
                account: "rich126",
            },
        ),
        many(
            &corpus.world,
            Case {
                name: "ape_dungeon_to_village_no_path",
                from: tile(2764, 9103, 0),
                goals: &[tile(2805, 2761, 0)],
                options: corpus.legacy,
                state: &corpus.rich,
                account: "rich126",
            },
        ),
        many(
            &corpus.world,
            Case {
                name: "ape_western_warehouse_to_village_no_path",
                from: tile(2749, 2768, 0),
                goals: &[tile(2805, 2761, 0)],
                options: corpus.legacy,
                state: &corpus.rich,
                account: "rich126",
            },
        ),
    ]
}

fn zone_refusal_cases(corpus: &Corpus) -> Vec<Value> {
    let mut cases: Vec<Value> = vec![];
    for (name, account, state) in [
        (
            "reachable_lumbridge_falador_zones_l126",
            "rich126",
            &corpus.rich,
        ),
        ("reachable_lumbridge_falador_zones_l3", "rich3", &corpus.low),
    ] {
        cases.push(many(
            &corpus.world,
            Case {
                name,
                from: tile(3222, 3218, 0),
                goals: &[tile(2965, 3379, 0)],
                options: FindOptions::default(),
                state,
                account,
            },
        ));
    }
    cases.push(many(
        &corpus.world,
        Case {
            name: "bank_pick_all_stands_zones_l3",
            from: tile(3016, 9840, 0),
            goals: &corpus.banks,
            options: FindOptions::default(),
            state: &corpus.low,
            account: "rich3",
        },
    ));
    cases.push(first(
        &corpus.world,
        Case {
            name: "radius_walk_candidates_zones_l3",
            from: tile(2615, 3332, 0),
            goals: &corpus.radius,
            options: FindOptions::default(),
            state: &corpus.low,
            account: "rich3",
        },
    ));
    cases.push(first(
        &corpus.world,
        Case {
            name: "lumbridge_rellekka_refused_zones_l126",
            from: tile(3222, 3218, 0),
            goals: &[tile(2664, 3664, 0)],
            options: FindOptions::default(),
            state: &corpus.rich,
            account: "rich126",
        },
    ));
    let witness = find_blocking_zones(
        nav_planner::router::SearchEnv {
            collision: &corpus.world.collision,
            graph: &corpus.world.graph,
            state: &corpus.rich,
            avoid: &[],
        },
        tile(3222, 3218, 0),
        tile(2664, 3664, 0),
        FindOptions::default(),
    );
    cases.last_mut().expect("refusal row")["zone_witness"] = json!(format!("{witness:?}"));
    cases.push(many(
        &corpus.world,
        Case {
            name: "taverley_catherby_zones_l126",
            from: tile(2895, 3450, 0),
            goals: &[tile(2809, 3440, 0)],
            options: FindOptions::default(),
            state: &corpus.rich,
            account: "rich126",
        },
    ));
    cases
}

fn danger_cases(corpus: &Corpus) -> Vec<Value> {
    let mut cases = Vec::new();
    for (name, from, to, options, state, account) in [
        (
            "danger_live_off",
            tile(2809, 3441, 0),
            tile(3103, 3163, 2),
            FindOptions::default(),
            &corpus.live,
            "live50",
        ),
        (
            "danger_live_grant",
            tile(2809, 3441, 0),
            tile(3103, 3163, 2),
            corpus.legacy,
            &corpus.live,
            "live50",
        ),
        (
            "falador_lumbridge_zones_l3",
            tile(2965, 3379, 0),
            tile(3222, 3218, 0),
            FindOptions::default(),
            &corpus.low,
            "rich3",
        ),
        (
            "deep_zone_goal_teles_off",
            tile(2895, 3450, 0),
            tile(2852, 3493, 0),
            FindOptions::default(),
            &corpus.low,
            "rich3",
        ),
        (
            "deep_zone_goal_teles_on",
            tile(2895, 3450, 0),
            tile(2852, 3493, 0),
            FindOptions {
                allow_teleports: true,
                ..FindOptions::default()
            },
            &corpus.low,
            "rich3",
        ),
        (
            "all_off_control",
            tile(3222, 3218, 0),
            tile(2965, 3379, 0),
            FindOptions::default(),
            &corpus.empty,
            "empty",
        ),
    ] {
        cases.push(first(
            &corpus.world,
            Case {
                name,
                from,
                goals: &[to],
                options,
                state,
                account,
            },
        ));
    }
    cases
}

fn waterfall_cases(corpus: &Corpus) -> Vec<Value> {
    // The Waterfall account needs no glory for the wilderness-allowed route.
    // Keep both goal shapes to detect first-goal-only completeness gaps.
    let waterfall = WorldState {
        inv: HashMap::from([(954, 1), (995, 60)]),
        worn: HashSet::from([1163, 1333, 1113, 1201, 1079]),
        inventory_ready: true,
        equipment_ready: true,
        stats: (0..21)
            .map(|id| (id, if id < 7 && id != 5 { 40 } else { 1 }))
            .collect(),
        combat_level: Some(46),
        map_members: true,
        ..WorldState::empty()
    };
    let mut almera = Vec::new();
    for x in 2514..=2530 {
        for z in 3490..=3506 {
            let goal = tile(x, z, 0);
            if corpus.world.collision.standable(goal) {
                almera.push(goal);
            }
        }
    }
    let mut cases = Vec::new();
    for (area_name, exact_name, allow_teleports) in [
        (
            "waterfall_area_teles_off",
            "waterfall_exact_teles_off",
            false,
        ),
        ("waterfall_area_teles_on", "waterfall_exact_teles_on", true),
    ] {
        let options = FindOptions {
            allow_teleports,
            allow_wilderness: true,
            ..FindOptions::default()
        };
        cases.push(first(
            &corpus.world,
            Case {
                name: area_name,
                from: tile(3092, 3243, 0),
                goals: &almera,
                options,
                state: &waterfall,
                account: "waterfall",
            },
        ));
        cases.push(many(
            &corpus.world,
            Case {
                name: exact_name,
                from: tile(3092, 3243, 0),
                goals: &[tile(2530, 3490, 0)],
                options,
                state: &waterfall,
                account: "waterfall",
            },
        ));
    }
    cases
}

fn cart_cases(corpus: &Corpus) -> Vec<Value> {
    let mut cases = Vec::new();
    for (account, complete) in [("incomplete", false), ("complete", true)] {
        let mut state = super::rich_state();
        if !complete {
            state.quests.remove("Shilo Village");
        }
        for cart in nav_planner::transport::SHILO_CART_ROUTES {
            cases.push(many(
                &corpus.world,
                Case {
                    name: &format!("cart_{}_{account}", cart.npc_id()),
                    from: cart.origin(),
                    goals: &[cart.destination()],
                    options: corpus.legacy,
                    state: &state,
                    account,
                },
            ));
        }
    }
    cases
}

fn heroes_guild_cases(corpus: &Corpus) -> Result<Vec<Value>, String> {
    let stamp = EvidenceStamp {
        run: RunKey {
            slot: 1,
            run: 1,
            session: 1,
        },
        tick: 1,
        sequence: 1,
    };
    let quests = api::quest_facts::QuestCatalog::from_identity(corpus.data.quest_identity())
        .map_err(|error| format!("catalog: {error:?}"))?;
    let mut cases = Vec::new();
    for (account, colour) in [
        ("not_started", 0xF80000),
        ("in_progress", 0xF8F800),
        ("complete", QUEST_COMPLETE_COLOUR),
    ] {
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        snapshot.seed_tick(1);
        snapshot.seed_quest_statuses(
            vec![QuestStatusView {
                component_id: 1,
                name: "Hero's Quest".into(),
                colour,
            }],
            true,
        );
        snapshot.begin_fresh_login_quest_colours();
        let provider = api::quest_progress::QuestListEvidenceProvider::from_snapshot(
            &quests,
            SnapshotView::new(Some(&snapshot), stamp),
        );
        let state = WorldState::from_snapshot(&snapshot)
            .with_map_members(true)
            .with_quest_evidence(QuestEvidence::new(Arc::new(provider), stamp));
        for (direction, from, to) in [
            ("enter", tile(2899, 3510, 0), tile(2905, 3510, 0)),
            ("leave", tile(2905, 3510, 0), tile(2899, 3510, 0)),
        ] {
            cases.push(many(
                &corpus.world,
                Case {
                    name: &format!("heroes_guild_{direction}_{account}"),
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
