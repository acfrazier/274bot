use super::*;
use api::prereq_knowledge::Observation;
use api::quest_progress::{EvidenceProvider, EvidenceStamp};
use api::selected::{InclusiveRange, QuestGate, RunKey, Truth};
use nav_planner::quest_gates::QuestEvidence;
use nav_planner::transport::TransportGraph;
use std::sync::Arc;

// quest_grandtree/scripts/quest_grandtree.rs2:112-151, with only comments removed.
const SHIPYARD: &str = r#"
[oploc1,_shipyard_gate]
if(%grandtree >= ^grandtree_released_prison) {
    if(coordx(coord) < coordx(loc_coord) & npc_find(coord, grandtree_shipyardguard, 5, 0) = true) {
        if(%mm_main > ^mm_started) {
            if_close;
            p_delay(2);
            npc_facesquare(0_46_47_1_33);
            p_delay(0);
            @open_shipyard_gate;
            return;
        }
        @shipyardworker_gate;
    } else {
        @open_shipyard_gate;
    }
}
~mesbox("The gate is locked.");
[label,open_shipyard_gate]
if(coordx(coord) < coordx(loc_coord)) {
    p_teleport(loc_coord);
} else {
    p_teleport(movecoord(loc_coord, -1, 0, 0));
}
loc_findallzone(coord);
while(loc_findnext = true) {
    if(loc_category = shipyard_gate) {
        def_coord $central_coord = loc_coord;
        def_int $orig_angle = loc_angle;
        def_loc $type = loc_type;
        loc_change(inviswall, 3);
        if($type = grandtree_fencegate_l) {
            loc_add(movecoord($central_coord, -1, 0, 0), inacfishinggateclosedl, 3, loc_shape, 3);
            loc_add(movecoord($central_coord, -2, 0, 0), inacfishinggateclosedr, 3, loc_shape, 3);
        }
    }
}
p_delay(0);
"#;

// areas/area_varrock/scripts/east_gate.rs2:4-65, with only comments removed.
const VARROCK: &str = r#"
[oploc1,_varrock_gate]
if(map_members = ^false) {
    mes(^mes_members_gate);
    return;
}
if(~check_axis(coord, loc_coord, loc_angle) = false) {
    if(map_members = ^false) {
        mes(^mes_members_gate);
        return;
    }
    if(%biohazard >= ^biohazard_given_distillator & %biohazard < ^biohazard_found_secret & npc_find(coord, bioguard1, 2, 0) = true) {
        ~chatnpc("<p,neutral>Halt. I need to conduct a search on you. There have been reports of someone bringing a virus into Varrock.");
        if_close;
        mes("The guard searches you.");
        p_delay(3);
        if(inv_total(inv, ethenea) > 0) {
            mes("He takes the vial of ethenea from you.");
            inv_del(inv, ethenea, 1);
            p_delay(3);
        }
        if(inv_total(inv, liquid_honey) > 0) {
            mes("He takes the vial of liquid honey from you.");
            inv_del(inv, liquid_honey, 1);
            p_delay(3);
        }
        if(inv_total(inv, sulphuric_broline) > 0) {
            mes("He takes the vial of sulphuric broline from you.");
            inv_del(inv, sulphuric_broline, 1);
            p_delay(3);
        }
        ~chatnpc("<p,neutral>You may now pass.");
        if_close;
        ~forcemove(0_50_53_63_13);
        p_delay(0);
        p_teleport(movecoord(coord, 1, 0, 0));
        @open_varrockgate;
    }
}
if(coordx(coord) < coordx(loc_coord)) {
    p_teleport(loc_coord);
} else {
    p_teleport(movecoord(loc_coord, -1, 0, 0));
}
@open_varrockgate;
[label,open_varrockgate]
loc_findallzone(movecoord(coord, 1, 0, 0));
while(loc_findnext = true) {
    if(loc_category = varrock_gate) {
        def_coord $central_coord = loc_coord;
        def_int $orig_angle = loc_angle;
        def_loc $type = loc_type;
        loc_change(inviswall, 3);
        if($type = guidorgatelclosed) {
            loc_add(movecoord($central_coord, -1, 0, 0), guidorgatelopen, 3, loc_shape, 3);
            loc_add(movecoord($central_coord, -2, 0, 0), guidorgateropen, 3, loc_shape, 3);
        }
    }
}
sound_synth(door_open, 1, 0);
p_delay(0);
"#;

const CHATNPC_DIALOGUE: &str =
    "[proc,chatnpc](string $message)\nif_openchat(npcchat);\np_pausebutton;\n";

fn content_gate_graph(script: &str, shipyard: bool) -> TransportGraph {
    content_gate_graph_with_dialogue(script, shipyard, (!shipyard).then_some(CHATNPC_DIALOGUE))
}

fn content_gate_graph_with_dialogue(
    script: &str,
    shipyard: bool,
    dialogue: Option<&str>,
) -> TransportGraph {
    let fx = Fixture::new();
    write_stage_engine(&fx);
    fx.write(
        "scripts/agility.rs2",
        include_str!("engine_forced_procs.rs2"),
    );
    fx.write("scripts/gates.rs2", script);
    if let Some(dialogue) = dialogue {
        fx.write("scripts/interface_chat/scripts/chat.rs2", dialogue);
    }
    fx.write(
        "pack/loc.pack",
        "49=inacfishinggateclosedl\n50=inacfishinggateclosedr\n83=inviswall\n2050=guidorgatelclosed\n2051=guidorgaterclosed\n2052=guidorgatelopen\n2053=guidorgateropen\n2438=grandtree_fencegate_l\n2439=grandtree_fencegate_r\n",
    );
    fx.write(
        "pack/obj.pack",
        "415=ethenea\n416=liquid_honey\n417=sulphuric_broline\n",
    );
    fx.write(
        "pack/varp.pack",
        "68=biohazard\n150=grandtree\n365=mm_main\n",
    );
    fx.write(
        "scripts/gates.constant",
        "^grandtree_released_prison = 80\n^mm_started = 1\n^biohazard_given_distillator = 10\n^biohazard_found_secret = 14\n",
    );
    fx.write(
        "scripts/gates.loc",
        "[grandtree_fencegate_l]\nop1=Open\ncategory=shipyard_gate\n[grandtree_fencegate_r]\nop1=Open\ncategory=shipyard_gate\n[guidorgatelclosed]\nop1=Open\ncategory=varrock_gate\n[guidorgaterclosed]\nop1=Open\ncategory=varrock_gate\n",
    );
    let (left, right) = if shipyard { (2438, 2439) } else { (2050, 2051) };
    if shipyard {
        write_open_square(&fx, &format!("0 5 46: {left} 0\n0 5 47: {right} 0\n"));
    } else {
        for square_x in [50, 51] {
            let locs = if square_x == 51 {
                "0 0 13: 2050 0\n0 0 14: 2051 0\n"
            } else {
                ""
            };
            fx.write(
                &format!("maps/m{square_x}_53.jm2"),
                &format!("==== MAP ====\n0 0 0: h1\n==== LOC ====\n{locs}"),
            );
        }
    }
    let defs = loc_defs(&[(left, 1, 1), (right, 1, 1)]);
    let collision = bake_collision(&fx, &defs, &HashSet::new());
    let selected = api::game_data::for_revision(client::io::ClientRevision::R289).unwrap();
    let facts = selected.quest_identity().expect("selected quest facts");
    let quests = QuestSource { facts };
    derive_transports_with_audit(
        fx.path(),
        &defs,
        &collision,
        None,
        Some(&quests),
        None,
        None,
    )
    .0
}

struct ExactSignals(Vec<(&'static str, &'static str, i32)>, EvidenceStamp);
impl EvidenceProvider for ExactSignals {
    fn observe_gate(&self, gate: &QuestGate, required_after: EvidenceStamp) -> Option<Observation> {
        let truth = if !self.1.meets(required_after) {
            Truth::Unknown
        } else if let QuestGate::Window(window) | QuestGate::WindowOrComplete(window) = gate {
            self.0
                .iter()
                .find(|(quest, signal, _)| {
                    window.quest.0.as_ref() == *quest && window.signal.0.as_ref() == *signal
                })
                .map_or(Truth::Unknown, |(_, _, value)| {
                    window.values.test(&InclusiveRange {
                        min: Some(*value),
                        max: Some(*value),
                    })
                })
        } else {
            Truth::Unknown
        };
        Some(Observation {
            truth,
            observed: Some(self.1),
        })
    }
}

struct RangeSignals(&'static str, &'static str, InclusiveRange, EvidenceStamp);
impl EvidenceProvider for RangeSignals {
    fn observe_gate(&self, gate: &QuestGate, required_after: EvidenceStamp) -> Option<Observation> {
        let truth = if !self.3.meets(required_after) {
            Truth::Unknown
        } else {
            match gate {
                QuestGate::Window(window) | QuestGate::WindowOrComplete(window)
                    if window.quest.0.as_ref() == self.0 && window.signal.0.as_ref() == self.1 =>
                {
                    window.values.test(&self.2)
                }
                _ => Truth::Unknown,
            }
        };
        Some(Observation {
            truth,
            observed: Some(self.3),
        })
    }
}

fn content_state(grandtree: i32, mm: i32, biohazard: i32) -> WorldState {
    let stamp = EvidenceStamp {
        run: RunKey {
            slot: 1,
            run: 1,
            session: 1,
        },
        tick: 1,
        sequence: 1,
    };
    let mut state = WorldState::empty().with_quest_evidence(QuestEvidence::new(
        Arc::new(ExactSignals(
            vec![
                ("grandtree", "grandtree", grandtree),
                ("mm", "mm_main", mm),
                ("biohazard", "biohazard", biohazard),
            ],
            stamp,
        )),
        stamp,
    ));
    state.map_members = true;
    state.inventory_ready = true;
    state.equipment_ready = true;
    state
}

fn content_state_with_biohazard_range(min: i32, max: i32) -> WorldState {
    let stamp = EvidenceStamp {
        run: RunKey {
            slot: 1,
            run: 1,
            session: 1,
        },
        tick: 1,
        sequence: 1,
    };
    let mut state = WorldState::empty().with_quest_evidence(QuestEvidence::new(
        Arc::new(RangeSignals(
            "biohazard",
            "biohazard",
            InclusiveRange {
                min: Some(min),
                max: Some(max),
            },
            stamp,
        )),
        stamp,
    ));
    state.map_members = true;
    state.inventory_ready = true;
    state.equipment_ready = true;
    state
}

fn content_crossing(
    graph: &TransportGraph,
    state: &WorldState,
    id: i32,
    z: i32,
    east: bool,
) -> bool {
    let (from_x, to_x) = if east { (2820, 2821) } else { (2821, 2820) };
    content_crossing_tiles(graph, state, id, tile(from_x, z), tile(to_x, z))
}

fn content_crossing_tiles(
    graph: &TransportGraph,
    state: &WorldState,
    id: i32,
    from: WorldTile,
    to: WorldTile,
) -> bool {
    graph.edges.iter().any(|edge| {
        edge.loc_id == id && edge.takeoff == Some(from) && edge.to == to && state.allows(edge)
    })
}

fn carry_varrock_chemicals(state: &mut WorldState) {
    state.inv.extend([(415, 1), (416, 1), (417, 1)]);
}

#[test]
fn actual_shipyard_handlers_preserve_direct_windows_and_refuse_the_password_arm() {
    if !api::test_support::game_data_available() {
        return;
    }
    let graph = content_gate_graph(SHIPYARD, true);
    let direct = content_state(80, 2, 14);
    let password = content_state(80, 1, 14);
    let unreleased = content_state(79, 2, 14);
    for (id, z) in [(2438, 3438), (2439, 3439)] {
        assert!(content_crossing(&graph, &direct, id, z, true), "entry {id}");
        assert!(content_crossing(&graph, &direct, id, z, false), "exit {id}");
        assert!(!content_crossing(&graph, &password, id, z, true));
        assert!(content_crossing(&graph, &password, id, z, false));
        assert!(!content_crossing(&graph, &unreleased, id, z, true));
        assert!(!content_crossing(&graph, &unreleased, id, z, false));
    }
    assert!(graph
        .edges
        .iter()
        .all(|edge| edge.quest_req.is_empty() && edge.varp_req.is_empty()));
}

#[test]
fn actual_varrock_search_is_safe_for_absent_chemicals_and_keeps_direct_crossings() {
    if !api::test_support::game_data_available() {
        return;
    }
    let graph = content_gate_graph(VARROCK, false);
    let position = |z| tile(3263, z);
    let left_landing = tile(3264, 3405);
    let search = content_state(80, 2, 12);
    for stage in 10..=13 {
        let state = content_state(80, 2, stage);
        assert!(
            content_crossing_tiles(&graph, &state, 2050, position(3405), left_landing),
            "safe search stage {stage}"
        );
    }
    let bounded = content_state_with_biohazard_range(12, 16);
    assert!(content_crossing_tiles(
        &graph,
        &bounded,
        2050,
        position(3405),
        left_landing
    ));

    let mut carrying_search = search.clone();
    carry_varrock_chemicals(&mut carrying_search);
    assert!(!content_crossing_tiles(
        &graph,
        &carrying_search,
        2050,
        position(3405),
        left_landing
    ));

    let mut direct = content_state(80, 2, 14);
    carry_varrock_chemicals(&mut direct);
    for (id, z) in [(2050, 3405), (2051, 3406)] {
        assert!(content_crossing_tiles(
            &graph,
            &direct,
            id,
            position(z),
            tile(3264, z)
        ));
        assert!(content_crossing_tiles(
            &graph,
            &direct,
            id,
            tile(3264, z),
            position(z)
        ));
    }
    let mut free = direct;
    free.map_members = false;
    assert!(!content_crossing_tiles(
        &graph,
        &free,
        2050,
        position(3405),
        left_landing
    ));
    assert!(!content_crossing_tiles(
        &graph,
        &free,
        2051,
        position(3406),
        tile(3264, 3406)
    ));

    // The right leaf's forced landing is the left leaf's tile, so that
    // universally quantified search outcome cannot prove the same crossing.
    assert!(!content_crossing_tiles(
        &graph,
        &search,
        2051,
        position(3406),
        left_landing
    ));
}

#[test]
fn varrock_search_requires_structural_dialogue_and_close_proofs() {
    if !api::test_support::game_data_available() {
        return;
    }
    let state = content_state(80, 2, 12);
    let unknown = CHATNPC_DIALOGUE.replace("p_pausebutton;", "unknown_chat_command;");
    let graph = content_gate_graph_with_dialogue(VARROCK, false, Some(&unknown));
    assert!(!content_crossing_tiles(
        &graph,
        &state,
        2050,
        tile(3263, 3405),
        tile(3264, 3405)
    ));

    let close_hook = format!("{CHATNPC_DIALOGUE}\n[if_close,npcchat]\nunknown_close_command;\n");
    let graph = content_gate_graph_with_dialogue(VARROCK, false, Some(&close_hook));
    assert!(!content_crossing_tiles(
        &graph,
        &state,
        2050,
        tile(3263, 3405),
        tile(3264, 3405)
    ));

    let mutating_split = CHATNPC_DIALOGUE.replace(
        "if_openchat(npcchat);",
        "split_init(~mutating_split_arg(1), 380, 4, q8_full);\nif_openchat(npcchat);",
    )
        + "\n[proc,mutating_split_arg](int $unused)\ninv_del(inv, ethenea, 1);\n";
    let graph = content_gate_graph_with_dialogue(VARROCK, false, Some(&mutating_split));
    assert!(!content_crossing_tiles(
        &graph,
        &state,
        2050,
        tile(3263, 3405),
        tile(3264, 3405)
    ));
}

#[test]
fn changed_varrock_search_does_not_gain_an_unconditional_entry() {
    if !api::test_support::game_data_available() {
        return;
    }
    let script = VARROCK.replace("inv_del(inv, ethenea, 1)", "inv_del(inv, ethenea, 2)");
    let graph = content_gate_graph(&script, false);
    let eastbound: Vec<_> = graph
        .edges
        .iter()
        .filter(|edge| edge.loc_id == 2050 && edge.takeoff == Some(tile(3263, 3405)))
        .collect();
    assert!(!eastbound.is_empty(), "the old direct windows remain");
    assert!(eastbound.iter().all(|edge| edge.quest_gates.is_some()));
}

#[test]
fn shipyard_interface_close_proof_is_lost_after_a_command_or_yield() {
    if !api::test_support::game_data_available() {
        return;
    }
    for prefix in [
        "p_delay(0);",
        "if_openchat(chat);",
        "if (map_members = true) { if_openchat(chat); }",
    ] {
        let script = SHIPYARD.replace("if_close;", &format!("{prefix} if_close;"));
        let graph = content_gate_graph(&script, true);
        let direct = content_state(80, 2, 14);
        assert!(
            !content_crossing(&graph, &direct, 2438, 3438, true),
            "{prefix}"
        );
        assert!(content_crossing(&graph, &direct, 2438, 3438, false));
    }
}
