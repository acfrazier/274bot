use std::process::Command;

use api_read::snapshot::WorldTile;
use nav_bake::pack::{encode_with_atlas, SidecarSections};
use nav_planner::collision::{pack_walk, WorldCollision};
use nav_planner::reachability::ReachabilityAtlas;
use nav_planner::transport::TransportGraphBuilder;

fn fixture_pack(sidecars: SidecarSections<'_>) -> Vec<u8> {
    let (walk, blocked) = pack_walk(&[0_u32; 8]);
    let collision = WorldCollision {
        origin: WorldTile {
            x: 3200,
            z: 3200,
            level: 0,
        },
        width: 2,
        height: 1,
        walk,
        blocked,
        flags: None,
    };
    let atlas = ReachabilityAtlas::unlabeled(&collision).expect("two-tile collision is valid");
    encode_with_atlas(
        &collision,
        &TransportGraphBuilder::default(),
        &[],
        &atlas,
        sidecars,
    )
    .expect("encode the section inspection fixture")
}

#[test]
fn sections_inspection_and_against_report_embedded_sidecars() {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "274bot-nav-pack-sections-{}-{unique}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let baseline = root.join("baseline.navpack");
    let current = root.join("current.navpack");
    std::fs::write(&baseline, fixture_pack(SidecarSections::default())).unwrap();
    std::fs::write(
        &current,
        fixture_pack(SidecarSections {
            reach: Some(b"reach-v1-body"),
            canlight: Some(b"canlight-v1-body"),
            pois: Some(b"pois-v1-body"),
        }),
    )
    .unwrap();

    let inspected = Command::new(env!("CARGO_BIN_EXE_nav-pack"))
        .arg("--sections")
        .arg(&current)
        .output()
        .unwrap();
    assert!(inspected.status.success());
    let inspected = String::from_utf8(inspected.stdout).unwrap();
    for id in ["REAC", "LITE", "POIS"] {
        assert!(
            inspected
                .lines()
                .any(|line| line.starts_with(&format!("{id} version=1 flags=0x0000 "))),
            "missing optional {id} row in {inspected}"
        );
    }

    let compared = Command::new(env!("CARGO_BIN_EXE_nav-pack"))
        .arg("--sections")
        .arg(&current)
        .arg("--against")
        .arg(&baseline)
        .output()
        .unwrap();
    assert!(compared.status.success());
    let compared = String::from_utf8(compared.stdout).unwrap();
    for id in ["REAC", "LITE", "POIS"] {
        assert!(
            compared
                .lines()
                .any(|line| line.starts_with(&format!("added {id} version=1 flags=0x0000 "))),
            "missing added {id} row in {compared}"
        );
    }

    std::fs::remove_dir_all(root).unwrap();
}
