use super::*;
use crate::command::OperatorCommand;
use crate::command::{CombatCommand, PreferencesCommand};
use crate::pref_test_session::{open_ready_session, scratch_root, submit_and_wait};
use crate::Setting;

#[test]
fn absent_empty_and_partial_members_read_as_the_legacy_engine() {
    let empty: CombatEnginePreference =
        serde_json::from_str("{}").expect("deserialize empty JSON object");
    assert_eq!(empty, CombatEnginePreference::default());
    assert_eq!(empty.mode, CombatEngineMode::Legacy);
    assert!(empty.neural_policy_path.is_empty());

    let path_only: CombatEnginePreference =
        serde_json::from_str(r#"{"neural_policy_path":"/models/a.rlg"}"#)
            .expect("deserialize partial combat_engine");
    assert_eq!(path_only.mode, CombatEngineMode::Legacy);
    assert_eq!(path_only.neural_policy_path, "/models/a.rlg");

    let root_dir = scratch_root("combat-engine-fresh");
    let session = open_ready_session(&root_dir);
    assert_eq!(
        session.combat_engine_preference(),
        CombatEnginePreference::default()
    );
    let _ = std::fs::remove_dir_all(&root_dir);
}

#[test]
fn a_blank_neural_policy_path_means_the_bundled_pve_model() {
    let mut preference = CombatEnginePreference {
        mode: CombatEngineMode::Legacy,
        neural_policy_path: "  ".into(),
    };
    assert_eq!(preference.active_neural_policy_path(), None);
    preference.mode = CombatEngineMode::NeuralPolicy;
    assert_eq!(
        preference.active_neural_policy_path(),
        Some(BUNDLED_PVE_POLICY)
    );
    preference.neural_policy_path = " pvp ".into();
    assert_eq!(
        preference.active_neural_policy_path(),
        Some(BUNDLED_PVP_POLICY)
    );
    preference.neural_policy_path = "/models/a.rlg".into();
    assert_eq!(
        preference.active_neural_policy_path(),
        Some("/models/a.rlg")
    );
}

#[test]
fn a_saved_choice_survives_a_reopened_store_with_its_policy_path() {
    let root_dir = scratch_root("combat-engine-roundtrip");
    let saved = CombatEnginePreference {
        mode: if neural_combat_available() {
            CombatEngineMode::NeuralPolicy
        } else {
            CombatEngineMode::Legacy
        },
        neural_policy_path: "/models/duel-v3.rlg".into(),
    };
    {
        let mut session = open_ready_session(&root_dir);
        session.stage_combat_engine(saved.clone());
        submit_and_wait(
            &mut session,
            OperatorCommand::Preferences(PreferencesCommand::Combat(
                CombatCommand::SetCombatEngine,
            )),
            Setting::CombatEngine,
        );
        assert_eq!(session.combat_engine_preference(), saved);
    }
    let reopened = open_ready_session(&root_dir);
    assert_eq!(reopened.combat_engine_preference(), saved);
    let _ = std::fs::remove_dir_all(&root_dir);
}

#[cfg(not(feature = "neural-combat"))]
#[test]
fn selecting_the_neural_engine_is_refused_without_the_feature() {
    use crate::command::Completion;
    use crate::pref_test_session::BareSurface;
    use crate::Targets;

    let root_dir = scratch_root("combat-engine-refused");
    let mut session = open_ready_session(&root_dir);
    session.stage_combat_engine(CombatEnginePreference {
        mode: CombatEngineMode::NeuralPolicy,
        neural_policy_path: "/models/duel-v3.rlg".into(),
    });
    let request = session
        .submit(
            OperatorCommand::Preferences(PreferencesCommand::Combat(
                CombatCommand::SetCombatEngine,
            )),
            Targets::Application,
            &mut BareSurface,
        )
        .expect("admitted")
        .request();
    let report = session.commands().report(request).expect("command report");
    assert!(report.is_settled());
    assert!(report.members().iter().all(|member| !matches!(
        member.terminal(),
        Some(api::identity::Settlement::Completed(Completion::Done))
    )));
    assert_eq!(
        session.combat_engine_preference(),
        CombatEnginePreference::default()
    );
    let _ = std::fs::remove_dir_all(&root_dir);
}

#[cfg(not(feature = "neural-combat"))]
#[test]
fn a_stored_neural_choice_reads_as_legacy_without_the_feature_and_stays_stored() {
    use crate::pref_test_session::BareSurface;
    use std::time::Duration;

    let root_dir = scratch_root("combat-engine-clamp");
    {
        let mut session = open_ready_session(&root_dir);
        let preferences = session.preferences().expect("bound");
        write_combat_engine_preference(
            &preferences,
            &CombatEnginePreference {
                mode: CombatEngineMode::NeuralPolicy,
                neural_policy_path: "/models/duel-v3.rlg".into(),
            },
        )
        .expect("write neural choice");
        assert!(session.wait_preference_writes_for_test(Duration::from_secs(10)));
        let _ = session.preferences().expect("bound").reload();
        session.poll_preferences(&mut BareSurface);
    }
    let reopened = open_ready_session(&root_dir);
    let preferences = reopened.preferences().expect("bound");
    assert_eq!(
        reopened.combat_engine_preference(),
        CombatEnginePreference {
            mode: CombatEngineMode::Legacy,
            neural_policy_path: "/models/duel-v3.rlg".into(),
        }
    );
    assert_eq!(
        combat_engine_preference(&preferences)
            .expect("stored member")
            .mode,
        CombatEngineMode::NeuralPolicy
    );
    let _ = std::fs::remove_dir_all(&root_dir);
}
