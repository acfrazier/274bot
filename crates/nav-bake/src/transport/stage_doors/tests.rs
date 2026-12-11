use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use api_read::game_data::decode_quest_identity;
use api_read::obj_names::LocDefs;
use api_read::prereq_knowledge::Observation;
use api_read::quest_progress::{EvidenceProvider, EvidenceStamp};
use api_read::selected::{FactKey, InclusiveRange, QuestGate, RunKey, StageWindow};
use api_read::snapshot::WorldTile;
use client_data::config::LocType;
use nav_planner::quest_gates::{QuestEvidence, QuestGates};
use nav_planner::router::{find_with, FindOptions, RouteError};
use nav_planner::transport::{DoorDir, TransportKind};
use nav_planner::world::NavWorld;
use nav_planner::WorldState;

use crate::collision::bake_from_maps;
use crate::pack::encode;
use crate::transport::{derive, BakeInputs, QuestSource};

struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "274bot-stage-doors-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        fs::create_dir_all(&dir).expect("create scratch dir");
        Self(dir)
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_file(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, content).expect("write fixture file");
}

fn write_legends_door_content(root: &Path) {
    write_file(
        root,
        "pack/loc.pack",
        "980=wall\n2896=legendsguilddoorl\n2897=legendsguilddoorr\n2898=inac_legendsguilddoorl\n2899=inac_legendsguilddoorr\n",
    );
    write_file(root, "pack/varp.pack", "139=legendsquest\n");
    write_file(root, "pack/obj.pack", "");
    write_file(
        root,
        "scripts/engine.constant",
        "^true = 1\n^false = 0\n^left = 0\n^right = 1\n",
    );
    write_file(
        root,
        "scripts/general/configs/quest.constant",
        "^legends_complete = 75\n",
    );
    write_file(
        root,
        "scripts/quests/quest_legends/configs/quest_legends.constant",
        "^legends_not_started = 0\n^legends_returned_to_radimus = 50\n",
    );
    write_file(
        root,
        "scripts/quests/quest_legends/configs/quest_legends.loc",
        "[legendsguilddoorl]\nactive=yes\nop1=Open\ncategory=double_door_open_and_close_left\nparam=next_loc_stage,inac_legendsguilddoorl\n\n[legendsguilddoorr]\nactive=yes\nop1=Open\ncategory=double_door_open_and_close_right\nparam=next_loc_stage,inac_legendsguilddoorr\n",
    );
    write_file(
        root,
        "scripts/doors/scripts/door_procs.rs2",
        "[proc,check_axis](coord $coord, coord $loc_coord, int $angle)(boolean)\nreturn(true);\n\n[proc,open_and_close_double_door2](boolean $entering, int $side, synth $sound)\np_delay(0);\n",
    );
    write_file(
        root,
        "scripts/quests/quest_legends/scripts/legends_door.rs2",
        "[oploc1,legendsguilddoorl] @open_legends_door(^left);\n[oploc1,legendsguilddoorr] @open_legends_door(^right);\n\n[label,open_legends_door](int $side)\ndef_boolean $entering = ~check_axis(coord, loc_coord, loc_angle);\nif (%legendsquest >= ^legends_returned_to_radimus | $entering = ^false) {\n    mes(\"You approach the Legends Guild main doors.\");\n    mes(\"You push the huge Legends Guild doors open.\");\n    ~open_and_close_double_door2($entering, $side, door_open);\n} else {\n    ~mesbox(\"You need to complete the 'Legends Guild Quest' before you can enter the Legends Guild.\");\n}\n",
    );
    let mut jm2 = String::from("==== MAP ====\n==== LOC ====\n");
    for lx in 0..64 {
        let id = match lx {
            40 => 2896,
            41 => 2897,
            _ => 980,
        };
        jm2.push_str(&format!("0 {lx} 45: {id} 0 1\n"));
    }
    write_file(root, "maps/m42_52.jm2", &jm2);
}

fn legends_quest_facts() -> api_read::game_data::QuestIdentityFacts {
    let raw = br#"{
      "schema": 2,
      "facts": {
        "rows": [
          {
            "id": "legends",
            "component": "legends",
            "display": "Legends Quest",
            "varp": "legendsquest",
            "varp_id": 139,
            "complete": 75,
            "quest_points": 4,
            "colour_authoritative": true,
            "completion_range": { "min": 75, "max": 75 },
            "completion_range_after_login": { "min": 75, "max": 75 },
            "stage_domain": { "min": 0, "max": 75 },
            "transmission": "not_transmitted",
            "unknown_sides": [],
            "requirements": {
              "qualification": "partial",
              "skills": [],
              "items": [],
              "empty_must_have": true,
              "unknown_as_satisfied": false
            },
            "members": true,
            "kind": "quest",
            "journal_title": "The Legends Quest",
            "journal_script": "scripts/quests/quest_legends/scripts/legends_journal.rs2",
            "completion_domain": [{ "min": 75, "max": 75 }],
            "journal_stage_keys": []
          }
        ]
      }
    }"#;
    decode_quest_identity(raw)
        .expect("decode legends quest row")
        .0
}

fn loc_defs() -> LocDefs {
    let mut locs = Vec::with_capacity(2900);
    for id in 0..=2899 {
        locs.push(LocType {
            id,
            blockwalk: matches!(id, 980 | 2896 | 2897),
            ..LocType::default()
        });
    }
    LocDefs::from_locs(&locs)
}

fn stamp() -> EvidenceStamp {
    EvidenceStamp {
        run: RunKey {
            slot: 1,
            run: 1,
            session: 1,
        },
        tick: 1,
        sequence: 1,
    }
}

struct LegendsStage(InclusiveRange);

impl EvidenceProvider for LegendsStage {
    fn observe_gate(&self, gate: &QuestGate, required_after: EvidenceStamp) -> Option<Observation> {
        let (QuestGate::Window(w) | QuestGate::WindowOrComplete(w)) = gate else {
            return None;
        };
        (w.quest.0.as_ref() == "legends" && w.signal.0.as_ref() == "legendsquest").then(|| {
            Observation {
                truth: w.values.test(&self.0),
                observed: Some(required_after),
            }
        })
    }
}

fn state_at(min: i32, max: i32) -> WorldState {
    let range = InclusiveRange {
        min: Some(min),
        max: Some(max),
    };
    WorldState::empty()
        .with_map_members(true)
        .with_quest_evidence(QuestEvidence::new(Arc::new(LegendsStage(range)), stamp()))
}

#[test]
fn legends_guild_main_doors_bake_stage_50_entry_and_unconditional_exit() {
    let dir = ScratchDir::new("legends-door");
    write_legends_door_content(&dir.0);
    let defs = loc_defs();
    let collision = bake_from_maps(&dir.0.join("maps"), &defs, &HashSet::new()).expect("collision");
    let facts = legends_quest_facts();
    let quests = QuestSource { facts: &facts };
    let (graph, _, _) = derive::derive_transports_with_audit(
        BakeInputs {
            content_root: &dir.0,
            loc_defs: &defs,
            collision: &collision,
            preloaded_doors: None,
            quests: Some(&quests),
            game_data: None,
        },
        None,
    );

    let expected_enter = QuestGates::new([QuestGate::Window(StageWindow {
        quest: FactKey::new("legends"),
        signal: FactKey::new("legendsquest"),
        values: InclusiveRange {
            min: Some(50),
            max: Some(75),
        },
    })])
    .expect("enter gate");

    for loc_id in [2896, 2897] {
        let enter = graph
            .edges
            .iter()
            .find(|e| {
                e.kind == TransportKind::Door && e.loc_id == loc_id && e.dir == Some(DoorDir::N)
            })
            .expect("north entry edge");
        assert!(enter.quest_req.is_empty());
        assert_eq!(enter.quest_gates, Some(expected_enter.clone()));

        let leave = graph
            .edges
            .iter()
            .find(|e| {
                e.kind == TransportKind::Door && e.loc_id == loc_id && e.dir == Some(DoorDir::S)
            })
            .expect("south exit edge");
        assert!(leave.quest_req.is_empty());
        assert_eq!(
            leave.quest_gates, None,
            "leaving Legends Guild ($entering = ^false) must bake ungated"
        );
    }

    let bytes = encode(&collision, &graph, &[]).expect("encode pack");
    let world = NavWorld::from_bytes(&bytes).expect("decode pack");
    let outside = WorldTile {
        x: 2728,
        z: 3372,
        level: 0,
    };
    let inside = WorldTile {
        x: 2728,
        z: 3375,
        level: 0,
    };

    for (min, max) in [(0, 0), (1, 49), (1, 74)] {
        assert_eq!(
            find_with(
                &world.collision,
                &world.graph,
                outside,
                inside,
                FindOptions::default(),
                &state_at(min, max)
            ),
            Err(RouteError::NoPath)
        );
    }
    for (min, max) in [(50, 50), (51, 74), (75, 75)] {
        assert!(
            find_with(
                &world.collision,
                &world.graph,
                outside,
                inside,
                FindOptions::default(),
                &state_at(min, max)
            )
            .is_ok(),
            "stage [{min}, {max}] must enter Legends Guild"
        );
    }
    assert!(
        find_with(
            &world.collision,
            &world.graph,
            inside,
            outside,
            FindOptions::default(),
            &state_at(0, 0)
        )
        .is_ok(),
        "leaving Legends Guild must succeed unconditionally even at stage 0"
    );
}
