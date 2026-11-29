use super::*;
use client::config::{LocType, NpcType};
use nav_planner::map::formats::MAX_POIS;
use nav_planner::map::poi::CapabilityEvidence;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "navpois-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(path.join("pack")).unwrap();
        std::fs::create_dir_all(path.join("maps")).unwrap();
        std::fs::create_dir_all(path.join("scripts")).unwrap();
        Self(path)
    }
    fn write(&self, rel: &str, text: &str) {
        let path = self.0.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, text).unwrap();
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn npc(id: i32, name: &str, ops: &[&str]) -> NpcType {
    let mut row = NpcType {
        id,
        name: name.into(),
        ..NpcType::default()
    };
    row.op = ops.iter().map(|op| Some((*op).into())).collect();
    row
}

fn loc(id: i32, name: &str, ops: &[&str]) -> LocType {
    let mut row = LocType {
        id,
        name: name.into(),
        width: 1,
        length: 1,
        active: true,
        ..LocType::default()
    };
    row.op = ops.iter().map(|op| Some((*op).into())).collect();
    row
}

fn produce(root: &Path, npcs: &[NpcType], locs: &[LocType]) -> ProducedPois {
    produce_navpois(&ProduceRequest {
        revision: 289,
        content_root: root,
        npcs,
        locs,
    })
    .unwrap()
}

fn decode(bytes: &[u8]) -> ServicePois {
    ServicePois::decode_navpois(bytes).unwrap()
}

fn bank_tree() -> Fixture {
    let fix = Fixture::new();
    fix.write(
        "pack/npc.pack",
        "1036=werewolfbanker\n902=magearena_banker\n",
    );
    fix.write(
        "pack/loc.pack",
        "3193=loc_3193\n3194=duel_chestopen\n2693=thbankchest\n4483=castlewars_bankchest\n",
    );
    fix.write(
        "scripts/interface_bank/configs/banker.npc",
        "[werewolfbanker]\nname=Banker\nop1=Talk-to\nop3=Bank\ncategory=bank_teller\n",
    );
    fix.write(
        "scripts/areas/area_mage_arena/configs/mage_arena.npc",
        "[magearena_banker]\nname=Gundai\nop1=Talk-to\n",
    );
    fix.write(
        "scripts/interface_bank/scripts/banker.rs2",
        "[opnpc3,_bank_teller] @openbank;\n[label,openbank]\n%bankcert = 0;\n",
    );
    fix.write(
        "scripts/areas/area_mage_arena/scripts/gundai.rs2",
        "[opnpc1,magearena_banker]\n~chatplayer(\"hi\");\ndef_int $choice = ~p_choice2(\"bank\", 1, \"no\", 2);\nif ($choice = 2) {\n    return;\n}\n@openbank;\n",
    );
    fix.write(
        "scripts/minigames/game_duelarena/scripts/misc_locs.rs2",
        "[oploc1,loc_3193]\n~open_chest(duel_chestopen);\n[oploc2,duel_chestopen]\n@openbank;\n",
    );
    fix.write(
        "scripts/general_use/scripts/chests.rs2",
        "[proc,open_chest](loc $other_chest)\nloc_change($other_chest, 300);\n",
    );
    fix.write(
        "scripts/areas/area_alkharid/scripts/shantay_chest.rs2",
        "[oploc1,thbankchest]\nif (map_members = ^false) {\n    return;\n}\n@openbank;\n",
    );
    fix.write(
        "scripts/minigames/game_castlewars/scripts/castlewars_bank.rs2",
        "[oploc1,castlewars_bankchest] @openbank;\n",
    );
    fix.write(
        "maps/m54_54.jm2",
        "==== MAP ====\n1 58 23 f2\n==== LOC ====\n==== NPC ====\n0 58 23: 1036\n0 58 25: 1036\n",
    );
    fix.write(
        "maps/m39_73.jm2",
        "==== MAP ====\n==== LOC ====\n==== NPC ====\n0 38 42: 902\n",
    );
    fix.write(
        "maps/m52_51.jm2",
        "==== MAP ====\n==== LOC ====\n0 53 5: 3193 10 2\n==== NPC ====\n",
    );
    fix.write(
        "maps/m51_48.jm2",
        "==== MAP ====\n==== LOC ====\n0 45 16: 2693 10 3\n==== NPC ====\n",
    );
    fix.write(
        "maps/m38_48.jm2",
        "==== MAP ====\n==== LOC ====\n0 12 19: 4483 10 3\n==== NPC ====\n",
    );
    fix.write(
        "maps/labels.txt",
        "=Lumbridge,3239,3233,1\n=Kingdom Of/Misthalin,3217,3321,2\n",
    );
    fix
}

#[test]
fn canifis_bankers_keep_server_game_plane_zero() {
    let fix = bank_tree();
    let produced = produce(
        &fix.0,
        &[
            npc(1036, "Banker", &["Talk-to", "", "Bank"]),
            npc(902, "Gundai", &["Talk-to"]),
        ],
        &[
            loc(3193, "Closed chest", &["Open"]),
            loc(3194, "Open chest", &["", "Bank", "Shut"]),
            loc(2693, "Shantay chest", &["Open"]),
            loc(4483, "Bank chest", &["Use"]),
        ],
    );
    let doc = decode(&produced.bytes);
    let canifis: Vec<_> = doc
        .records
        .as_slice()
        .iter()
        .filter(|row| row.key.entity == EntityKind::Npc && row.key.id == 1036)
        .collect();
    assert_eq!(canifis.len(), 2);
    assert!(canifis.iter().all(|row| {
        matches!(row.key.source, SourceSpace::ServerGame { plane: 0 })
            && row.effective_plane == 0
            && row.kind == PoiKind::Bank
    }));
    assert_eq!(canifis[0].key.x, 3514);
    assert_eq!(canifis[0].key.z, 3479);
    assert_eq!(canifis[1].key.z, 3481);
}

#[test]
fn gundai_shantay_duel_and_castle_wars_are_source_service() {
    let fix = bank_tree();
    let doc = decode(
        &produce(
            &fix.0,
            &[
                npc(1036, "Banker", &["Talk-to", "", "Bank"]),
                npc(902, "Gundai", &["Talk-to"]),
            ],
            &[
                loc(3193, "Closed chest", &["Open"]),
                loc(3194, "Open chest", &["", "Bank", "Shut"]),
                loc(2693, "Shantay chest", &["Open"]),
                loc(4483, "Bank chest", &["Use"]),
            ],
        )
        .bytes,
    );
    let gundai = doc
        .records
        .as_slice()
        .iter()
        .find(|row| row.key.entity == EntityKind::Npc && row.key.id == 902)
        .unwrap();
    assert_eq!(gundai.key.x, 2534);
    assert_eq!(gundai.key.z, 4714);
    assert!(gundai.evidence.as_slice().iter().any(|ev| matches!(
        ev,
        CapabilityEvidence::SourceService {
            eligibility: Eligibility::Conditional,
            trigger: ServiceTrigger::Dialogue,
            ..
        }
    )));
    let shantay = doc
        .records
        .as_slice()
        .iter()
        .find(|row| row.key.entity == EntityKind::Loc && row.key.id == 2693)
        .unwrap();
    assert!(shantay.evidence.as_slice().iter().any(|ev| matches!(
        ev,
        CapabilityEvidence::SourceService {
            eligibility: Eligibility::Conditional,
            ..
        }
    )));
    let duel = doc
        .records
        .as_slice()
        .iter()
        .find(|row| row.key.entity == EntityKind::Loc && row.key.id == 3193)
        .unwrap();
    assert!(duel.evidence.as_slice().iter().any(|ev| matches!(
        ev,
        CapabilityEvidence::SourceService {
            trigger: ServiceTrigger::LocVariant { definition: 3194 },
            eligibility: Eligibility::Conditional,
            ..
        }
    )));
    assert!(doc
        .records
        .as_slice()
        .iter()
        .any(|row| row.key.entity == EntityKind::Loc && row.key.id == 4483));
    assert!(!doc
        .records
        .as_slice()
        .iter()
        .any(|row| row.key.entity == EntityKind::Loc && row.key.id == 3194));
}

#[test]
fn noop_open_chest_is_not_a_bank_variant() {
    let fix = Fixture::new();
    fix.write("pack/npc.pack", "1=unused\n");
    fix.write("pack/loc.pack", "3193=loc_3193\n3194=duel_chestopen\n");
    fix.write(
        "scripts/minigames/game_duelarena/scripts/misc_locs.rs2",
        "[oploc1,loc_3193]\n~open_chest(duel_chestopen);\n[oploc2,duel_chestopen]\n@openbank;\n",
    );
    fix.write(
        "scripts/general_use/scripts/chests.rs2",
        "[proc,open_chest](loc $other_chest)\nreturn;\n",
    );
    fix.write(
        "maps/m52_51.jm2",
        "==== MAP ====\n==== LOC ====\n0 53 5: 3193 10 2\n==== NPC ====\n",
    );
    let doc = decode(
        &produce(
            &fix.0,
            &[],
            &[
                loc(3193, "Closed chest", &["Open"]),
                loc(3194, "Open chest", &["", "Bank", "Shut"]),
            ],
        )
        .bytes,
    );
    assert!(
        !doc.records
            .as_slice()
            .iter()
            .any(|row| row.key.entity == EntityKind::Loc && row.key.id == 3193),
        "a no-op open_chest must not invent a closed-chest bank variant"
    );
}

#[test]
fn labels_are_search_anchors_not_walk_targets() {
    let fix = bank_tree();
    let doc = decode(
        &produce(
            &fix.0,
            &[npc(1036, "Banker", &["Talk-to", "", "Bank"])],
            &[],
        )
        .bytes,
    );
    let labels: Vec<_> = doc
        .records
        .as_slice()
        .iter()
        .filter(|row| row.key.entity == EntityKind::Label)
        .collect();
    assert_eq!(labels.len(), 2);
    assert_eq!(labels[0].name.as_str(), "Lumbridge");
    assert_eq!(labels[1].name.as_str(), "Kingdom Of/Misthalin");
    assert!(labels.iter().all(|row| {
        row.walk_target.is_none()
            && matches!(row.key.source, SourceSpace::ServerGame { plane: 0 })
            && matches!(row.kind, PoiKind::Label { .. })
    }));
}

#[test]
fn missing_labels_are_coverage_not_frozen_fallback() {
    let fix = bank_tree();
    std::fs::remove_file(fix.0.join("maps/labels.txt")).unwrap();
    let produced = produce(
        &fix.0,
        &[npc(1036, "Banker", &["Talk-to", "", "Bank"])],
        &[],
    );
    let doc = decode(&produced.bytes);
    assert_eq!(doc.coverage.place_labels, CoverageLevel::Unavailable);
    assert!(doc
        .coverage
        .unresolved
        .as_slice()
        .iter()
        .any(|issue| issue.reason == CoverageReason::MissingLabels));
    assert!(!doc
        .records
        .as_slice()
        .iter()
        .any(|row| row.key.entity == EntityKind::Label));
}

#[test]
fn extra_npc_tokens_are_not_placements() {
    let fix = Fixture::new();
    fix.write("pack/npc.pack", "1=banker1\n");
    fix.write(
        "scripts/interface_bank/scripts/banker.rs2",
        "[opnpc3,banker1] @openbank;\n",
    );
    fix.write(
        "maps/m50_50.jm2",
        "==== MAP ====\n==== NPC ====\n0 1 1: 1 10 1\n0 2 2: 1\n",
    );
    let doc = decode(&produce(&fix.0, &[npc(1, "Banker", &["Talk-to", "", "Bank"])], &[]).bytes);
    let npcs: Vec<_> = doc
        .records
        .as_slice()
        .iter()
        .filter(|row| row.key.entity == EntityKind::Npc)
        .collect();
    assert_eq!(npcs.len(), 1);
    assert_eq!(npcs[0].key.x, 3202);
    assert_eq!(npcs[0].key.z, 3202);
}

#[test]
fn identical_inputs_emit_identical_bytes() {
    let fix = bank_tree();
    let npcs = [npc(1036, "Banker", &["Talk-to", "", "Bank"])];
    let first = produce(&fix.0, &npcs, &[]).bytes;
    let second = produce(&fix.0, &npcs, &[]).bytes;
    assert_eq!(first, second);
    assert!(first.len() > 77);
}

#[test]
fn cheat_scripts_under_test_are_ignored() {
    let fix = Fixture::new();
    fix.write("pack/npc.pack", "1=banker1\n");
    fix.write(
        "scripts/_test/scripts/cheats/cheat_bank.rs2",
        "[opnpc1,banker1] @openbank;\n",
    );
    fix.write(
        "maps/m50_50.jm2",
        "==== MAP ====\n==== NPC ====\n0 1 1: 1\n",
    );
    let doc = decode(&produce(&fix.0, &[npc(1, "Banker", &["Talk-to"])], &[]).bytes);
    assert!(!doc
        .records
        .as_slice()
        .iter()
        .any(|row| row.key.entity == EntityKind::Npc));
}
#[test]
fn record_count_stays_inside_the_shared_limit() {
    const { assert!(MAX_POIS >= 4096) };
}

#[test]
fn bridge_flags_do_not_remap_npc_spawn_planes() {
    let fix = Fixture::new();
    fix.write(
        "maps/m48_61.jm2",
        "==== MAP ====\n1 28 23: f2\n==== NPC ====\n0 28 23: 1\n1 28 23: 1\n",
    );
    let (.., hits, _) = scan_maps(&fix.0, &HashSet::from([1]), &HashSet::new()).unwrap();
    let spawns = &hits[&1];
    assert_eq!(
        spawns
            .iter()
            .map(|hit| (hit.x, hit.z, hit.plane))
            .collect::<Vec<_>>(),
        [(3100, 3927, 0), (3100, 3927, 1)],
    );
    assert!(spawns.iter().all(|hit| hit.link_below));
}

#[test]
fn hunter_tether_defaults_to_wander_plus_two_and_never_below_wander() {
    for (configured, expected) in [(None, 14), (Some(2), 12), (Some(20), 20)] {
        let fix = Fixture::new();
        fix.write("pack/npc.pack", "1=hunter\n");
        fix.write(
            "scripts/configs/hunter.hunt",
            "[aggressive]\ntype=player\ncheck_nottoostrong=off\nfind_newmode=opplayer2\n",
        );
        let maxrange = configured.map_or(String::new(), |value| format!("maxrange={value}\n"));
        fix.write(
            "scripts/configs/hunter.npc",
            &format!("[hunter]\nhuntmode=aggressive\nhuntrange=5\nwanderrange=12\n{maxrange}"),
        );
        let mut hunter = npc(1, "Hunter", &["Attack"]);
        hunter.vislevel = 54;
        let inputs =
            collect_hunter_inputs(&fix.0, &[hunter], &HashSet::new(), &HashSet::new()).unwrap();
        assert_eq!(inputs.definitions[0].maxrange, expected);
    }
}

#[test]
fn hunter_range_resolves_integer_constants_and_fails_closed() {
    let hunter = || {
        let mut row = npc(1, "Hunter", &["Attack"]);
        row.vislevel = 54;
        row
    };
    let fix = Fixture::new();
    fix.write("pack/npc.pack", "1=hunter\n");
    fix.write(
        "scripts/configs/hunter.hunt",
        "[aggressive]\ntype=player\ncheck_nottoostrong=off\nfind_newmode=opplayer2\n",
    );
    fix.write(
        "scripts/configs/eggs.constant",
        "^waterbirth_egg_hunt_radius = 1\n^wander = 4\n",
    );
    fix.write(
        "scripts/configs/hunter.npc",
        "[hunter]\nhuntmode=aggressive\nhuntrange=^waterbirth_egg_hunt_radius\nwanderrange=^wander\n",
    );
    let inputs = collect_hunter_inputs(&fix.0, &[hunter()], &HashSet::new(), &HashSet::new())
        .expect("a defined integer constant is the range");
    assert_eq!(inputs.definitions[0].huntrange, 1);
    assert_eq!(inputs.definitions[0].wanderrange, 4);

    fix.write(
        "scripts/configs/hunter.npc",
        "[hunter]\nhuntmode=aggressive\nhuntrange=^missing\n",
    );
    let missing = collect_hunter_inputs(&fix.0, &[hunter()], &HashSet::new(), &HashSet::new())
        .expect_err("a missing constant is not zero");
    assert!(
        missing.contains("undefined huntrange constant ^missing"),
        "{missing}"
    );

    fix.write(
        "scripts/configs/other.constant",
        "^waterbirth_egg_hunt_radius = 9\n",
    );
    fix.write(
        "scripts/configs/hunter.npc",
        "[hunter]\nhuntmode=aggressive\nhuntrange=^waterbirth_egg_hunt_radius\n",
    );
    let ambiguous = collect_hunter_inputs(&fix.0, &[hunter()], &HashSet::new(), &HashSet::new())
        .expect_err("two values for one name are not a choice");
    assert!(
        ambiguous.contains("ambiguous huntrange constant ^waterbirth_egg_hunt_radius"),
        "{ambiguous}"
    );
}

#[test]
fn hunter_move_restriction_follows_the_engine_names_and_fails_closed() {
    for (setting, expected) in [
        ("", Some(MoveRestrict::Normal)),
        (
            "moverestrict=blocked+normal\n",
            Some(MoveRestrict::BlockedNormal),
        ),
        ("moverestrict=blocked\n", Some(MoveRestrict::Blocked)),
        ("moverestrict=indoors\n", Some(MoveRestrict::Indoors)),
        ("moverestrict=outdoors\n", Some(MoveRestrict::Outdoors)),
        ("moverestrict=passthru\n", Some(MoveRestrict::Passthru)),
        ("moverestrict=nomove\n", Some(MoveRestrict::Nomove)),
        ("moverestrict=swim\n", None),
    ] {
        let fix = Fixture::new();
        fix.write("pack/npc.pack", "1=hunter\n");
        fix.write(
            "scripts/configs/hunter.hunt",
            "[aggressive]\ntype=player\ncheck_nottoostrong=off\nfind_newmode=opplayer2\n",
        );
        fix.write(
            "scripts/configs/hunter.npc",
            &format!("[hunter]\nhuntmode=aggressive\nhuntrange=5\n{setting}"),
        );
        let mut hunter = npc(1, "Hunter", &["Attack"]);
        hunter.vislevel = 54;
        let inputs = collect_hunter_inputs(&fix.0, &[hunter], &HashSet::new(), &HashSet::new());
        match expected {
            Some(restrict) => {
                let definition = &inputs.unwrap().definitions[0];
                assert_eq!(definition.move_restrict, restrict, "{setting:?}");
                assert_eq!(definition.stationary(), restrict == MoveRestrict::Nomove);
            }
            None => assert!(
                inputs
                    .unwrap_err()
                    .contains("unsupported moverestrict=swim"),
                "an unknown strategy must not bake as NORMAL"
            ),
        }
    }
}

#[test]
fn hunter_attack_styles_follow_reachable_mode_changes_and_calls() {
    let fix = Fixture::new();
    fix.write(
        "pack/npc.pack",
        "1=switcher\n2=plain\n3=category_hunter\n4=queue_only\n5=timer_only\n6=dynamic_mode\n",
    );
    fix.write(
        "scripts/configs/hunters.hunt",
        "[aggressive]\ntype=player\nfind_newmode=opplayer2\n",
    );
    fix.write(
        "scripts/configs/hunters.npc",
        "[switcher]\nhuntmode=aggressive\nhuntrange=1\n\
         [plain]\nhuntmode=aggressive\nhuntrange=1\n\
         [category_hunter]\nhuntmode=aggressive\nhuntrange=1\ncategory=ranger\n\
         [queue_only]\nhuntmode=aggressive\nhuntrange=1\n\
         [timer_only]\nhuntmode=aggressive\nhuntrange=1\n\
         [dynamic_mode]\nhuntmode=aggressive\nhuntrange=1\n",
    );
    fix.write(
        "scripts/areas/style.rs2",
        "[ai_opplayer2,switcher]\n~select_style;\n\
         [proc,select_style]\ngosub(set_ap);\n\
         [proc,set_ap]\nnpc_setmode ( applayer2 );\n\
         [ai_applayer2,switcher]\n@switch_back;\n\
         [label,switch_back]\nnpc_setmode(opplayer2);\n\
         [ai_opplayer2,plain]\nmes(\"npc_setmode(applayer2) ~unused_style() @unused_label\");\n\
         // npc_setmode(applayer2)\n\
         [proc,unused_style]\nnpc_setmode(applayer2);\n\
         [label,unused_label]\nnpc_setmode(applayer2);\n\
         [ai_opplayer2,_ranger]\nnpc_setmode(applayer2);\n\
         [ai_queue2,queue_only]\nnpc_setmode(applayer2);\n\
         [ai_timer,timer_only]\n~timer_switch;\n\
         [proc,timer_switch]\nnpc_setmode(applayer2);\n\
         [ai_queue1,dynamic_mode]\nnpc_setmode(%unresolved_mode);\n",
    );

    let mut switcher = npc(1, "Switcher", &[]);
    switcher.vislevel = 10;
    let mut plain = npc(2, "Plain", &[]);
    plain.vislevel = 10;
    let mut category_hunter = npc(3, "Category", &[]);
    category_hunter.vislevel = 10;
    let mut queue_only = npc(4, "Queue", &[]);
    queue_only.vislevel = 10;
    let mut timer_only = npc(5, "Timer", &[]);
    timer_only.vislevel = 10;
    let mut dynamic_mode = npc(6, "Dynamic", &[]);
    dynamic_mode.vislevel = 10;
    let inputs = collect_hunter_inputs(
        &fix.0,
        &[
            switcher,
            plain,
            category_hunter,
            queue_only,
            timer_only,
            dynamic_mode,
        ],
        &HashSet::new(),
        &HashSet::new(),
    )
    .unwrap();
    let styles = |id| {
        inputs
            .definitions
            .iter()
            .find(|definition| definition.id == id)
            .unwrap()
            .attack_styles
    };

    assert_eq!(
        styles("switcher"),
        HunterAttackStyles {
            melee: true,
            ap: true,
        },
        "follow the initial AI block, its script procedure, the gosub, and the next mode"
    );
    assert_eq!(
        styles("plain"),
        HunterAttackStyles {
            melee: true,
            ap: false,
        },
        "ignore setter text in strings, comments, and unreachable procedures"
    );
    assert_eq!(
        styles("category_hunter"),
        HunterAttackStyles {
            melee: true,
            ap: true,
        },
        "include the configured category AI block"
    );
    assert_eq!(
        styles("queue_only"),
        HunterAttackStyles {
            melee: true,
            ap: true,
        },
        "include queue AI roots for the NPC"
    );
    assert_eq!(
        styles("timer_only"),
        HunterAttackStyles {
            melee: true,
            ap: true,
        },
        "follow the timer AI root and its called procedure"
    );
    assert_eq!(
        styles("dynamic_mode"),
        HunterAttackStyles {
            melee: true,
            ap: true,
        },
        "retain both styles for unresolved dynamic modes"
    );
}

#[test]
fn hunter_attack_styles_include_styles_of_all_ai_roots() {
    let fix = Fixture::new();
    fix.write("pack/npc.pack", "1=ap_root_only\n");
    fix.write(
        "scripts/configs/hunters.hunt",
        "[idle]\ntype=player\nfind_newmode=none\n",
    );
    fix.write(
        "scripts/configs/hunters.npc",
        "[ap_root_only]\nhuntmode=idle\nhuntrange=1\n",
    );
    fix.write(
        "scripts/areas/style.rs2",
        "[ai_applayer2,ap_root_only]\nmes(\"no mode change\");\n",
    );

    let mut target = npc(1, "AP root only", &[]);
    target.vislevel = 10;
    let inputs =
        collect_hunter_inputs(&fix.0, &[target], &HashSet::new(), &HashSet::new()).unwrap();
    let styles = inputs.definitions[0].attack_styles;

    assert_eq!(
        styles,
        HunterAttackStyles {
            melee: false,
            ap: true,
        },
        "the AI root's mode contributes even without a mode-change call"
    );
}

#[test]
fn hunter_attack_styles_follow_global_ai_fallbacks() {
    let fix = Fixture::new();
    fix.write("pack/npc.pack", "1=global_hunter\n");
    fix.write(
        "scripts/configs/hunters.hunt",
        "[aggressive]\ntype=player\nfind_newmode=opplayer2\n",
    );
    fix.write(
        "scripts/configs/hunters.npc",
        "[global_hunter]\nhuntmode=aggressive\nhuntrange=1\n",
    );
    fix.write(
        "scripts/areas/style.rs2",
        "[ai_queue2,_]\n~global_style;\n\
         [proc,global_style]\nnpc_setmode(applayer2);\n",
    );
    let mut target = npc(1, "Global hunter", &[]);
    target.vislevel = 10;
    let inputs =
        collect_hunter_inputs(&fix.0, &[target], &HashSet::new(), &HashSet::new()).unwrap();
    assert_eq!(
        inputs.definitions[0].attack_styles,
        HunterAttackStyles {
            melee: true,
            ap: true,
        },
        "global AI callbacks can switch a hunter without a type or category handler"
    );
}

#[test]
#[ignore = "NAV_CONTENT_ROOT required; absence fails"]
fn hunter_attack_styles_cover_real_content_mode_switchers() {
    let root =
        PathBuf::from(std::env::var_os("NAV_CONTENT_ROOT").expect("NAV_CONTENT_ROOT required"));
    let mut tree = load_script_tree(&root).unwrap();
    load_unpacked_zone_configs(&root, &mut tree).unwrap();
    bind_pack_ids(&mut tree.npc_cfg, &pack_ids(&root, "npc.pack"));
    let blocks = index_script_blocks(&tree.files);
    let ai_blocks = index_hunter_ai_blocks(&tree.files);
    let mut mixed = Vec::new();
    for (alias, config) in &tree.npc_cfg {
        if config.packed_id.is_none() {
            continue;
        }
        let Some(mode_name) = config.huntmode.as_deref() else {
            continue;
        };
        let mode = tree
            .hunt_cfg
            .get(mode_name)
            .expect("hunter mode must exist");
        if !mode
            .hunt_type
            .as_deref()
            .is_some_and(|kind| kind.eq_ignore_ascii_case("player"))
        {
            continue;
        }
        let styles = collect_hunter_attack_styles(
            alias,
            config.category.as_deref(),
            mode.find_newmode.as_deref().unwrap_or("none"),
            &blocks,
            &ai_blocks,
        );
        if styles.melee && styles.ap {
            mixed.push(alias.as_str());
        }
    }
    mixed.sort_unstable();
    for required in [
        "elvarg",
        "horror_dagganoth_jr",
        "horror_dagganoth_jr_darker",
        "horror_dagganoth_jr_lighter",
        "melzar_the_mad",
    ] {
        assert!(
            mixed.contains(&required),
            "{required} must retain both attack styles"
        );
    }
    eprintln!("hunter_mixed_attack_styles={}", mixed.join(","));
}
