use super::*;
use crate::local_state::StateRoot;
use script::IsolatedEnv;

const PASS: &str = "profile-test-passphrase";

fn profile(username: &str, uid: i32) -> Profile {
    Profile {
        username: username.into(),
        password: "test-password".into(),
        uid,
        settings: ProfileSettings::default(),
    }
}

#[test]
fn commit_and_rename_keep_credentials_and_settings_joined() {
    let _lease = crate::test_process::state();
    let scratch = IsolatedEnv::enter("sealed-profile-writes");
    let root = StateRoot::new(scratch.home.join(".274bot"));
    let target = VaultTarget::new("local-274", &root.path().join("vault")).unwrap();
    let service = LocalStateService::open_process(root.clone());
    let vault = create(&service, &target, PASS).unwrap();
    let mut store = ProfileStore::joined(vault.store(), Arc::clone(&service));

    let mut alice = profile("alice", FIRST_UID);
    let bob = profile("bob", FIRST_UID + 1);
    store
        .commit(&[
            VaultChange::Upsert(alice.clone()),
            VaultChange::Upsert(bob.clone()),
        ])
        .unwrap();
    let image = std::fs::read(target.path()).unwrap();
    alice.settings.world = Some(333);
    alice.settings.script_settings.insert(
        "catalog:Example".into(),
        serde_json::Map::from_iter([("limit".into(), 42.into())]),
    );
    store.commit(&[VaultChange::Upsert(alice.clone())]).unwrap();
    assert_eq!(std::fs::read(target.path()).unwrap(), image);

    let mut bob_rename = bob.clone();
    bob_rename.username = "Alice".into();
    assert!(store.commit_rename("bob", &bob_rename).is_err());
    assert_eq!(std::fs::read(target.path()).unwrap(), image);

    // The valid edit precedes the invalid upsert. Neither may take effect.
    let mut unsaved = alice.clone();
    unsaved.settings.world = Some(344);
    assert!(store
        .commit(&[
            VaultChange::Upsert(unsaved),
            VaultChange::Upsert(profile("Alice", FIRST_UID + 2))
        ])
        .is_err());
    assert_eq!(store.get("alice"), Some(&alice));
    assert_eq!(std::fs::read(target.path()).unwrap(), image);

    alice.username = "Alice".into();
    alice.password = "changed-test-password".into();
    store.commit_rename("alice", &alice).unwrap();
    store
        .commit(&[
            VaultChange::Remove("bob".into()),
            VaultChange::Upsert(profile("carol", FIRST_UID + 2)),
        ])
        .unwrap();
    drop(store);
    drop(service);

    let service = LocalStateService::open_process(root);
    let reopened = unlock(&service, &target, PASS).unwrap();
    assert_eq!(reopened.get("Alice"), Some(&alice));
    assert!(reopened.get("alice").is_none());
    assert!(reopened.get("bob").is_none());
    assert_eq!(
        reopened.get("carol"),
        Some(&profile("carol", FIRST_UID + 2))
    );
}

#[test]
fn legacy_unlock_refuses_before_opening_the_database() {
    let _lease = crate::test_process::state();
    let scratch = IsolatedEnv::enter("legacy-vault-refusal");
    let root = StateRoot::new(scratch.home.join(".274bot"));
    vault::create_private_dir(root.path()).unwrap();
    let target = VaultTarget::new("local-274", &root.path().join("vault")).unwrap();
    let legacy = include_bytes!("../../vault/tests/fixtures/legacy-0.1.9.vault");
    vault::create_new(target.path(), legacy).unwrap();
    let service = LocalStateService::open_process(root.clone());
    let error = unlock(&service, &target, "bot")
        .err()
        .expect("legacy vault must be refused")
        .to_string();
    assert!(error.contains("0.3.0"), "{error}");
    assert_eq!(error.lines().count(), 1);
    assert_eq!(std::fs::read(target.path()).unwrap(), legacy);
    assert!(!root.database_file().exists());
}

#[test]
fn startup_refuses_vault_only_legacy_roots_without_writing() {
    let _lease = crate::test_process::state();
    let scratch = IsolatedEnv::enter("legacy-vault-startup");
    let legacy = include_bytes!("../../vault/tests/fixtures/legacy-0.1.9.vault");
    for name in ["vault", "vault-289"] {
        let root = StateRoot::new(scratch.home.join(name));
        vault::create_private_dir(root.path()).unwrap();
        let path = root.path().join(name);
        vault::create_new(&path, legacy).unwrap();

        let error = crate::local_state::RootUse::acquire(&root)
            .unwrap_err()
            .to_string();
        assert!(error.contains("Open it in 274bot 0.3.0"), "{error}");
        assert_eq!(error.lines().count(), 1);
        let entries: Vec<_> = std::fs::read_dir(root.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(entries, [std::ffi::OsString::from(name)]);
        assert_eq!(std::fs::read(path).unwrap(), legacy);
    }
}

#[test]
fn published_profile_transaction_can_finish_after_a_vault_write_error() {
    let _lease = crate::test_process::state();
    let scratch = IsolatedEnv::enter("sealed-profile-recovery");
    let root = StateRoot::new(scratch.home.join(".274bot"));
    let target = VaultTarget::new("local-274", &root.path().join("vault")).unwrap();
    let service = LocalStateService::open_process(root.clone());
    let vault = create(&service, &target, PASS).unwrap();
    let mut store = ProfileStore::joined(vault.store(), Arc::clone(&service));
    let mut alice = profile("alice", FIRST_UID);
    store.commit(&[VaultChange::Upsert(alice.clone())]).unwrap();
    alice.password = "new-test-password".into();
    alice.settings.world = Some(321);
    vault::test_hooks::fail_next_replace_before_rename();
    assert!(store.commit(&[VaultChange::Upsert(alice.clone())]).is_err());
    drop(store);
    drop(service);

    let service = LocalStateService::open_process(root);
    assert!(matches!(
        unlock(&service, &target, "wrong"),
        Err(JoinError::Vault(VaultError::WrongPassphrase))
    ));
    let reopened = unlock(&service, &target, PASS).unwrap();
    assert_eq!(reopened.get("alice"), Some(&alice));
}

#[test]
fn version_eight_profile_parts_join_the_original_sealed_vault() {
    let _lease = crate::test_process::state();
    let scratch = IsolatedEnv::enter("sqlite-eight-profile");
    let root = StateRoot::new(scratch.home.join(".274bot"));
    let target = VaultTarget::new("local-274", &root.path().join("vault")).unwrap();
    vault::create_private_dir(&root.state_dir()).unwrap();
    vault::create_private_file(&root.database_file(), b"").unwrap();
    let db = rusqlite::Connection::open(root.database_file()).unwrap();
    db.execute_batch(include_str!("local_state/version_eight.sql"))
        .unwrap();
    db.execute_batch(
        "INSERT INTO import_ledger VALUES ('server-presets', 'local-289', NULL, 'removed', 'none', '');
         INSERT INTO vault_binding VALUES ('local-274', 'vault', 'import', 1, 0, 274000001);
         INSERT INTO profile_row VALUES (1, 'local-274', 'alice', 'alice', 1, 'active', 274000001);",
    )
    .unwrap();
    let mut alice = profile("alice", FIRST_UID);
    alice.settings.world = Some(323);
    let base = serde_json::to_vec(&alice.settings).unwrap();
    let bag = serde_json::Map::from_iter([("notes".into(), "a".repeat(40_000).into())]);
    let body = serde_json::to_vec(&bag).unwrap();
    alice
        .settings
        .script_settings
        .insert("catalog:Example".into(), bag);
    db.execute("INSERT INTO profile_setting VALUES (1, '', 0, ?1)", [&base])
        .unwrap();
    for (i, piece) in body.chunks(32 * 1024).enumerate() {
        db.execute(
            "INSERT INTO profile_setting VALUES (1, 'bag:catalog:Example', ?1, ?2)",
            rusqlite::params![i as i64, piece],
        )
        .unwrap();
    }

    let key = VaultKey::create(PASS).unwrap();
    let image = vault::seal(
        &key,
        target.binding(),
        &BTreeMap::from([(
            alice.username.clone(),
            Credential {
                username: alice.username.clone(),
                password: alice.password.clone(),
            },
        )]),
    )
    .unwrap();
    vault::create_new(target.path(), &image).unwrap();
    let digest = vault::current_digest(target.path()).unwrap().unwrap();
    db.execute(
        "INSERT INTO vault_pending (server, kind, old_digest) VALUES ('local-274', 'reset', ?1)",
        [digest],
    )
    .unwrap();
    drop(db);
    let service = LocalStateService::open_process(root.clone());
    let pending_reset = || {
        service
            .profile_state("local-274", "vault")
            .unwrap()
            .binding
            .unwrap()
            .reset_image
    };
    assert_eq!(pending_reset(), Some(digest));
    assert!(matches!(
        unlock(&service, &target, "wrong-passphrase"),
        Err(JoinError::Vault(VaultError::WrongPassphrase))
    ));
    assert_eq!(pending_reset(), Some(digest));
    assert_eq!(
        unlock(&service, &target, PASS).unwrap().get("alice"),
        Some(&alice)
    );
    assert_eq!(pending_reset(), None);
    drop(service);
    assert_eq!(std::fs::read(target.path()).unwrap(), image);
    let db = rusqlite::Connection::open(root.database_file()).unwrap();
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))
            .unwrap(),
        9
    );
    assert_eq!(
        db.query_row("SELECT key FROM seen_preset", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "local-289"
    );
}

#[test]
fn older_database_is_not_changed_on_refusal() {
    let _lease = crate::test_process::state();
    let scratch = IsolatedEnv::enter("sqlite-seven-refusal");
    let root = StateRoot::new(scratch.home.join(".274bot"));
    vault::create_private_dir(&root.state_dir()).unwrap();
    let path = root.database_file();
    vault::create_private_file(&path, b"").unwrap();
    rusqlite::Connection::open(&path).unwrap()
        .execute_batch("PRAGMA application_id = 0x32373453; PRAGMA user_version = 7; CREATE TABLE saved (key TEXT); PRAGMA journal_mode = WAL;")
        .unwrap();
    let before = std::fs::read(&path).unwrap();
    let lock_error = crate::local_state::RootUse::acquire(&root).unwrap_err();
    assert!(lock_error.to_string().contains("0.3.0"), "{lock_error}");
    assert!(!root.instance_lock_file().exists());
    let service = LocalStateService::open_process(root.clone());
    let error = service
        .profile_state("local-274", "vault")
        .err()
        .expect("old database refused")
        .to_string();
    drop(service);
    assert!(error.contains("0.3.0"), "{error}");
    assert_eq!(error.lines().count(), 1);
    assert!(!error.contains("upgrading.."), "{error}");
    assert_eq!(std::fs::read(path).unwrap(), before);
    assert_eq!(std::fs::read_dir(root.state_dir()).unwrap().count(), 1);
}
