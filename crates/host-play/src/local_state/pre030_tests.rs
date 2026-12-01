use std::fs;
#[cfg(unix)]
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use super::{
    run_preferences_maintenance, Frontend, LocalStateService, MaintenanceAction, RootUse, StateRoot,
};
use crate::saved_data::SavedDataStartup;

fn write(root: &StateRoot, relative: &str, bytes: &[u8]) {
    vault::write_private_file(&root.path().join(relative), bytes).unwrap();
}

fn open(root: &StateRoot, lease: RootUse) -> Arc<LocalStateService> {
    LocalStateService::open_process_with(root.clone(), Frontend::Headless, Some(lease))
}

fn backup(root: &StateRoot) -> std::path::PathBuf {
    root.path().with_file_name(".274bot-pre030")
}

#[cfg(unix)]
fn assert_mode(path: &Path, expected: u32) {
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        fs::metadata(path).unwrap().permissions().mode() & 0o777,
        expected,
        "{}",
        path.display()
    );
}

#[cfg(unix)]
fn make_group_writable(root: &StateRoot) {
    use std::os::unix::fs::PermissionsExt;

    fs::set_permissions(root.path(), fs::Permissions::from_mode(0o775)).unwrap();
}

#[cfg(unix)]
#[test]
fn exclusive_open_of_an_empty_group_writable_home_skips_backup() {
    let scratch = script::IsolatedEnv::enter("pre030-group-writable-empty");
    let root = StateRoot::new(scratch.home.join(".274bot"));
    fs::create_dir(root.path()).unwrap();
    make_group_writable(&root);

    let service = open(&root, RootUse::acquire(&root).unwrap());
    service.wait_server_roster(Duration::from_secs(5)).unwrap();

    assert!(root.database_file().is_file());
    assert!(!backup(&root).exists());
    assert_mode(root.path(), 0o775);
}

#[cfg(unix)]
#[test]
fn exclusive_open_refuses_a_link_to_the_home() {
    let scratch = script::IsolatedEnv::enter("pre030-linked-home");
    let target = StateRoot::new(scratch.home.join("linked-data"));
    write(&target, "panel-ui.json", b"{}");
    let root = StateRoot::new(scratch.home.join(".274bot"));
    std::os::unix::fs::symlink(target.path(), root.path()).unwrap();

    let service = open(&root, RootUse::acquire(&root).unwrap());
    let error = service
        .wait_server_roster(Duration::from_secs(5))
        .unwrap_err();

    assert!(
        error.to_string().contains("not a regular directory"),
        "{error}"
    );
    assert_eq!(fs::read(target.preferences_file()).unwrap(), b"{}");
    assert!(!target.state_dir().exists());
    assert!(!backup(&root).exists());
}

#[test]
fn a_script_catalogue_alone_is_backed_up_before_import() {
    let scratch = script::IsolatedEnv::enter("pre030-script-catalogue");
    let root = StateRoot::new(scratch.home.join(".274bot"));
    let catalogue = br#"[{"name":"alice","path":"alice.js"}]"#;
    write(&root, "js-scripts.json", catalogue);

    let service = open(&root, RootUse::acquire(&root).unwrap());
    let cards = service.catalogue_references().file_cards().unwrap();

    assert_eq!(cards.value[0].name, "alice");
    assert_eq!(
        fs::read(backup(&root).join("js-scripts.json")).unwrap(),
        catalogue
    );
    assert_eq!(
        fs::read(root.path().join("js-scripts.json.migrated")).unwrap(),
        catalogue
    );
}

#[test]
fn exclusive_open_preserves_the_legacy_home_once_before_migration() {
    let scratch = script::IsolatedEnv::enter("pre030-first-open");
    let root = StateRoot::new(scratch.home.join(".274bot"));
    let mut servers = crate::servers::Servers::builtins();
    servers.servers[0].vault = "custom-component".into();
    let roster = serde_json::to_vec(&servers).unwrap();
    let prefs = br#"{"last_focus":"alice"}"#;
    let files: [(&str, &[u8]); 11] = [
        ("servers.json", &roster),
        ("panel-ui.json", prefs),
        ("loadouts.json", b"[]"),
        ("script-settings.json", b"{}"),
        ("js-scripts.json", b"[]"),
        ("289/notes.txt", b"keep non-navigation data"),
        ("vault", b"\0vault"),
        ("vault-prod", b"\0prod"),
        ("custom-component", b"\0custom"),
        ("bank-hints/alice/alice.json", br#"{"schema_version":1,"profile":"alice","account":"alice","revision":289,"content":"alice","observed_at_unix":1,"rows":[]}"#),
        ("script-runtime-settings/alice.json", b"{}"),
    ];
    for (name, bytes) in files {
        write(&root, name, bytes);
    }
    for name in [
        "cache/data",
        "cache-demo/data",
        "unpack/data",
        "unpack-289/data",
        "unpack-377/data",
        "map-cache/data",
        "map-cache-demo/data",
        "js-cache/data",
        "js-cache-demo/data",
        "nav/data",
        "nav-demo/data",
        "274bot.navpack",
        "274bot.navflags",
        "274bot.navdesc",
        "289/274bot.navpack",
        "377/274bot.navflags",
        "377/274bot.navreach",
        "377/274bot.navcanlight",
        "377/274bot.navpois",
        "logs/data",
        "state/data",
        "vault-prod.lock",
    ] {
        write(&root, name, b"not in the copy");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink("vault", root.path().join("alias")).unwrap();
    #[cfg(unix)]
    make_group_writable(&root);
    let service = open(&root, RootUse::acquire(&root).unwrap());
    assert_eq!(
        service.preferences().reload().unwrap()["last_focus"],
        "alice"
    );
    service.wait_server_roster(Duration::from_secs(5)).unwrap();
    assert!(root.database_file().is_file());
    assert_eq!(
        fs::read(root.path().join("panel-ui.json.migrated")).unwrap(),
        prefs
    );
    let copy = backup(&root);
    for (name, bytes) in files {
        let path = copy.join(name);
        assert_eq!(fs::read(&path).unwrap(), bytes, "{name}");
        #[cfg(unix)]
        assert_mode(&path, 0o600);
    }
    #[cfg(unix)]
    for name in [
        "",
        "bank-hints",
        "bank-hints/alice",
        "script-runtime-settings",
    ] {
        assert_mode(&copy.join(name), 0o700);
    }
    for name in [
        "cache",
        "cache-demo",
        "unpack",
        "unpack-289",
        "unpack-377",
        "map-cache",
        "map-cache-demo",
        "js-cache",
        "js-cache-demo",
        "nav",
        "nav-demo",
        "274bot.navpack",
        "274bot.navflags",
        "274bot.navdesc",
        "289/274bot.navpack",
        "377/274bot.navflags",
        "377/274bot.navreach",
        "377/274bot.navcanlight",
        "377/274bot.navpois",
        "logs",
        "state",
        "instance.lock",
        "vault-prod.lock",
        "alias",
    ] {
        assert_eq!(
            fs::symlink_metadata(copy.join(name)).unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );
    }
    drop(service);

    let reopened = open(&root, RootUse::acquire(&root).unwrap());
    assert_eq!(
        reopened.preferences().reload().unwrap()["last_focus"],
        "alice"
    );
    assert!(!copy.with_file_name(".274bot-pre030-1").exists());
}

#[test]
fn regenerable_files_do_not_trigger_a_backup() {
    let scratch = script::IsolatedEnv::enter("pre030-empty-home");
    let root = StateRoot::new(scratch.home.join(".274bot"));
    write(&root, "cache/data", b"cache");
    write(&root, "unpack/data", b"unpack");
    write(&root, "vault-prod.lock", b"");
    let service = open(&root, RootUse::acquire(&root).unwrap());
    assert!(service.preferences().reload().unwrap().is_empty());
    assert!(root.database_file().is_file());
    assert!(!backup(&root).exists());
}

#[test]
fn first_maintenance_open_does_not_replace_an_existing_backup() {
    let scratch = script::IsolatedEnv::enter("pre030-backup-collision");
    let root = StateRoot::new(scratch.home.join(".274bot"));
    let original = br#"{"last_focus":"bob"}"#;
    write(&root, "panel-ui.json", original);
    let first = backup(&root);
    fs::create_dir(&first).unwrap(); // A plain POSIX rename could clobber it.
    run_preferences_maintenance(
        &root,
        Frontend::Headless,
        &MaintenanceAction::ServersShow { json: true },
    )
    .unwrap();
    assert_eq!(fs::read_dir(&first).unwrap().count(), 0);
    assert_eq!(
        fs::read(
            first
                .with_file_name(".274bot-pre030-1")
                .join("panel-ui.json")
        )
        .unwrap(),
        original
    );
    assert!(root.database_file().is_file());
}

#[cfg(unix)]
#[test]
fn a_nested_symlink_aborts_the_backup_and_leaves_no_staging_directory() {
    let scratch = script::IsolatedEnv::enter("pre030-backup-refusal");
    let root = StateRoot::new(scratch.home.join(".274bot"));
    let prefs = br#"{"last_focus":"alice"}"#;
    write(&root, "panel-ui.json", prefs);
    write(&root, "bank-hints/old.json", b"{}");
    let link = root.path().join("bank-hints/alias");
    std::os::unix::fs::symlink("old.json", &link).unwrap();
    let lease = RootUse::acquire(&root).unwrap();
    let mut siblings = fs::read_dir(&scratch.home)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<Vec<_>>();
    siblings.sort();
    let service = open(&root, lease);
    let error = service
        .wait_server_roster(Duration::from_secs(5))
        .unwrap_err();
    drop(service);
    let message = error.to_string();
    assert!(
        message.contains("pre-0.3.0 backup") && message.contains("bank-hints/alias"),
        "{message}"
    );
    assert_eq!(fs::read(root.preferences_file()).unwrap(), prefs);
    assert_eq!(
        fs::read(root.path().join("bank-hints/old.json")).unwrap(),
        b"{}"
    );
    assert_eq!(fs::read_link(link).unwrap(), Path::new("old.json"));
    assert!(!root.state_dir().exists());
    assert!(!root.path().join("panel-ui.json.migrated").exists());
    assert!(!super::files::lock_path(&root.preferences_file()).exists());
    let mut after = fs::read_dir(&scratch.home)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<Vec<_>>();
    after.sort();
    assert_eq!(siblings, after);
}

#[test]
fn older_saved_data_is_backed_up_before_rename_without_a_second_copy_on_open() {
    let scratch = script::IsolatedEnv::enter("pre030-before-rename");
    let root = StateRoot::new(scratch.home.join(".274bot"));
    let worlds = br#"{"worlds":[]}"#;
    write(&root, "worlds.json", worlds);
    write(&root, "vault", b"another legacy marker after Rename");
    let lease = RootUse::acquire(&root).unwrap();
    SavedDataStartup::check(&root)
        .unwrap()
        .rename(&root, &lease)
        .unwrap();
    assert_eq!(fs::read(backup(&root).join("worlds.json")).unwrap(), worlds);
    assert_eq!(
        fs::read(root.path().join("worlds.json.pre-0.2.8")).unwrap(),
        worlds
    );
    assert!(!root.database_file().exists());
    let service = open(&root, lease);
    service.wait_server_roster(Duration::from_secs(5)).unwrap();
    assert!(!backup(&root).with_file_name(".274bot-pre030-1").exists());
}
