use super::super::path_source::load_quester_path_document;
use super::*;

fn parse_bundled(id: &str) -> PathDocument {
    load_quester_path_document(id)
        .expect("bundled quest path")
        .0
}

#[test]
fn seed_mode_parses_none_kit_and_exec() {
    assert_eq!(QuesterSeedMode::parse("").unwrap(), QuesterSeedMode::None);
    assert_eq!(
        QuesterSeedMode::parse("none").unwrap(),
        QuesterSeedMode::None
    );
    assert_eq!(QuesterSeedMode::parse("kit").unwrap(), QuesterSeedMode::Kit);
    assert_eq!(
        QuesterSeedMode::parse("EXEC").unwrap(),
        QuesterSeedMode::Exec
    );
    assert!(QuesterSeedMode::parse("bogus").is_err());
}

#[test]
fn exec_mode_seeds_goblin_mail_and_kit_mode_does_not() {
    let gobdip = parse_bundled("gobdip");
    assert!(bank_seed_commands(&gobdip, QuesterSeedMode::None).is_empty());
    let kit = bank_seed_commands(&gobdip, QuesterSeedMode::Kit);
    assert!(kit.contains(&"givebank coins 100".to_owned()));
    assert!(!kit.iter().any(|cmd| cmd.contains("goblin_armour")));
    let exec = bank_seed_commands(&gobdip, QuesterSeedMode::Exec);
    assert!(exec.contains(&"givebank goblin_armour 3".to_owned()));
}

#[test]
fn kit_mode_seeds_doric_pickaxe_and_vampire_loadout() {
    let doric = parse_bundled("doric");
    let doric_kit = bank_seed_commands(&doric, QuesterSeedMode::Kit);
    assert!(doric_kit.contains(&"givebank bronze_pickaxe 1".to_owned()));

    let vampire = parse_bundled("vampire");
    let vampire_kit = bank_seed_commands(&vampire, QuesterSeedMode::Kit);
    assert!(vampire_kit.contains(&"givebank rune_scimitar 1".to_owned()));
    assert!(vampire_kit
        .iter()
        .any(|cmd| cmd.starts_with("givebank coins ")));
}

#[test]
fn prereq_seed_vars_covers_transitive_quests_and_quest_points() {
    let Ok(selected) = api::game_data::for_revision(api::selected::ClientRevision::R289) else {
        return;
    };

    let priestperil = parse_bundled("priestperil");
    assert!(
        prereq_seed_vars(&priestperil, &selected, QuesterSeedMode::None)
            .unwrap()
            .is_empty()
    );
    let pp_vars = prereq_seed_vars(&priestperil, &selected, QuesterSeedMode::Exec).unwrap();
    assert!(
        pp_vars.iter().any(|(v, _)| v == "runemysteries"),
        "expected runemysteries prereq in {pp_vars:?}"
    );

    let regicide = parse_bundled("regicide");
    let reg_vars = prereq_seed_vars(&regicide, &selected, QuesterSeedMode::Exec).unwrap();
    for expected in ["upass", "biohazard", "elenaquest"] {
        assert!(
            reg_vars.iter().any(|(v, _)| v == expected),
            "expected transitive prereq {expected} in {reg_vars:?}"
        );
    }

    let legends = parse_bundled("legends");
    let leg_vars = prereq_seed_vars(&legends, &selected, QuesterSeedMode::Exec).unwrap();
    assert!(
        leg_vars.iter().any(|(v, val)| v == "qp" && *val >= 107),
        "expected qp >= 107 in {leg_vars:?}"
    );
}

#[test]
fn regicide_resolves_fallback_start_anchor() {
    let regicide = parse_bundled("regicide");
    let tile = super::super::anchors::quester_path_start_anchor(&regicide)
        .expect("regicide fallback anchor");
    assert_eq!((tile.x, tile.z, tile.level), (2578, 3293, 1));
}

#[test]
fn every_solo_289_path_resolves_anchor_and_prereq_seeds() {
    let selected = api::game_data::for_revision(api::selected::ClientRevision::R289).ok();
    let index_path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../script/paths/289/index.json");
    let raw: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&index_path).expect("read bundled 289 index.json"))
            .expect("parse 289 index.json");
    let entries = raw["paths"].as_array().expect("paths array");
    let mut checked = 0usize;
    for entry in entries {
        if entry
            .get("unavailable")
            .and_then(serde_json::Value::as_str)
            .is_some()
        {
            continue;
        }
        let id = entry["id"].as_str().expect("path id");
        let Ok((path, _)) = load_quester_path_document(id) else {
            continue;
        };
        if path.partner.is_some() || path.roles.len() != 1 {
            continue;
        }
        super::super::anchors::quester_path_start_anchor(&path)
            .unwrap_or_else(|e| panic!("{id}: anchor failed: {e}"));
        if let Some(selected) = selected.as_ref() {
            prereq_seed_vars(&path, selected, QuesterSeedMode::Exec)
                .unwrap_or_else(|e| panic!("{id}: prereq_seed_vars failed: {e}"));
        }
        checked += 1;
    }
    assert!(
        checked >= 55,
        "expected >= 55 solo 289 paths, checked {checked}"
    );
}
