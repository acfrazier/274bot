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

use api::prereq_knowledge::Observation;
use api::quest_facts::QuestCatalog;
use api::quest_progress::{EvidenceProvider, EvidenceStamp, QuestListEvidenceProvider};
use api::selected::{InclusiveRange, QuestGate, RunKey, Truth};
use api::snapshot::{GameSnapshot, QuestStatusView, SnapshotView, WorldTile};
use nav_planner::contract::PackId;
use nav_planner::quest_gates::QuestEvidence;
use nav_planner::router::{find_blocking_zones, find_first_with, find_many_with, FindOptions};
use nav_planner::transport::{EdgeFacts, StateVarId};
use nav_planner::world::NavWorld;
use nav_planner::world_state::{LocState, WorldState};
use nav_planner::zones::ZoneExempt;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

fn tile(x: i32, z: i32, level: i32) -> WorldTile {
    WorldTile { x, z, level }
}

fn rich_state() -> WorldState {
    WorldState {
        map_members: true,
        combat_level: Some(126),
        quests: HashSet::from([
            "Prince Ali Rescue".into(),
            "Rune Mysteries".into(),
            "Lost City".into(),
            "Shilo Village".into(),
            "Tree Gnome Village".into(),
            "The Grand Tree".into(),
        ]),
        inv: HashMap::from([
            (995, 10_000),
            (554, 1_000),
            (555, 1_000),
            (556, 1_000),
            (557, 1_000),
            (558, 1_000),
            (561, 1_000),
            (563, 1_000),
        ]),
        stats: (0..21).map(|skill| (skill, 99)).collect(),
        ..WorldState::empty()
    }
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

/// Explicit stage ranges take precedence over ordinary quest-list evidence.
/// An unlisted signal uses the same colour-range proof as a live account.
struct CorpusEvidence {
    completion: QuestListEvidenceProvider,
    signals: Vec<(&'static str, &'static str, InclusiveRange)>,
    stamp: EvidenceStamp,
}

impl EvidenceProvider for CorpusEvidence {
    fn observe_gate(&self, gate: &QuestGate, required_after: EvidenceStamp) -> Option<Observation> {
        let (QuestGate::Window(window) | QuestGate::WindowOrComplete(window)) = gate else {
            return self.completion.observe_gate(gate, required_after);
        };
        let Some((_, _, value)) = self.signals.iter().find(|(quest, signal, _)| {
            window.quest.0.as_ref() == *quest && window.signal.0.as_ref() == *signal
        }) else {
            return self.completion.observe_gate(gate, required_after);
        };
        let truth = if self.stamp.meets(required_after) {
            window.values.test(value)
        } else {
            Truth::Unknown
        };
        Some(Observation {
            truth,
            observed: Some(self.stamp),
        })
    }
}

fn quest_state(
    data: &api::game_data::SelectedGameData,
    signals: &[(&'static str, &'static str, i32)],
) -> Result<WorldState, String> {
    quest_state_with_colours(data, signals, &[], true)
}

fn quest_state_with_colours(
    data: &api::game_data::SelectedGameData,
    signals: &[(&'static str, &'static str, i32)],
    colours: &[(&str, i32)],
    complete_others: bool,
) -> Result<WorldState, String> {
    let ranges: Vec<_> = signals
        .iter()
        .map(|(quest, signal, value)| {
            (
                *quest,
                *signal,
                InclusiveRange {
                    min: Some(*value),
                    max: Some(*value),
                },
            )
        })
        .collect();
    quest_state_with_ranges(data, &ranges, colours, complete_others)
}

fn quest_state_with_ranges(
    data: &api::game_data::SelectedGameData,
    signals: &[(&'static str, &'static str, InclusiveRange)],
    colours: &[(&str, i32)],
    complete_others: bool,
) -> Result<WorldState, String> {
    let facts = data
        .quest_identity()
        .ok_or_else(|| "quest facts unavailable".to_string())?;
    let catalog =
        QuestCatalog::from_identity(Some(facts)).map_err(|error| format!("catalog: {error:?}"))?;
    let stamp = EvidenceStamp {
        run: RunKey {
            slot: 1,
            run: 1,
            session: 1,
        },
        tick: 1,
        sequence: 1,
    };
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_tick(1);
    snapshot.seed_quest_statuses(
        catalog
            .iter()
            // A stage witness asserts completion only at the selected terminal value.
            .filter(|quest| {
                colours.iter().any(|(id, _)| quest.id.0.as_ref() == *id)
                    || (complete_others
                        && signals
                            .iter()
                            .find(|(id, _, _)| quest.id.0.as_ref() == *id)
                            .is_none_or(|(_, _, value)| {
                                facts.rows.iter().any(|row| {
                                    row.id == quest.id.0.as_ref()
                                        && value.min == Some(row.complete)
                                        && value.max == Some(row.complete)
                                })
                            }))
            })
            .enumerate()
            .map(|(index, quest)| QuestStatusView {
                component_id: index as i32,
                name: quest.display.to_string(),
                colour: colours
                    .iter()
                    .find(|(id, _)| quest.id.0.as_ref() == *id)
                    .map_or(
                        nav_planner::world_state::QUEST_COMPLETE_COLOUR,
                        |(_, colour)| *colour,
                    ),
            })
            .collect(),
        true,
    );
    // Each canonical account starts with its first post-login quest list.
    snapshot.begin_fresh_login_quest_colours();
    let provider = CorpusEvidence {
        completion: QuestListEvidenceProvider::from_snapshot(
            &catalog,
            SnapshotView::new(Some(&snapshot), stamp),
        ),
        signals: signals.to_vec(),
        stamp,
    };
    let mut state = rich_state();
    for (quest, _, _) in signals {
        let facts = catalog
            .quest(quest)
            .map_err(|error| format!("quest {quest}: {error:?}"))?;
        state.quests.remove(facts.display.as_ref());
    }
    for (quest, _) in colours {
        let facts = catalog
            .quest(quest)
            .map_err(|error| format!("quest {quest}: {error:?}"))?;
        state.quests.remove(facts.display.as_ref());
    }
    state.inventory_ready = true;
    state.equipment_ready = true;
    state.quest_evidence = Some(QuestEvidence::new(Arc::new(provider), stamp));
    Ok(state)
}

fn completed_quest_state(data: &api::game_data::SelectedGameData) -> Result<WorldState, String> {
    let green = ["zombiequeen", "grandtree", "ikov", "priestperil", "death"];
    let colours: Vec<_> = green
        .iter()
        .map(|quest| (*quest, nav_planner::world_state::QUEST_COMPLETE_COLOUR))
        .collect();
    let mut state = quest_state_with_colours(data, &[], &colours, false)?;
    // Production retains every green row's name as well as quest-list evidence.
    state.quests = data
        .quest_identity()
        .ok_or("quest facts unavailable")?
        .rows
        .iter()
        .filter(|quest| green.contains(&quest.id.as_str()))
        .map(|quest| quest.display.clone())
        .collect();
    Ok(state)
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

fn sweep(args: &[String]) -> Result<(), String> {
    let [pack, out, rest @ ..] = args else {
        return Err(
            "usage: route_parity --sweep PACK OUTPUT_TSV [STRIDE] [ZONES|ALLZONES] [ORIGIN,..]"
                .into(),
        );
    };
    let stride: usize = rest
        .first()
        .map(|value| value.parse().map_err(|error| format!("stride: {error}")))
        .transpose()?
        .unwrap_or(3);
    let zones = if rest.get(1).is_some_and(|value| value == "ALLZONES") {
        ZoneExempt::all()
    } else {
        ZoneExempt::NONE
    };
    let only = rest.get(2);
    let world = NavWorld::load_pack(Path::new(pack)).map_err(|error| format!("load: {error:?}"))?;
    let state = WorldState {
        map_members: true,
        stats: (0..21).map(|skill| (skill, 99)).collect(),
        ..WorldState::empty()
    };
    let collision = &world.collision;
    let mut targets = Vec::new();
    for z in (collision.origin.z..collision.origin.z + collision.height as i32).step_by(stride) {
        for x in (collision.origin.x..collision.origin.x + collision.width as i32).step_by(stride) {
            let target = tile(x, z, 0);
            if collision.walkable(target) {
                targets.push(target);
            }
        }
    }
    let origins: Vec<_> = SWEEP_ORIGINS
        .iter()
        .filter(|(name, _, _)| only.is_none_or(|list| list.split(',').any(|item| item == *name)))
        .collect();
    eprintln!("targets {} origins {}", targets.len(), origins.len());
    let sections: Vec<String> = std::thread::scope(|scope| {
        let handles: Vec<_> = origins
            .iter()
            .map(|&&(name, x, z)| {
                let (world, state, targets) = (&world, &state, &targets);
                scope.spawn(move || {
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
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().expect("sweep origin"))
            .collect()
    });
    std::fs::write(out, sections.concat()).map_err(|error| error.to_string())
}

fn main() -> Result<(), String> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|value| value == "--sweep") {
        return sweep(&args[1..]);
    }
    if !(2..=3).contains(&args.len()) {
        return Err("usage: route_parity PACK OUTPUT_JSON [GAME_DATA_JSON]".into());
    }
    let mut world =
        NavWorld::load_pack(Path::new(&args[0])).map_err(|error| format!("load: {error:?}"))?;
    let revision = client::io::ClientRevision::R289;
    let data = if let Some(path) = args.get(2) {
        let bytes = std::fs::read(path).map_err(|error| format!("read game data: {error}"))?;
        api::game_data::decode_game_data(&bytes, revision, Path::new(path))
    } else {
        api::game_data::for_revision(revision)
    }
    .map_err(|error| format!("game data: {error}"))?;
    world
        .bind_named_bank_facts(&data)
        .map_err(|error| format!("banks: {error:?}"))?;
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
    let empty = WorldState::empty();
    let members = WorldState {
        map_members: true,
        ..WorldState::empty()
    };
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
        quest_state_with_colours(&data, &[], &rich_colours, false)?.quest_evidence;
    let mut low = rich.clone();
    low.combat_level = Some(3);
    let mut live = WorldState::empty();
    live.map_members = true;
    live.combat_level = Some(50);
    live.inv.insert(995, 60);
    let bronze_axe_id = data
        .item_by_alias("bronze_axe")
        .ok_or("missing bronze axe game-data item")?
        .id;
    let mut unknown_items = WorldState::empty();
    unknown_items.map_members = true;
    let observed_empty = observed_item_state();
    let mut carried_axe = observed_item_state();
    carried_axe.inv.insert(bronze_axe_id, 1);
    let mut worn_axe = observed_item_state();
    worn_axe.worn.insert(bronze_axe_id);
    let entrana_approach = [tile(2818, 3352, 0)];
    let port_sarim = [tile(3092, 3242, 0)];
    let legacy = FindOptions {
        zones: ZoneExempt::all(),
        ..FindOptions::default()
    };
    let rat_pack = nav_planner::producer::identity(&world)
        .map_err(|error| format!("identity: {error:?}"))?
        .pack();
    let zones = world.graph.zones.take();
    let rat_closed = synthetic_observed(&rich, rat_pack, Some(0));
    let rat_open = synthetic_observed(&rich, rat_pack, Some(1));
    let rat_unknown = synthetic_observed(&rich, rat_pack, None);
    let mut cases = vec![
        many(
            &world,
            Case {
                name: "reachable_lumbridge_falador",
                from: tile(3222, 3218, 0),
                goals: &[tile(2965, 3379, 0)],
                options: legacy,
                state: &empty,
                account: "empty",
            },
        ),
        many(
            &world,
            Case {
                name: "bank_pick_all_stands",
                from: tile(3016, 9840, 0),
                goals: &banks,
                options: legacy,
                state: &rich,
                account: "rich126",
            },
        ),
        first(
            &world,
            Case {
                name: "radius_walk_candidates",
                from: tile(2615, 3332, 0),
                goals: &radius,
                options: legacy,
                state: &rich,
                account: "rich126",
            },
        ),
        many(
            &world,
            Case {
                name: "teleports_on_real_state",
                from: tile(3222, 3218, 0),
                goals: &[tile(2817, 3443, 0)],
                options: FindOptions {
                    allow_teleports: true,
                    ..legacy
                },
                state: &rich,
                account: "rich126",
            },
        ),
        many(
            &world,
            Case {
                name: "unreachable_fail_closed",
                from: tile(3222, 3218, 0),
                goals: &[tile(2817, 3443, 0)],
                options: legacy,
                state: &empty,
                account: "empty",
            },
        ),
        first(
            &world,
            Case {
                name: "stronghold_middle_booth_abandoned_no_path",
                from: tile(2452, 3481, 1),
                goals: &[tile(2449, 3480, 1), tile(2449, 3482, 1)],
                options: FindOptions {
                    allow_wilderness: true,
                    allow_bank_fetch: true,
                    ..legacy
                },
                state: &members,
                account: "members_empty",
            },
        ),
    ];
    cases.extend([
        many(
            &world,
            Case {
                name: "clock_tower_rat_gate_unobserved",
                from: tile(2596, 9657, 0),
                goals: &[tile(2594, 9657, 0)],
                options: legacy,
                state: &rich,
                account: "rat-unobserved",
            },
        ),
        many(
            &world,
            Case {
                name: "clock_tower_rat_gate_unobserved_far",
                from: tile(2562, 9655, 0),
                goals: &[tile(2594, 9657, 0)],
                options: legacy,
                state: &rich,
                account: "rat-unobserved-far",
            },
        ),
    ]);
    cases.extend([
        many(
            &world,
            Case {
                name: "clock_tower_rat_gate_closed",
                from: tile(2596, 9657, 0),
                goals: &[tile(2594, 9657, 0)],
                options: legacy,
                state: &rat_closed,
                account: "rat-closed",
            },
        ),
        many(
            &world,
            Case {
                name: "clock_tower_rat_gate_open",
                from: tile(2596, 9657, 0),
                goals: &[tile(2594, 9657, 0)],
                options: legacy,
                state: &rat_open,
                account: "rat-open",
            },
        ),
        many(
            &world,
            Case {
                name: "clock_tower_rat_gate_unknown",
                from: tile(2596, 9657, 0),
                goals: &[tile(2594, 9657, 0)],
                options: legacy,
                state: &rat_unknown,
                account: "rat-unknown",
            },
        ),
    ]);
    cases.extend([
        many(
            &world,
            Case {
                name: "entrana_outbound_unknown_item_observation",
                from: tile(3092, 3242, 0),
                goals: &entrana_approach,
                options: legacy,
                state: &unknown_items,
                account: "items-unobserved",
            },
        ),
        many(
            &world,
            Case {
                name: "entrana_outbound_observed_empty",
                from: tile(3092, 3242, 0),
                goals: &entrana_approach,
                options: legacy,
                state: &observed_empty,
                account: "items-observed-empty",
            },
        ),
        many(
            &world,
            Case {
                name: "entrana_outbound_carried_bronze_axe",
                from: tile(3092, 3242, 0),
                goals: &entrana_approach,
                options: legacy,
                state: &carried_axe,
                account: "bronze-axe-carried",
            },
        ),
        many(
            &world,
            Case {
                name: "entrana_outbound_worn_bronze_axe",
                from: tile(3092, 3242, 0),
                goals: &entrana_approach,
                options: legacy,
                state: &worn_axe,
                account: "bronze-axe-worn",
            },
        ),
        many(
            &world,
            Case {
                name: "entrana_return_with_carried_bronze_axe",
                from: tile(2818, 3352, 0),
                goals: &port_sarim,
                options: legacy,
                state: &carried_axe,
                account: "bronze-axe-carried",
            },
        ),
        many(
            &world,
            Case {
                name: "ape_cavern_east_to_village",
                from: tile(2801, 9169, 0),
                goals: &[tile(2805, 2761, 0)],
                options: legacy,
                state: &rich,
                account: "rich126",
            },
        ),
        many(
            &world,
            Case {
                name: "ape_cavern_temple_to_village",
                from: tile(2807, 9201, 0),
                goals: &[tile(2805, 2761, 0)],
                options: legacy,
                state: &rich,
                account: "rich126",
            },
        ),
        many(
            &world,
            Case {
                name: "ape_cavern_west_to_warehouse",
                from: tile(2765, 9164, 0),
                goals: &[tile(2749, 2768, 0)],
                options: legacy,
                state: &rich,
                account: "rich126",
            },
        ),
        many(
            &world,
            Case {
                name: "ape_landing_to_village_no_path",
                from: tile(2801, 2707, 0),
                goals: &[tile(2805, 2761, 0)],
                options: legacy,
                state: &rich,
                account: "rich126",
            },
        ),
        many(
            &world,
            Case {
                name: "ape_landing_to_dungeon_ladder",
                from: tile(2801, 2707, 0),
                goals: &[tile(2764, 9103, 0)],
                options: legacy,
                state: &rich,
                account: "rich126",
            },
        ),
        many(
            &world,
            Case {
                name: "ape_dungeon_to_village_no_path",
                from: tile(2764, 9103, 0),
                goals: &[tile(2805, 2761, 0)],
                options: legacy,
                state: &rich,
                account: "rich126",
            },
        ),
        many(
            &world,
            Case {
                name: "ape_western_warehouse_to_village_no_path",
                from: tile(2749, 2768, 0),
                goals: &[tile(2805, 2761, 0)],
                options: legacy,
                state: &rich,
                account: "rich126",
            },
        ),
    ]);
    world.graph.zones = zones;
    for (name, account, state) in [
        ("reachable_lumbridge_falador_zones_l126", "rich126", &rich),
        ("reachable_lumbridge_falador_zones_l3", "rich3", &low),
    ] {
        cases.push(many(
            &world,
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
        &world,
        Case {
            name: "bank_pick_all_stands_zones_l3",
            from: tile(3016, 9840, 0),
            goals: &banks,
            options: FindOptions::default(),
            state: &low,
            account: "rich3",
        },
    ));
    cases.push(first(
        &world,
        Case {
            name: "radius_walk_candidates_zones_l3",
            from: tile(2615, 3332, 0),
            goals: &radius,
            options: FindOptions::default(),
            state: &low,
            account: "rich3",
        },
    ));
    cases.push(first(
        &world,
        Case {
            name: "lumbridge_rellekka_refused_zones_l126",
            from: tile(3222, 3218, 0),
            goals: &[tile(2664, 3664, 0)],
            options: FindOptions::default(),
            state: &rich,
            account: "rich126",
        },
    ));
    let witness = find_blocking_zones(
        nav_planner::router::SearchEnv {
            collision: &world.collision,
            graph: &world.graph,
            state: &rich,
            avoid: &[],
        },
        tile(3222, 3218, 0),
        tile(2664, 3664, 0),
        FindOptions::default(),
    );
    cases.last_mut().expect("refusal row")["zone_witness"] = json!(format!("{witness:?}"));
    cases.push(many(
        &world,
        Case {
            name: "taverley_catherby_zones_l126",
            from: tile(2895, 3450, 0),
            goals: &[tile(2809, 3440, 0)],
            options: FindOptions::default(),
            state: &rich,
            account: "rich126",
        },
    ));
    for (name, from, to, options, state, account) in [
        (
            "danger_live_off",
            tile(2809, 3441, 0),
            tile(3103, 3163, 2),
            FindOptions::default(),
            &live,
            "live50",
        ),
        (
            "danger_live_grant",
            tile(2809, 3441, 0),
            tile(3103, 3163, 2),
            legacy,
            &live,
            "live50",
        ),
        (
            "falador_lumbridge_zones_l3",
            tile(2965, 3379, 0),
            tile(3222, 3218, 0),
            FindOptions::default(),
            &low,
            "rich3",
        ),
        (
            "deep_zone_goal_teles_off",
            tile(2895, 3450, 0),
            tile(2852, 3493, 0),
            FindOptions::default(),
            &low,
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
            &low,
            "rich3",
        ),
        (
            "all_off_control",
            tile(3222, 3218, 0),
            tile(2965, 3379, 0),
            FindOptions::default(),
            &empty,
            "empty",
        ),
    ] {
        cases.push(first(
            &world,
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
            if world.collision.standable(goal) {
                almera.push(goal);
            }
        }
    }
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
            &world,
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
            &world,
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
    let complete = quest_state(&data, &[])?;
    let direct = quest_state(
        &data,
        &[
            ("grandtree", "grandtree", 80),
            ("mm", "mm_main", 2),
            ("biohazard", "biohazard", 14),
        ],
    )?;
    let password = quest_state(
        &data,
        &[("grandtree", "grandtree", 80), ("mm", "mm_main", 1)],
    )?;
    let unreleased = quest_state(
        &data,
        &[("grandtree", "grandtree", 79), ("mm", "mm_main", 2)],
    )?;
    let searching = quest_state(&data, &[("biohazard", "biohazard", 10)])?;
    let observed = WorldState {
        map_members: true,
        inventory_ready: true,
        equipment_ready: true,
        combat_level: Some(126),
        ..WorldState::empty()
    };
    let mut legends_started = observed.clone();
    legends_started.quest_evidence =
        quest_state(&data, &[("legends", "legendsquest", 1)])?.quest_evidence;
    legends_started.combat_level = Some(40);
    legends_started.quests.insert("The Grand Tree".into());
    legends_started.varps.insert(139, 1);
    let mut legends_ready = complete.clone();
    legends_ready.inv.insert(714, 1);
    legends_ready.inv.insert(975, 1);
    legends_ready.inv.insert(1349, 1);
    for (account, colour) in [
        ("yellow_colour_only", 0xF8F800),
        ("red_colour_only", 0xF80000),
    ] {
        let mut state = observed.clone();
        state.quest_evidence =
            quest_state_with_colours(&data, &[], &[("legends", colour)], false)?.quest_evidence;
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
                &world,
                Case {
                    name: &format!("legends_guild_{direction}_{account}"),
                    from,
                    goals: &[to],
                    options: legacy,
                    state: &state,
                    account,
                },
            ));
        }
    }
    // quest_ikov/scripts/quest_ikov.rs2:1-7 permits either direction from stage 10.
    // Non-authoritative tab colours alone do not prove that varp window.
    let mut ikov_accounts = Vec::new();
    for stage in [0, 9, 10, 80, 90] {
        let colours = if stage >= 80 {
            vec![("ikov", nav_planner::world_state::QUEST_COMPLETE_COLOUR)]
        } else {
            Vec::new()
        };
        ikov_accounts.push((
            format!("observed_stage{stage}"),
            quest_state_with_colours(&data, &[("ikov", "ikov", stage)], &colours, false)?,
        ));
    }
    for (account, colour) in [
        ("yellow_colour_only", 0xF8F800),
        (
            "green_colour_only",
            nav_planner::world_state::QUEST_COMPLETE_COLOUR,
        ),
    ] {
        ikov_accounts.push((
            account.to_string(),
            quest_state_with_colours(&data, &[], &[("ikov", colour)], false)?,
        ));
    }
    ikov_accounts.push(("no_evidence".into(), observed.clone()));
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
                &world,
                Case {
                    name: &format!("ikov_lucien_house_{direction}_{account}"),
                    from,
                    goals: &[to],
                    options: legacy,
                    state,
                    account,
                },
            ));
        }
    }
    let ikov_started = quest_state_with_colours(&data, &[("ikov", "ikov", 10)], &[], false)?;
    cases.push(first(
        &world,
        Case {
            name: "ikov_catherby_to_lucien_house_observed_stage10",
            from: tile(2809, 3441, 0),
            goals: &[tile(3176, 3476, 0)],
            options: legacy,
            state: &ikov_started,
            account: "observed_stage10",
        },
    ));

    // quest_blackarmgang.rs2:14-19: the northbound exit is always open;
    // entering from the north requires this quest's phoenixgang 9..10.
    let mut phoenix_accounts = Vec::new();
    for stage in [0, 8, 9, 10] {
        phoenix_accounts.push((
            format!("observed_stage{stage}"),
            quest_state_with_colours(&data, &[("blackarmgang", "phoenixgang", stage)], &[], false)?,
        ));
    }
    phoenix_accounts.push((
        "foreign_evidence".into(),
        quest_state_with_colours(&data, &[("ikov", "ikov", 10)], &[], false)?,
    ));
    phoenix_accounts.push(("no_evidence".into(), observed.clone()));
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
                &world,
                Case {
                    name: &format!("phoenix_hideout_{direction}_{account}"),
                    from,
                    goals: &[to],
                    options: legacy,
                    state,
                    account,
                },
            ));
        }
    }

    let green = completed_quest_state(&data)?;
    for (name, from, to, loc) in [
        (
            "shanks_to_khazard",
            tile(2763, 2961, 1),
            tile(2680, 3150, 0),
            518,
        ),
        (
            "shanks_to_sarim",
            tile(2763, 2961, 1),
            tile(3047, 3235, 0),
            518,
        ),
        (
            "tree_to_village",
            tile(2460, 3445, 0),
            tile(2542, 3169, 0),
            1293,
        ),
        (
            "tree_to_battlefield",
            tile(2460, 3445, 0),
            tile(2555, 3259, 0),
            1293,
        ),
        (
            "tree_to_varrock",
            tile(2460, 3445, 0),
            tile(3179, 3507, 0),
            1293,
        ),
        (
            "lucien_inward",
            tile(3176, 3482, 0),
            tile(3176, 3479, 0),
            102,
        ),
        (
            "lucien_outward",
            tile(3176, 3479, 0),
            tile(3176, 3482, 0),
            102,
        ),
        (
            "ikov_trap_north",
            tile(2648, 9857, 0),
            tile(2648, 9858, 0),
            92,
        ),
        (
            "ikov_trap_south",
            tile(2648, 9858, 0),
            tile(2648, 9857, 0),
            92,
        ),
        (
            "ikov_fire_north",
            tile(2646, 9870, 0),
            tile(2646, 9871, 0),
            93,
        ),
        (
            "ikov_fire_south",
            tile(2646, 9871, 0),
            tile(2646, 9870, 0),
            93,
        ),
        (
            "drezel_east",
            tile(3415, 3489, 2),
            tile(3416, 3489, 2),
            3463,
        ),
        (
            "drezel_west",
            tile(3416, 3489, 2),
            tile(3415, 3489, 2),
            3463,
        ),
        (
            "death_castle_north",
            tile(2894, 3566, 0),
            tile(2894, 3567, 0),
            3743,
        ),
        (
            "death_castle_south",
            tile(2894, 3567, 0),
            tile(2894, 3566, 0),
            3743,
        ),
    ] {
        let mut row = first(
            &world,
            Case {
                name: &format!("completed_tab_{name}"),
                from,
                goals: &[to],
                options: legacy,
                state: &green,
                account: "green_rows_and_legacy_names",
            },
        );
        row["required_loc"] = json!(loc);
        row["uses_required_loc"] = json!(row["routes"][0]
            .as_str()
            .is_some_and(|route| route.contains(&format!("loc_id: {loc},"))));
        cases.push(row);
    }

    for (gate, west, east) in [
        ("fortress", tile(3025, 3511, 1), tile(3026, 3511, 1)),
        ("shipyard_left", tile(2944, 3041, 0), tile(2945, 3041, 0)),
        ("shipyard_right", tile(2944, 3042, 0), tile(2945, 3042, 0)),
        ("guidor_left", tile(3263, 3405, 0), tile(3264, 3405, 0)),
        ("guidor_right", tile(3263, 3406, 0), tile(3264, 3406, 0)),
    ] {
        for (direction, from, to) in [("east", west, east), ("west", east, west)] {
            let mut accounts = vec![
                ("complete", &complete),
                ("unresolved", &observed),
                ("direct", &direct),
            ];
            if gate.starts_with("shipyard") {
                accounts.extend([("password", &password), ("unreleased", &unreleased)]);
            } else if gate.starts_with("guidor") {
                accounts.push(("searching", &searching));
            }
            for (account, state) in accounts {
                cases.push(first(
                    &world,
                    Case {
                        name: &format!("gate_{gate}_{direction}_{account}"),
                        from,
                        goals: &[to],
                        options: legacy,
                        state,
                        account,
                    },
                ));
            }
        }
    }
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
        let mut state = quest_state_with_ranges(
            &data,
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
                    &world,
                    Case {
                        name: &format!("gate_guidor_{leaf}_{direction}_{account}"),
                        from,
                        goals: &[to],
                        options: legacy,
                        state: &state,
                        account,
                    },
                ));
            }
        }
    }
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
            &world,
            Case {
                name,
                from,
                goals: &[to],
                options: legacy,
                state: &legends_started,
                account: "legends_started",
            },
        );
        row["crossing_edges"] = json!(world
            .graph
            .edges()
            .filter(|edge| [2391, 2392].contains(&edge.loc_id()) && legends_started.allows(*edge))
            .map(|edge| json!({"edge": format!("{:?}", edge.to_owned()), "allowed": true}))
            .collect::<Vec<_>>());
        cases.push(row);
    }

    let legends_exit = tile(2729, 3348, 0);
    let sindarpos = tile(2850, 3497, 0);
    // Keep grant discovery independent of newly provable quest-window detours.
    // The actual route cases below retain all observed account evidence.
    let mut zone_witness_state = legends_started.clone();
    zone_witness_state.quest_evidence = None;
    let blockers = find_blocking_zones(
        nav_planner::router::SearchEnv {
            collision: &world.collision,
            graph: &world.graph,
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
    let mut refused = first(
        &world,
        Case {
            name: "legends_exit_to_sindarpos_no_zone_grant",
            from: legends_exit,
            goals: &[sindarpos],
            options: FindOptions::default(),
            state: &legends_started,
            account: "legends_started",
        },
    );
    refused["zone_witness"] = json!(blockers
        .iter()
        .map(|key| format!("{key:?}"))
        .collect::<Vec<_>>());
    cases.push(refused);
    cases.push(first(
        &world,
        Case {
            name: "legends_exit_to_sindarpos_named_zone_grants",
            from: legends_exit,
            goals: &[sindarpos],
            options: FindOptions {
                zones: zone_grants,
                ..FindOptions::default()
            },
            state: &legends_started,
            account: "legends_started_named_zones",
        },
    ));
    cases.push(first(
        &world,
        Case {
            name: "legends_guild_to_sindarpos_named_zone_grants",
            from: tile(2726, 3368, 0),
            goals: &[sindarpos],
            options: FindOptions {
                zones: zone_grants,
                ..FindOptions::default()
            },
            state: &legends_started,
            account: "legends_started_named_zones",
        },
    ));

    let kharazi_center = tile(2806, 2930, 0);
    let mut kharazi_goals = Vec::new();
    for x in kharazi_center.x - 3..=kharazi_center.x + 3 {
        for z in kharazi_center.z - 3..=kharazi_center.z + 3 {
            let goal = tile(x, z, kharazi_center.level);
            if world.collision.standable(goal) {
                kharazi_goals.push(goal);
            }
        }
    }
    cases.push(many(
        &world,
        Case {
            name: "legends_gandius_to_kharazi_radius3",
            from: tile(2971, 2969, 0),
            goals: &kharazi_goals,
            options: legacy,
            state: &legends_ready,
            account: "legends_complete_tools",
        },
    ));
    cases.push(first(
        &world,
        Case {
            name: "legends_gandius_to_exact_blocked_target",
            from: tile(2971, 2969, 0),
            goals: &[kharazi_center],
            options: legacy,
            state: &legends_ready,
            account: "legends_complete_tools",
        },
    ));
    let mut no_machette = legends_ready.clone();
    no_machette.inv.remove(&975);
    cases.push(many(
        &world,
        Case {
            name: "legends_gandius_to_kharazi_without_machette",
            from: tile(2971, 2969, 0),
            goals: &kharazi_goals,
            options: legacy,
            state: &no_machette,
            account: "legends_complete_no_machette",
        },
    ));
    let mut obstacle_row = |name: String,
                            id: i32,
                            from: WorldTile,
                            to: WorldTile,
                            state: &WorldState,
                            account: &str,
                            options: FindOptions| {
        let mut row = first(
            &world,
            Case {
                name: &name,
                from,
                goals: &[to],
                options,
                state,
                account,
            },
        );
        row["crossing_edges"] = json!(world
            .graph
            .edges()
            .map(|edge| edge.to_owned())
            .filter(|edge| edge.loc_id == id && edge.takeoff == Some(from) && edge.to == to)
            .map(|edge| json!({"edge": format!("{edge:?}"), "allowed": state.allows(&edge)}))
            .collect::<Vec<_>>());
        cases.push(row);
    };
    for (direction, from, to) in [
        ("north", tile(2817, 3561, 0), tile(2817, 3564, 0)),
        ("south", tile(2817, 3564, 0), tile(2817, 3561, 0)),
    ] {
        obstacle_row(
            format!("obstacle_stile_{direction}"),
            3730,
            from,
            to,
            &observed,
            "unresolved",
            legacy,
        );
    }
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
                let mut state = if progress < 0 {
                    observed.clone()
                } else if account == "complete_colour" {
                    quest_state(&data, &[])?
                } else {
                    quest_state(&data, &[("troll", "troll_quest", progress)])?
                };
                state.stats.insert(16, agility);
                state.inv.insert(3105, 1);
                if worn {
                    state.worn.insert(3105);
                }
                obstacle_row(
                    format!("obstacle_lower_{x}_{direction}_{account}"),
                    3748,
                    from,
                    to,
                    &state,
                    account,
                    legacy,
                );
            }
        }
    }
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
                    let mut state = observed.clone();
                    state.stats.insert(16, agility);
                    obstacle_row(
                        format!("obstacle_upper_{west}_{z}_{direction}_agility{agility}"),
                        id,
                        from,
                        to,
                        &state,
                        "skill_only",
                        legacy,
                    );
                }
            }
        }
    }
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
                observed.clone()
            } else {
                quest_state(&data, &[("biohazard", "biohazard", stage)])?
            };
            obstacle_row(
                format!("obstacle_wall_{}_{}_{account}", from.x, from.z),
                id,
                from,
                to,
                &state,
                account,
                legacy,
            );
        }
    }
    for agility in [17, 18] {
        let mut state = observed.clone();
        state.stats.insert(16, agility);
        obstacle_row(
            format!("obstacle_window_agility{agility}"),
            2299,
            tile(2548, 3119, 0),
            tile(2548, 3117, 1),
            &state,
            "skill_only",
            legacy,
        );
    }
    for (account, stage) in [("stage12", 12), ("stage13", 13), ("unresolved", -1)] {
        let state = if stage < 0 {
            observed.clone()
        } else {
            quest_state(&data, &[("itwatchtower", "itwatchtower", stage)])?
        };
        obstacle_row(
            format!("obstacle_tower_ladder_{account}"),
            2796,
            tile(2549, 3112, 1),
            tile(2549, 3112, 2),
            &state,
            account,
            legacy,
        );
    }
    for (id, z) in [(2866, 9873), (2865, 9874)] {
        for (direction, from, to) in [
            ("east", tile(2902, z, 0), tile(2903, z, 0)),
            ("west", tile(2903, z, 0), tile(2902, z, 0)),
        ] {
            for (account, worn) in [("worn_gloves", true), ("carried_gloves", false)] {
                let mut state = observed.clone();
                state.inv.insert(1059, 1);
                if worn {
                    state.worn.insert(1059);
                }
                obstacle_row(
                    format!("obstacle_cellar_{z}_{direction}_{account}"),
                    id,
                    from,
                    to,
                    &state,
                    account,
                    legacy,
                );
            }
        }
    }
    let mut troll = quest_state(&data, &[("troll", "troll_quest", 10)])?;
    troll.stats.insert(16, 15);
    troll.worn.insert(3105);
    troll.combat_level = Some(3);
    troll.quests.insert("Death Plateau".into());
    obstacle_row(
        "obstacle_troll_hut_to_arena_strict".into(),
        0,
        tile(2820, 3555, 0),
        tile(2896, 3618, 0),
        &troll,
        "stage10_boots_agility15_combat3",
        FindOptions::default(),
    );
    let mut tower = quest_state(&data, &[("itwatchtower", "itwatchtower", 12)])?;
    tower.stats.insert(16, 18);
    tower.combat_level = Some(3);
    obstacle_row(
        "obstacle_tower_street_to_wizard_strict".into(),
        0,
        tile(2612, 3093, 0),
        tile(2544, 3112, 2),
        &tower,
        "stage12_agility18_combat3",
        FindOptions::default(),
    );
    // Reused locs and additional operable stands follow the same handlers.
    // Keep these input rows on both packs, even when the baseline has no edge.
    let mut reused = quest_state(
        &data,
        &[
            ("troll", "troll_quest", 10),
            ("itwatchtower", "itwatchtower", 12),
        ],
    )?;
    reused.worn.extend([3105, 1059]);
    for (id, from, to) in [
        (3730, tile(2816, 3563, 0), tile(2817, 3561, 0)),
        (3730, tile(2816, 3562, 0), tile(2817, 3564, 0)),
        (3730, tile(2818, 3562, 0), tile(2817, 3564, 0)),
        (3748, tile(2822, 3635, 0), tile(2820, 3635, 0)),
        (3748, tile(2820, 3635, 0), tile(2822, 3635, 0)),
        (3748, tile(2833, 3629, 0), tile(2833, 3627, 0)),
        (3748, tile(2833, 3627, 0), tile(2833, 3629, 0)),
        (3748, tile(2834, 3629, 0), tile(2834, 3627, 0)),
        (3748, tile(2834, 3627, 0), tile(2834, 3629, 0)),
        (3748, tile(2911, 3686, 0), tile(2909, 3686, 0)),
        (3748, tile(2909, 3686, 0), tile(2911, 3686, 0)),
        (3748, tile(2911, 3687, 0), tile(2909, 3687, 0)),
        (3748, tile(2909, 3687, 0), tile(2911, 3687, 0)),
        (2299, tile(2932, 4719, 0), tile(2548, 3117, 1)),
        (2796, tile(2548, 3111, 1), tile(2549, 3112, 2)),
        (2796, tile(2550, 3111, 1), tile(2549, 3112, 2)),
        (2796, tile(2932, 4711, 1), tile(2549, 3112, 2)),
        (2796, tile(2933, 4712, 1), tile(2549, 3112, 2)),
        (2796, tile(2934, 4711, 1), tile(2549, 3112, 2)),
    ] {
        obstacle_row(
            format!("obstacle_reused_{id}_{}_{}_{}", from.x, from.z, from.level),
            id,
            from,
            to,
            &reused,
            "ready",
            legacy,
        );
    }
    for (account, complete) in [("incomplete", false), ("complete", true)] {
        let mut state = rich_state();
        if !complete {
            state.quests.remove("Shilo Village");
        }
        for cart in nav_planner::transport::SHILO_CART_ROUTES {
            cases.push(many(
                &world,
                Case {
                    name: &format!("cart_{}_{account}", cart.npc_id()),
                    from: cart.origin(),
                    goals: &[cart.destination()],
                    options: legacy,
                    state: &state,
                    account,
                },
            ));
        }
    }
    let stamp = EvidenceStamp {
        run: RunKey {
            slot: 1,
            run: 1,
            session: 1,
        },
        tick: 1,
        sequence: 1,
    };
    let quests = QuestCatalog::from_identity(data.quest_identity())
        .map_err(|error| format!("catalog: {error:?}"))?;
    for (account, colour) in [
        ("not_started", 0xF80000),
        ("in_progress", 0xF8F800),
        ("complete", nav_planner::world_state::QUEST_COMPLETE_COLOUR),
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
        let provider = QuestListEvidenceProvider::from_snapshot(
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
                &world,
                Case {
                    name: &format!("heroes_guild_{direction}_{account}"),
                    from,
                    goals: &[to],
                    options: legacy,
                    state: &state,
                    account,
                },
            ));
        }
    }
    let mut transports: Vec<_> = world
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
