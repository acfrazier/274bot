use super::*;
use crate::command::OperatorCommand;
use crate::command::{CombatCommand, PreferencesCommand};
use crate::pref_test_session::{open_ready_session, scratch_root, submit_and_wait};
use crate::Setting;

#[test]
fn serde_default_and_absent_friendly_targets_key_preserve_backward_compatibility() {
    let empty_cfg: FriendlyTargetConfig =
        serde_json::from_str("{}").expect("deserialize empty JSON object");
    assert!(empty_cfg.treat_vault_profiles_as_friendly());
    assert!(empty_cfg.extra_friendly_names().is_empty());

    let dirty_cfg: FriendlyTargetConfig =
        serde_json::from_str(r#"{"extra_friendly_names":["  Alice_1 ","ALICE 1","  Bob  "]}"#)
            .expect("deserialize partial friendly_targets");
    assert!(dirty_cfg.treat_vault_profiles_as_friendly());
    assert_eq!(dirty_cfg.extra_friendly_names(), &["alice_1", "bob"]);

    let root_dir = scratch_root("fresh-store");
    let session = open_ready_session(&root_dir);
    let loaded = session.friendly_target_config();
    assert!(loaded.treat_vault_profiles_as_friendly());
    assert!(loaded.extra_friendly_names().is_empty());
    let _ = std::fs::remove_dir_all(&root_dir);
}

#[test]
fn operator_commands_toggle_vault_lockout_and_add_remove_normalized_extra_friendlies() {
    let root_dir = scratch_root("commands");
    let mut session = open_ready_session(&root_dir);

    submit_and_wait_friendly(
        &mut session,
        OperatorCommand::Preferences(PreferencesCommand::Combat(
            CombatCommand::SetTreatVaultProfilesAsFriendly(false),
        )),
    );
    assert!(!session
        .friendly_target_config()
        .treat_vault_profiles_as_friendly());

    session.stage_extra_friendly_name("  Wildy_Ally  ");
    submit_and_wait_friendly(
        &mut session,
        OperatorCommand::Preferences(PreferencesCommand::Combat(
            CombatCommand::AddExtraFriendlyName,
        )),
    );
    session.stage_extra_friendly_name("wildy ally");
    submit_and_wait_friendly(
        &mut session,
        OperatorCommand::Preferences(PreferencesCommand::Combat(
            CombatCommand::AddExtraFriendlyName,
        )),
    );
    session.stage_extra_friendly_name("Second Friend");
    submit_and_wait_friendly(
        &mut session,
        OperatorCommand::Preferences(PreferencesCommand::Combat(
            CombatCommand::AddExtraFriendlyName,
        )),
    );
    assert_eq!(
        session.friendly_target_config().extra_friendly_names(),
        &["wildy_ally", "second friend"]
    );

    session.stage_extra_friendly_name("WILDY ALLY");
    submit_and_wait_friendly(
        &mut session,
        OperatorCommand::Preferences(PreferencesCommand::Combat(
            CombatCommand::RemoveExtraFriendlyName,
        )),
    );
    assert_eq!(
        session.friendly_target_config().extra_friendly_names(),
        &["second friend"]
    );
    let _ = std::fs::remove_dir_all(&root_dir);
}

fn submit_and_wait_friendly(session: &mut crate::OperatorSession<()>, command: OperatorCommand) {
    submit_and_wait(session, command, Setting::FriendlyTargets);
}
