//! The shipped Luau scripts: listed, assignable, configurable and startable
//! with nothing imported, and absent from a build that cannot run them.

use super::super::CardRuntime;

#[cfg(feature = "neural-combat")]
mod catalog {
    use std::path::Path;
    use std::time::{Duration, Instant};

    use serde_json::json;

    use super::*;
    use crate::scripts::{
        sel_from_assignment, AssignmentCommandResult, CardSource, ParamType,
        PendingAssignmentWrite, ScriptChoice, Scripts, SettingRef,
    };
    use crate::test_support::{empty_play, FixtureProfile, IsolatedStores, VaultFixture};
    use crate::OperatorSession;
    use host::{PlayOptions, Transport};

    const NAME: &str = "Kalphite Queen team";
    const ID: &str = "kalphite_queen";

    fn new_scripts(directory: &Path) -> Scripts {
        crate::test_support::scripts::bare_scripts(directory)
    }

    fn session_with_alice(directory: &Path) -> OperatorSession<()> {
        session_with(directory, &["alice"])
    }

    fn session_with(directory: &Path, names: &[&str]) -> OperatorSession<()> {
        let vault_path = directory.join("state/vault");
        let mut vault = VaultFixture::create(&vault_path, "test-passphrase-01");
        for (uid, name) in (1..).zip(names) {
            vault.put(FixtureProfile::new(name, "pw").uid(uid));
        }
        let play = empty_play(&PlayOptions {
            host: "127.0.0.1".into(),
            transport: Transport::Tcp,
            port: 43594,
            cache_dir: directory.join("cache").to_string_lossy().into_owned(),
            lowmem: true,
            mainland: false,
        });
        let mut core = OperatorSession::<()>::new();
        core.set_spawn_workers(false);
        core.bind_local_state(host::profile_vault::fixture_service(&vault_path));
        vault.start_session(&mut core, play);
        for name in names {
            core.fleet_mut().add(name);
        }
        core
    }

    fn assign(scripts: &mut Scripts, core: &mut OperatorSession<()>, profile: &str, id: u64) {
        let subject = crate::command::Subject::Profile(core.profile_identity_or_synthetic(profile));
        let result = scripts.dispatch_assignment_command(
            core,
            PendingAssignmentWrite {
                request: api::identity::RequestId::from_raw(id).expect("nonzero request id"),
                subject,
                profile: profile.into(),
                selection: queen(scripts),
                catalog_root: None,
                restart: false,
            },
        );
        assert!(
            matches!(result, AssignmentCommandResult::Operation(_)),
            "assignment is written: {result:?}"
        );
    }

    fn queen(scripts: &Scripts) -> ScriptChoice {
        let card = scripts
            .browse_cards()
            .find(|card| card.display_name() == NAME)
            .expect("the Kalphite Queen script is listed without an import");
        card.selection()
    }

    #[test]
    fn every_shipped_script_reads_through_the_manifest_reader() {
        for entry in crate::scripts::luau::builtin::BUILTIN_LUAU_SCRIPTS {
            crate::scripts::luau::file::LuauFile::builtin(entry)
                .unwrap_or_else(|error| panic!("{}: {}", entry.id, error.named_line()));
        }
    }

    #[test]
    fn kalphite_queen_is_listed_with_its_typed_settings_and_no_file() {
        let stores = IsolatedStores::enter("builtin-luau-listed");
        let scripts = new_scripts(stores.dir());
        let choice = queen(&scripts);
        let card = scripts.browse_card(&choice).expect("listed card resolves");

        assert_eq!(card.kind(), CardRuntime::Luau);
        assert_eq!(card.source(), CardSource::Builtin);
        assert_eq!(card.identity_id(), ID);
        assert_eq!(card.path(), None, "a shipped script has no file to show");
        assert_eq!(card.provenance(), "Built in");
        assert_eq!(card.category(), "Combat");

        let schema = card.schema();
        let policy = schema.get("policy_path").expect("policy_path setting");
        assert_eq!(policy.param_type(), ParamType::String);
        assert_eq!(policy.default(), Some("pve"));
        let team = schema.get("team").expect("team setting");
        assert_eq!(team.param_type(), ParamType::String);
        assert_eq!(
            schema.get("finish").expect("finish setting").param_type(),
            ParamType::Boolean
        );
        assert_eq!(
            schema.get("foodCount").expect("foodCount").param_type(),
            ParamType::Number
        );

        let names: Vec<_> = scripts
            .browse_cards_marked()
            .filter(|(card, _)| card.display_name() == NAME)
            .collect();
        assert_eq!(names.len(), 1);
        assert!(!names[0].1, "a lone name is not marked as shared");
    }

    /// Assign names the card by its stable id, a typed edit lands in the
    /// profile's bag, a fresh library re-resolves the card from the saved
    /// assignment, and Start prepares the embedded source and hands it to the
    /// host. The fixture play has no slot, so the host refuses; reaching that
    /// refusal shows the loader read nothing from disk.
    #[test]
    fn assigned_card_configures_restores_and_starts_without_an_import() {
        let stores = IsolatedStores::enter("builtin-luau-assigned");
        let mut core = session_with_alice(stores.dir());
        let mut scripts = new_scripts(stores.dir());
        let choice = queen(&scripts);

        let subject = crate::command::Subject::Profile(core.profile_identity_or_synthetic("alice"));
        let result = scripts.dispatch_assignment_command(
            &mut core,
            PendingAssignmentWrite {
                request: api::identity::RequestId::from_raw(1).expect("nonzero request id"),
                subject,
                profile: "alice".into(),
                selection: choice.duplicate(),
                catalog_root: None,
                restart: false,
            },
        );
        assert!(
            matches!(result, AssignmentCommandResult::Operation(_)),
            "assignment is written: {result:?}"
        );
        let assignment = Scripts::profile_assignment(&core, "alice").expect("assigned");
        assert_eq!(assignment.source_kind, "builtin");
        assert_eq!(assignment.identity, ID);
        assert_eq!(assignment.display_name, NAME);

        scripts
            .set_profile_setting(
                &mut core,
                "alice",
                CardSource::Builtin,
                SettingRef {
                    name: ID,
                    path: Path::new(ID),
                    id: "finish",
                },
                json!(true),
            )
            .expect("typed setting accepted");
        let bag = scripts
            .merged_selection_bag(&core, Some("alice"), &choice)
            .expect("bag");
        assert_eq!(bag.get("finish"), Some(&json!(true)));
        assert_eq!(bag.get("policy_path"), Some(&json!("pve")));
        assert!(core
            .vault()
            .and_then(|vault| vault.get("alice"))
            .is_some_and(|row| row
                .settings
                .script_settings
                .contains_key("builtin:kalphite_queen")));

        let restarted = new_scripts(stores.dir());
        let restored = sel_from_assignment(&assignment).expect("assignment names a card");
        let restored = ScriptChoice::from_script(restored);
        assert_eq!(
            restarted
                .browse_card(&restored)
                .map(|card| card.display_name()),
            Some(NAME)
        );
        assert_eq!(
            restarted
                .heading(&core, "alice")
                .map(|c| c.label().to_owned()),
            Some(ID.to_owned())
        );

        scripts
            .start_selected(&mut core, "alice", None, None)
            .expect("Start is accepted for preparation");
        let deadline = Instant::now() + Duration::from_secs(10);
        while scripts.starts_pending() && Instant::now() < deadline {
            scripts.poll(&mut core);
            std::thread::sleep(Duration::from_millis(5));
        }
        let failures = scripts.take_start_failures();
        assert_eq!(failures.len(), 1, "{failures:?}");
        assert_eq!(failures[0].0, "alice");
        assert!(
            failures[0].1.contains("no slot: alice"),
            "the host, not the loader, refused: {failures:?}"
        );
    }

    /// A running card is fenced by the identity the host holds for it, and a
    /// settings write or Sync looks the run up by the assignment's key: the
    /// two must be the same string, or a live toggle never reaches the run.
    #[test]
    fn running_identity_is_the_settings_key_of_the_assigned_card() {
        let stores = IsolatedStores::enter("builtin-luau-run-identity");
        let mut core = session_with_alice(stores.dir());
        let mut scripts = new_scripts(stores.dir());
        assign(&mut scripts, &mut core, "alice", 1);

        let assignment = Scripts::profile_assignment(&core, "alice").expect("assigned");
        let card = scripts.luau.card(ID).expect("the shipped card is known");
        assert_eq!(card.identity_key(), "builtin:kalphite_queen");
        assert_eq!(card.identity_key(), assignment.key());
    }

    /// No-marks fleet Copy settings resolves the shipped card through the
    /// shared Browse cards, as the marked copy does, and copies to the shown
    /// bots already on it.
    #[test]
    fn copy_settings_to_all_shown_resolves_the_shipped_card() {
        let stores = IsolatedStores::enter("builtin-luau-copy-shown");
        let mut core = session_with(stores.dir(), &["alice", "bob"]);
        let mut scripts = new_scripts(stores.dir());
        assign(&mut scripts, &mut core, "alice", 1);
        assign(&mut scripts, &mut core, "bob", 2);
        scripts
            .set_profile_setting(
                &mut core,
                "alice",
                CardSource::Builtin,
                SettingRef {
                    name: ID,
                    path: Path::new(ID),
                    id: "finish",
                },
                json!(true),
            )
            .expect("typed setting accepted");

        let mut shown = crate::selection::MarkedSelection::default();
        shown.mark_all(
            crate::selection::profile_rows(&core)
                .into_iter()
                .map(|(_, identity)| identity),
        );
        let choice = queen(&scripts);
        let scope = crate::marked::prepare_apply_settings_shown(
            &shown,
            &core,
            &mut scripts,
            "alice",
            &choice,
        )
        .expect("the shipped card resolves with nothing marked");
        assert_eq!(scope.targets(), ["bob".to_owned()]);
    }

    /// A shipped script is compiled in and never restores from disk: a stale
    /// id is refused as unavailable even while imports are still restoring,
    /// and no file read is queued for it.
    #[test]
    fn stale_builtin_is_refused_while_imports_restore() {
        let stores = IsolatedStores::enter("builtin-luau-stale-restoring");
        let mut core = session_with_alice(stores.dir());
        let mut scripts = new_scripts(stores.dir());
        scripts
            .luau
            .restore(Some(&json!([stores.dir().join("pending.luau")])));
        assert!(scripts.luau.restore_pending());

        let stale = ScriptChoice::loaded(CardSource::Builtin, "retired_script");
        let error = scripts
            .start_selected(&mut core, "alice", Some(&stale), None)
            .expect_err("an unknown built-in id is refused");
        assert!(
            error.to_string().contains("not available in this build"),
            "{error}"
        );
        assert!(!scripts.luau_start_preparation_pending());
    }

    #[test]
    fn unavailable_card_is_refused_with_its_own_message() {
        let stores = IsolatedStores::enter("builtin-luau-unknown");
        let mut core = session_with_alice(stores.dir());
        let mut scripts = new_scripts(stores.dir());
        let stale = ScriptChoice::loaded(CardSource::Builtin, "retired_script");
        let error = scripts
            .start_selected(&mut core, "alice", Some(&stale), None)
            .expect_err("an unknown built-in id is refused");
        assert!(
            error.to_string().contains("not available in this build"),
            "{error}"
        );
    }
}

#[cfg(not(feature = "neural-combat"))]
#[test]
fn builds_without_neural_combat_ship_no_luau_scripts() {
    let stores = crate::test_support::IsolatedStores::enter("builtin-luau-none");
    let scripts = crate::test_support::scripts::bare_scripts(stores.dir());
    assert!(
        scripts
            .browse_cards()
            .all(|card| card.kind() != CardRuntime::Luau),
        "a neural-only script is not offered"
    );
    assert!(super::builtin::BUILTIN_LUAU_SCRIPTS.is_empty());
}
