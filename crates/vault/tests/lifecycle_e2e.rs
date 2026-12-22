//! The vault file's whole lifecycle through its public API: create, add,
//! update, delete, close, reopen, and the failures that must fail closed.
//!
//! Each test works in its own scratch directory and derives its own keys, so
//! the tests share no state. A wrong passphrase, a damaged file and a stale
//! writer each leave the file byte-for-byte as it was.

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use vault::{
    authenticate, authenticate_with_key, check_new_passphrase, create_new, credentials_of,
    current_digest, file_digest, read_file, replace_checked, seal, Credential, Opened, Profile,
    ProfileSettings, Secret, Vault, VaultBinding, VaultChange, VaultError, VaultKey, VaultStore,
    MAX_VAULT_FILE_BYTES,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PASSPHRASE: &str = "correct horse battery staple";
const NEW_PASSPHRASE: &str = "a different passphrase";

const VERSION_AT: usize = 8;
const ROUNDS_AT: usize = 9;
const FIXED_HEADER_LEN: usize = 41;

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let unique = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "vault-lifecycle-{}-{name}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create the scratch directory");
        Self(dir)
    }

    fn vault_file(&self) -> PathBuf {
        self.0.join("vault.bin")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn binding() -> VaultBinding {
    VaultBinding::new("Main", "Vault.Bin").expect("a valid binding")
}

fn account(username: &str, password: &str, uid: i32) -> Profile {
    Profile {
        username: username.into(),
        password: Secret::from(password),
        uid,
        settings: ProfileSettings::default(),
    }
}

fn passwords(credentials: &BTreeMap<String, Credential>) -> BTreeMap<&str, &str> {
    credentials
        .iter()
        .map(|(name, credential)| (name.as_str(), credential.password.as_str()))
        .collect()
}

fn create(path: &Path, key: &VaultKey, binding: &VaultBinding) -> Result<(), VaultError> {
    create_new(path, &seal(key, binding, &BTreeMap::new())?)
}

fn unlock(
    path: &Path,
    passphrase: &str,
) -> Result<(VaultKey, VaultBinding, BTreeMap<String, Credential>), VaultError> {
    let (bytes, _) = read_file(path)?;
    let (key, opened) = authenticate(&bytes, passphrase)?;
    let Opened::Sealed {
        binding,
        credentials,
    } = opened;
    Ok((key, binding, credentials))
}

fn commit(store: &mut VaultStore, changes: &[VaultChange]) -> Result<(), VaultError> {
    let next = store.applied(changes);
    let (_, expected) = read_file(store.path())?;
    let blob = seal(store.key(), store.binding(), &credentials_of(&next))?;
    replace_checked(store.path(), &blob, &expected)?;
    store.adopt(next);
    Ok(())
}

fn sealed_image() -> Result<Vec<u8>, VaultError> {
    let key = VaultKey::create(PASSPHRASE)?;
    let alice = [(
        "alice".to_string(),
        Credential {
            username: "alice".into(),
            password: Secret::from("alice-password"),
        },
    )];
    seal(&key, &binding(), &BTreeMap::from(alice))
}

fn offset_of(haystack: &[u8], needle: &[u8]) -> usize {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
        .expect("the needle is in the image")
}

#[test]
fn accounts_survive_add_update_delete_close_and_reopen() -> TestResult {
    let scratch = Scratch::new("lifecycle");
    let path = scratch.vault_file();
    let key = VaultKey::create(PASSPHRASE)?;
    let binding = binding();
    assert_eq!(
        (binding.server(), binding.component()),
        ("main", "vault.bin")
    );
    create(&path, &key, &binding)?;

    let mut store = Vault::joined(path.clone(), key, binding.clone(), BTreeMap::new()).store();
    commit(
        &mut store,
        &[
            VaultChange::Upsert(Box::new(account("alice", "first-password", 1))),
            VaultChange::Upsert(Box::new(account("bob", "bob-password", 2))),
        ],
    )?;
    commit(
        &mut store,
        &[VaultChange::Upsert(Box::new(account(
            "alice",
            "second-password",
            1,
        )))],
    )?;
    commit(
        &mut store,
        &[
            VaultChange::Remove("bob".into()),
            VaultChange::Upsert(Box::new(account("carol", "carol-password", 3))),
        ],
    )?;
    assert_eq!(
        store
            .profiles()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["alice", "carol"],
        "the durable view holds exactly the live accounts"
    );
    assert!(store.get("bob").is_none(), "the deleted account is gone");
    drop(store);

    let (reopened_key, reopened_binding, credentials) = unlock(&path, PASSPHRASE)?;
    assert_eq!(reopened_binding, binding, "the binding survives the saves");
    assert_eq!(
        passwords(&credentials),
        BTreeMap::from([("alice", "second-password"), ("carol", "carol-password")]),
        "every save is what the reopened file holds"
    );
    assert_eq!(credentials["alice"].username, "alice");

    let (bytes, _) = read_file(&path)?;
    assert!(
        authenticate_with_key(&bytes, &reopened_key).is_ok(),
        "the saves kept the salt and round count of the original key"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path)?.permissions().mode();
        assert_eq!(mode & 0o077, 0, "the vault file stays private: {mode:o}");
    }
    Ok(())
}

#[test]
fn a_wrong_passphrase_fails_without_touching_the_file() -> TestResult {
    let scratch = Scratch::new("wrong-passphrase");
    let path = scratch.vault_file();
    let (key, binding, credentials) = {
        let key = VaultKey::create(PASSPHRASE)?;
        create(&path, &key, &binding())?;
        let mut store = Vault::joined(path.clone(), key, binding(), BTreeMap::new()).store();
        commit(
            &mut store,
            &[VaultChange::Upsert(Box::new(account(
                "alice",
                "alice-password",
                1,
            )))],
        )?;
        unlock(&path, PASSPHRASE)?
    };
    assert_eq!(
        passwords(&credentials),
        BTreeMap::from([("alice", "alice-password")])
    );
    let (before, digest) = read_file(&path)?;

    assert!(matches!(
        authenticate(&before, "wrong passphrase"),
        Err(VaultError::WrongPassphrase)
    ));
    assert!(matches!(
        authenticate(&before, ""),
        Err(VaultError::EmptyPassphrase)
    ));
    assert_eq!(
        current_digest(&path)?,
        Some(digest),
        "a failed unlock leaves the file byte-for-byte as it was"
    );

    let stale = file_digest(b"a file that is not the vault");
    let blob = seal(&key, &binding, &BTreeMap::new())?;
    assert!(matches!(
        replace_checked(&path, &blob, &stale),
        Err(VaultError::Changed(_))
    ));
    assert_eq!(
        current_digest(&path)?,
        Some(digest),
        "a stale writer is refused and the file keeps its accounts"
    );
    let (_, _, still) = unlock(&path, PASSPHRASE)?;
    assert_eq!(
        passwords(&still),
        BTreeMap::from([("alice", "alice-password")])
    );
    Ok(())
}

#[test]
fn rekeying_locks_out_the_old_passphrase_and_keeps_every_account() -> TestResult {
    let scratch = Scratch::new("rekey");
    let path = scratch.vault_file();
    let key = VaultKey::create(PASSPHRASE)?;
    create(&path, &key, &binding())?;
    let mut store = Vault::joined(path.clone(), key, binding(), BTreeMap::new()).store();
    commit(
        &mut store,
        &[
            VaultChange::Upsert(Box::new(account("alice", "alice-password", 1))),
            VaultChange::Upsert(Box::new(account("bob", "bob-password", 2))),
        ],
    )?;
    drop(store);

    let (old_key, binding, credentials) = unlock(&path, PASSPHRASE)?;
    let rekeyed = VaultKey::create(NEW_PASSPHRASE)?;
    let (_, expected) = read_file(&path)?;
    replace_checked(&path, &seal(&rekeyed, &binding, &credentials)?, &expected)?;

    let (bytes, _) = read_file(&path)?;
    assert!(matches!(
        authenticate(&bytes, PASSPHRASE),
        Err(VaultError::WrongPassphrase)
    ));
    assert!(
        matches!(
            authenticate_with_key(&bytes, &old_key),
            Err(VaultError::WrongPassphrase)
        ),
        "the old key does not open the rekeyed file"
    );
    let (_, _, after) = unlock(&path, NEW_PASSPHRASE)?;
    assert_eq!(
        passwords(&after),
        passwords(&credentials),
        "every account survives the rekey"
    );
    Ok(())
}

#[test]
fn a_new_vault_needs_a_passphrase_with_content() {
    assert!(matches!(
        VaultKey::create(""),
        Err(VaultError::EmptyPassphrase)
    ));
    assert!(matches!(
        VaultKey::create(" \t "),
        Err(VaultError::EmptyPassphrase)
    ));
    assert!(matches!(
        check_new_passphrase("   "),
        Err(VaultError::EmptyPassphrase)
    ));
    assert!(check_new_passphrase(" x ").is_ok());
}

#[test]
fn damaged_or_truncated_files_fail_closed_with_typed_errors() -> TestResult {
    let good = sealed_image()?;
    assert!(authenticate(&good, PASSPHRASE).is_ok(), "the control opens");

    for len in [0, 20, FIXED_HEADER_LEN] {
        assert!(
            matches!(
                authenticate(&good[..len], PASSPHRASE),
                Err(VaultError::Corrupt(_))
            ),
            "a file cut to {len} bytes is corrupt"
        );
    }

    assert!(matches!(
        authenticate(&good[..good.len() - 1], PASSPHRASE),
        Err(VaultError::WrongPassphrase)
    ));

    let mut flipped = good.clone();
    let last = flipped.len() - 1;
    flipped[last] ^= 0x01;
    assert!(matches!(
        authenticate(&flipped, PASSPHRASE),
        Err(VaultError::WrongPassphrase)
    ));

    let mut relabelled = good.clone();
    let component_at = offset_of(&relabelled, b"vault.bin");
    relabelled[component_at + 6] = b'x';
    assert!(
        matches!(
            authenticate(&relabelled, PASSPHRASE),
            Err(VaultError::WrongPassphrase)
        ),
        "a file relabelled to another component fails the authenticated header"
    );

    for rounds in [0u32, 2_000_001] {
        let mut bad = good.clone();
        bad[ROUNDS_AT..ROUNDS_AT + 4].copy_from_slice(&rounds.to_le_bytes());
        assert!(matches!(
            authenticate(&bad, PASSPHRASE),
            Err(VaultError::Corrupt(message)) if message.as_str() == "invalid pbkdf2 rounds"
        ));
    }

    let mut magic = good;
    magic[0] = b'X';
    assert!(matches!(
        authenticate(&magic, PASSPHRASE),
        Err(VaultError::Corrupt(message)) if message.as_str() == "bad magic"
    ));

    let mismatched = BTreeMap::from([(
        "alice".to_string(),
        Credential {
            username: "bob".into(),
            password: Secret::from("x"),
        },
    )]);
    let under_other_name = seal(&VaultKey::create(PASSPHRASE)?, &binding(), &mismatched)?;
    assert!(matches!(
        authenticate(&under_other_name, PASSPHRASE),
        Err(VaultError::Corrupt(message))
            if message.as_str() == "a credential is stored under another username"
    ));
    Ok(())
}

#[test]
fn a_damaged_file_is_never_overwritten() -> TestResult {
    let scratch = Scratch::new("damaged");
    let path = scratch.vault_file();
    let good = sealed_image()?;
    std::fs::write(&path, &good[..30])?;
    let (bytes, digest) = read_file(&path)?;

    assert!(matches!(
        unlock(&path, PASSPHRASE),
        Err(VaultError::Corrupt(_))
    ));
    assert!(matches!(
        create_new(&path, &good),
        Err(VaultError::AlreadyExists(_))
    ));
    assert_eq!(
        read_file(&path)?,
        (bytes, digest),
        "the damaged bytes are still there"
    );
    Ok(())
}

#[test]
fn an_oversized_or_missing_file_is_refused() -> TestResult {
    let scratch = Scratch::new("oversized");
    let path = scratch.vault_file();
    OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&path)?
        .set_len(MAX_VAULT_FILE_BYTES + 1)?;
    assert!(matches!(read_file(&path), Err(VaultError::Corrupt(_))));

    let missing = scratch.0.join("absent.bin");
    assert!(matches!(read_file(&missing), Err(VaultError::NotFound(_))));
    assert_eq!(current_digest(&missing)?, None);
    Ok(())
}

#[test]
fn only_the_current_format_version_opens() -> TestResult {
    let good = sealed_image()?;
    for version in [0u8, 1, 3, u8::MAX] {
        let mut other = good.clone();
        other[VERSION_AT] = version;
        match authenticate(&other, PASSPHRASE) {
            Err(VaultError::Corrupt(message)) => assert_eq!(
                message, "unsupported format version",
                "version {version} is refused by name"
            ),
            Err(error) => panic!("version {version} failed with {error:?}"),
            Ok(_) => panic!("version {version} opened"),
        }
    }
    assert!(
        authenticate(&good, PASSPHRASE).is_ok(),
        "the current version opens"
    );
    Ok(())
}

#[test]
fn debug_output_never_prints_a_password() {
    let credential = Credential {
        username: "alice".into(),
        password: Secret::from("hunter2-secret"),
    };
    let profile = account("alice", "hunter2-secret", 1);
    let printed = format!("{credential:?} {profile:?}");
    assert!(
        printed.contains("alice"),
        "the username is shown: {printed}"
    );
    assert!(!printed.contains("hunter2-secret"), "{printed}");
}
