//! State-root format guard, multi-instance WAL concurrency, and 0.3.1 loadout row tests.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use api::loadout::Loadout;
use rusqlite::params;
use script::LoadoutsBacking;
use serde_json::json;

use super::{
    check_state_root_format, files, run_preferences_maintenance, sql, Frontend, LocalStateService,
    MaintenanceAction, StateRoot,
};

static NEXT_DIR: AtomicU64 = AtomicU64::new(1);

struct PrivateDir(PathBuf);

impl PrivateDir {
    fn new(tag: &str) -> Self {
        let id = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "274bot-state-root-{tag}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new()
                .mode(0o700)
                .create(&path)
                .expect("create private 0700 test dir");
        }
        #[cfg(not(unix))]
        fs::create_dir(&path).expect("create test dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for PrivateDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TreeEntry {
    Dir,
    File(Vec<u8>),
}

fn snapshot_tree(root: &Path) -> BTreeMap<PathBuf, TreeEntry> {
    let mut tree = BTreeMap::new();
    collect_tree(root, root, &mut tree);
    tree
}

fn collect_tree(base: &Path, dir: &Path, tree: &mut BTreeMap<PathBuf, TreeEntry>) {
    let entries = fs::read_dir(dir).expect("readable test directory");
    for entry in entries {
        let entry = entry.expect("readable directory entry");
        let path = entry.path();
        let rel = path
            .strip_prefix(base)
            .expect("relative child")
            .to_path_buf();
        let meta = fs::symlink_metadata(&path).expect("entry metadata");
        if meta.is_dir() {
            tree.insert(rel, TreeEntry::Dir);
            collect_tree(base, &path, tree);
        } else {
            tree.insert(rel, TreeEntry::File(fs::read(&path).expect("file bytes")));
        }
    }
}

fn assert_pre_030_root_untouched(root_path: &Path) {
    let before = snapshot_tree(root_path);
    let root = StateRoot::new(root_path.to_path_buf());
    let format_err = check_state_root_format(&root)
        .expect_err("expected pre-0.3.0 state root format check to refuse");
    assert!(
        format_err.to_string().contains("no SQLite database"),
        "unexpected format refusal message: {format_err}"
    );
    match sql::refuse_unsupported_root(&root) {
        Err(sql::SqlFailure::Refused { reason, .. }) => {
            assert_eq!(
                reason,
                api::local_state::FailureReason::UnsupportedSavedFormat
            );
        }
        other => panic!("expected UnsupportedSavedFormat refusal, got {other:?}"),
    }
    assert_eq!(snapshot_tree(root_path), before);

    let maint = run_preferences_maintenance(
        &root,
        Frontend::Headless,
        &MaintenanceAction::RecoverDefaults,
    );
    assert!(
        maint.is_err(),
        "expected maintenance on pre-0.3.0 root to refuse"
    );
    assert_eq!(snapshot_tree(root_path), before);

    let service = LocalStateService::open_process(root);
    let reload = service.preferences().reload();
    assert!(
        reload.is_err(),
        "expected preferences reload on pre-0.3.0 root {root_path:?} to fail"
    );
    drop(service);

    let after = snapshot_tree(root_path);
    assert_eq!(after, before);
    assert!(!root_path.join("state").exists());
    assert!(!root_path.join("state/state.sqlite3").exists());
    assert!(!root_path.join("instance.lock").exists());
    assert!(!root_path.join("panel-ui.json.lock").exists());
}

#[test]
fn pre_030_roots_refuse_without_writing_any_file_or_directory() {
    let vault_dir = PrivateDir::new("vault-enc");
    fs::write(vault_dir.path().join("vault.enc"), b"sealed-029-vault").expect("seed vault.enc");
    fs::create_dir(vault_dir.path().join("cache")).expect("seed cache dir");
    fs::write(vault_dir.path().join("cache/idx0"), b"idx").expect("seed cache entry");
    assert_pre_030_root_untouched(vault_dir.path());

    let prefs_dir = PrivateDir::new("panel-ui");
    fs::write(
        prefs_dir.path().join("panel-ui.json"),
        b"{\"session_log_file\":true}",
    )
    .expect("seed panel-ui.json");
    assert_pre_030_root_untouched(prefs_dir.path());
}

#[test]
fn disposable_root_entries_and_empty_state_dir_initialize_cleanly() {
    let dir = PrivateDir::new("disposable");
    for subdir in ["cache", "unpack-289", "logs", "state"] {
        fs::create_dir(dir.path().join(subdir)).expect("seed disposable dir");
    }
    fs::write(dir.path().join(".DS_Store"), b"finder").expect("seed ds_store");
    fs::write(dir.path().join("stale.lock"), b"").expect("seed lock");

    let root = StateRoot::new(dir.path().to_path_buf());
    assert!(check_state_root_format(&root).is_ok());
    assert!(!root.database_file().exists());

    let service = LocalStateService::open_process(root.clone());
    let doc = service
        .preferences()
        .reload()
        .expect("fresh database initializes");
    assert!(doc.is_empty());
    assert!(root.database_file().exists());
    assert!(!dir.path().join("instance.lock").exists());
}

#[test]
fn pre_placed_nav_pack_and_quester_dirs_initialize_cleanly() {
    let dir = PrivateDir::new("nav-quester");
    for (subdir, file, bytes) in [
        ("289", "274bot.navpack", b"nav-289".as_slice()),
        ("377", "274bot.navpack", b"nav-377".as_slice()),
        ("quester", "custom.json", b"{}".as_slice()),
    ] {
        let path = dir.path().join(subdir);
        fs::create_dir(&path).expect("seed pre-placed dir");
        fs::write(path.join(file), bytes).expect("seed pre-placed file");
    }

    let root = StateRoot::new(dir.path().to_path_buf());
    assert!(check_state_root_format(&root).is_ok());

    let service = LocalStateService::open_process(root.clone());
    let doc = service
        .preferences()
        .reload()
        .expect("fresh database initializes with pre-placed nav/quester dirs");
    assert!(doc.is_empty());
    assert!(root.database_file().exists());
    assert_eq!(
        fs::read(dir.path().join("289/274bot.navpack")).expect("289 pack preserved"),
        b"nav-289"
    );
    assert_eq!(
        fs::read(dir.path().join("377/274bot.navpack")).expect("377 pack preserved"),
        b"nav-377"
    );
    assert_eq!(
        fs::read(dir.path().join("quester/custom.json")).expect("quester file preserved"),
        b"{}"
    );
}

#[test]
fn two_services_share_one_sqlite_wal_root_concurrently() {
    let dir = PrivateDir::new("multi-wal");
    let root = StateRoot::new(dir.path().to_path_buf());
    assert!(check_state_root_format(&root).is_ok());
    let service_a = LocalStateService::open_process(root.clone());
    prefs_a_and_b_concurrent(&root, &service_a);
    assert!(!dir.path().join("instance.lock").exists());
}

fn prefs_a_and_b_concurrent(root: &StateRoot, service_a: &std::sync::Arc<LocalStateService>) {
    let prefs_a = service_a.preferences();
    prefs_a.reload().expect("initial hydrate A");
    assert!(
        check_state_root_format(root).is_ok(),
        "second startup format check succeeds while first service is open"
    );
    let service_b = LocalStateService::open_process(root.clone());
    let prefs_b = service_b.preferences();
    prefs_b.reload().expect("initial hydrate B");

    let write_with_cas_retry = |prefs: &crate::local_state::Preferences, key: &str, round: i32| {
        for _ in 0..16 {
            match prefs.set(key, json!(round)) {
                Ok(_) => return,
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    prefs.reload().expect("reload after optimistic conflict");
                }
                Err(err) => panic!("concurrent write for {key}: {err}"),
            }
        }
        panic!("concurrent write for {key} round {round} exceeded optimistic conflict retries");
    };

    std::thread::scope(|scope| {
        let worker_a = scope.spawn(|| {
            for round in 0..6 {
                write_with_cas_retry(&prefs_a, "lane_a", round);
            }
        });
        let worker_b = scope.spawn(|| {
            for round in 0..6 {
                write_with_cas_retry(&prefs_b, "lane_b", round);
            }
        });
        worker_a.join().expect("join A");
        worker_b.join().expect("join B");
    });

    let final_a = prefs_a.reload().expect("final reload A");
    let final_b = prefs_b.reload().expect("final reload B");
    assert_eq!(final_a.get("lane_a"), Some(&json!(5)));
    assert_eq!(final_a.get("lane_b"), Some(&json!(5)));
    assert_eq!(*final_a, *final_b);
}

const LOADOUT_031_JSON: &[u8] = br#"[{"name":"melee","worn":{"righthand":"Rune scimitar"},"carry":[{"item":"Lobster","qty":5}]},{"name":"mystery","worn":{"righthand":"Dragon scimitar","torso":"Rune platebody"},"carry":[{"item":"Shark","qty":1},{"item":"Prayer potion(4)","qty":2}],"unassigned":["Mystery cape"]}]"#;

fn seed_031_loadout_db(root: &StateRoot, digest: &[u8; 32]) {
    let init = LocalStateService::open_process(root.clone());
    init.preferences().reload().expect("initialize schema");
    drop(init);

    let conn = rusqlite::Connection::open(root.database_file()).expect("open sqlite db");
    conn.execute(
        "INSERT INTO loadout_head (store,version,digest,unreadable,lossy) VALUES (?1,?2,?3,0,0)",
        params![
            "operator-presets",
            1u64.to_be_bytes().as_slice(),
            digest.as_slice()
        ],
    )
    .expect("insert loadout_head");
    for (position, name, body) in [
        (
            0i64,
            "melee",
            br#"{"worn":{"righthand":"Rune scimitar"},"unassigned":[],"carry":[["Lobster",5]]}"#
                .as_slice(),
        ),
        (
            1i64,
            "mystery",
            br#"{"worn":{"torso":"Rune platebody","righthand":"Dragon scimitar"},"unassigned":["Mystery cape"],"carry":["Shark",["Prayer potion(4)",2]]}"#
                .as_slice(),
        ),
    ] {
        conn.execute(
            "INSERT INTO loadout_row (store,position,chunk,name,body) VALUES (?1,?2,0,?3,?4)",
            params!["operator-presets", position, name, body],
        )
        .expect("insert 0.3.1 loadout_row");
    }
}

#[test]
fn sqlite_031_loadout_rows_with_empty_and_nonempty_unassigned_hydrate() {
    let dir = PrivateDir::new("loadout-031");
    let root = StateRoot::new(dir.path().to_path_buf());
    let expected = [
        Loadout::new("melee")
            .with_slot("righthand", "Rune scimitar")
            .with_carry("Lobster", 5),
        Loadout::new("mystery")
            .with_slot("torso", "Rune platebody")
            .with_slot("righthand", "Dragon scimitar")
            .with_carry("Shark", 1)
            .with_carry("Prayer potion(4)", 2),
    ];
    let digest_031 = files::digest(LOADOUT_031_JSON);
    let (_, canonical_digest) =
        files::loadouts_fingerprint(&expected).expect("compute canonical loadout digest");
    assert_ne!(digest_031, canonical_digest);
    seed_031_loadout_db(&root, &digest_031);

    let service = LocalStateService::open_process(root);
    let baseline = service
        .operator_loadouts()
        .load()
        .expect("load 0.3.1 loadout rows with 0.3.1 digest");
    assert_eq!(baseline.rows, expected);
}

#[test]
fn sqlite_031_loadout_rows_with_tampered_digest_fail_checksum() {
    let dir = PrivateDir::new("loadout-031-tampered");
    let root = StateRoot::new(dir.path().to_path_buf());
    let mut tampered = files::digest(LOADOUT_031_JSON);
    tampered[0] ^= 0xff;
    seed_031_loadout_db(&root, &tampered);

    let service = LocalStateService::open_process(root);
    assert!(service.operator_loadouts().load().is_err());
    assert_eq!(
        service
            .loadout_snapshot(&api::local_state::LoadoutKey::OperatorPresets)
            .expect_err("expected checksum refusal"),
        api::local_state::ErrorCode::Failed {
            domain: api::local_state::LocalStateDomain::LoadoutsReferences,
            reason: api::local_state::FailureReason::Checksum,
        }
    );
}

#[test]
fn sqlite_030_schema_v8_database_is_refused_without_in_place_migration() {
    let dir = PrivateDir::new("schema-v8");
    let root = StateRoot::new(dir.path().to_path_buf());
    vault::create_private_dir(&root.state_dir()).expect("create private state dir");
    vault::create_private_file(&root.database_file(), b"").expect("create private db file");
    let conn = rusqlite::Connection::open(root.database_file()).expect("open v8 db");
    conn.execute_batch(
        "PRAGMA application_id = 0x32373453;
         PRAGMA user_version = 8;
         CREATE TABLE sentinel (id INTEGER PRIMARY KEY);",
    )
    .expect("seed v8 header");
    drop(conn);

    let before = fs::read(root.database_file()).expect("read v8 bytes before");
    let before_entries = snapshot_tree(dir.path());
    let err = check_state_root_format(&root).expect_err("expected schema v8 db to be refused");
    assert!(
        err.to_string().contains("uses schema 8") && err.to_string().contains("0.3.1"),
        "unexpected refusal message: {err}"
    );
    let service = LocalStateService::open_process(root.clone());
    assert!(service.preferences().reload().is_err());
    drop(service);

    let after = fs::read(root.database_file()).expect("read v8 bytes after");
    assert_eq!(after, before);
    assert_eq!(snapshot_tree(dir.path()), before_entries);
}
