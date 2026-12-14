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
