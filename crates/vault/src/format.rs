//! The vault wire format and its crypto: the sealed file image, key
//! derivation, sealing and authentication.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;

use aes_gcm::aead::{Aead, AeadCore, KeyInit, OsRng, Payload};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use pbkdf2::pbkdf2_hmac;
use rand_core::RngCore;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::private_file::valid_component;
use crate::Secret;

const MAGIC: &[u8; 8] = b"274VAULT";
/// The credential-only format with its authenticated binding.
const SEALED_FORMAT_VERSION: u8 = 2;
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;
const KEY_LEN: usize = 32;
/// PBKDF2 iterations used when creating a new vault. Unlock reads the round
/// count from the file header and every save keeps it, so a file written at a
/// different count never breaks.
const PBKDF2_ROUNDS: u32 = 100_000;
/// Highest round count a vault file may declare. Unlock derives the key before
/// it can tell a wrong passphrase from a crafted file, so this bounds how long
/// a hostile file can stall it: at most twenty times the default work.
const MAX_PBKDF2_ROUNDS: u32 = 2_000_000;
const _: () = assert!(PBKDF2_ROUNDS <= MAX_PBKDF2_ROUNDS);
/// Magic, version, rounds, salt and nonce: every format's fixed header.
const HEADER_LEN: usize = MAGIC.len() + 1 + 4 + SALT_LEN + NONCE_LEN;
/// The longest canonical server profile name a binding carries.
const MAX_BINDING_SERVER: usize = 64;
/// The longest vault component a binding carries (one header length byte).
const MAX_BINDING_COMPONENT: usize = 255;

#[derive(Debug, thiserror::Error)]
pub enum VaultError {
    #[error("passphrase must not be empty")]
    EmptyPassphrase,
    #[error("vault already exists: {0}")]
    AlreadyExists(PathBuf),
    #[error("no vault at {0}")]
    NotFound(PathBuf),
    #[error("wrong passphrase")]
    WrongPassphrase,
    /// A recognized vault format older than the SQLite migration release.
    #[error("vault format predates 0.3.0; open it with 0.3.0 before upgrading")]
    LegacyFormat,
    #[error("invalid compiled settings envelope")]
    InvalidCompiledSettingsEnvelope,
    #[error("invalid compiled settings schema version")]
    InvalidCompiledSettingsSchemaVersion,
    #[error("compiled settings values must be an object")]
    CompiledSettingsValuesNotObject,
    /// A server profile or vault component that cannot bind a vault.
    #[error("invalid vault binding: {0}")]
    InvalidBinding(&'static str),
    /// The file at the path no longer holds the image a checked write or
    /// removal expected; nothing was written or removed.
    #[error("{path}: the vault file changed; nothing was written", path = .0.display())]
    Changed(PathBuf),
    /// A checked replacement renamed the new image into place, but syncing
    /// its directory failed: the new image may or may not survive a crash.
    /// The caller keeps its pending record and settles it against whichever
    /// image the file holds at the next unlock.
    #[error("{path}: the vault was replaced, but the replacement is not yet durable: {source}", path = .path.display())]
    Unsynced {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("corrupt vault file: {0}")]
    Corrupt(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// The non-secret metadata a credential-only vault authenticates: the
/// canonical (lowercase, alias-resolved) server profile and the configured
/// vault component (lowercase file name). A file sealed under another
/// binding fails the comparison even when it holds the same usernames.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct VaultBinding {
    server: String,
    component: String,
}

impl VaultBinding {
    /// Bind `server` and `component`, both compared and stored lowercase.
    pub fn new(server: &str, component: &str) -> Result<Self, VaultError> {
        let server = server.to_ascii_lowercase();
        let component = component.to_ascii_lowercase();
        if server.len() > MAX_BINDING_SERVER || !valid_component(&server) {
            return Err(VaultError::InvalidBinding("server profile"));
        }
        if component.len() > MAX_BINDING_COMPONENT || !valid_component(&component) {
            return Err(VaultError::InvalidBinding("vault component"));
        }
        Ok(Self { server, component })
    }

    /// The canonical server profile.
    pub fn server(&self) -> &str {
        &self.server
    }

    /// The configured vault component.
    pub fn component(&self) -> &str {
        &self.component
    }

    fn header_bytes(&self, out: &mut Vec<u8>) {
        out.push(self.server.len() as u8);
        out.extend_from_slice(self.server.as_bytes());
        out.push(self.component.len() as u8);
        out.extend_from_slice(self.component.as_bytes());
    }
}

/// One account's credential: its exact stored username and its password.
/// The username matches the account's profile row in the state database.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Credential {
    pub username: String,
    pub password: Secret,
}

impl std::fmt::Debug for Credential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credential")
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// The derived key of one vault and the KDF inputs it was derived with.
/// Every replacement of that vault keeps the salt and round count, so a
/// file converted from an old KDF keeps opening with the same passphrase.
#[derive(Clone)]
pub struct VaultKey {
    salt: [u8; SALT_LEN],
    key: Zeroizing<[u8; KEY_LEN]>,
    rounds: u32,
}

impl std::fmt::Debug for VaultKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VaultKey")
            .field("rounds", &self.rounds)
            .finish_non_exhaustive()
    }
}

impl VaultKey {
    /// A key for a **new** vault: a fresh salt and the current round count.
    /// The passphrase must satisfy [`check_new_passphrase`].
    pub fn create(passphrase: &str) -> Result<Self, VaultError> {
        check_new_passphrase(passphrase)?;
        let mut salt = [0u8; SALT_LEN];
        OsRng.fill_bytes(&mut salt);
        Ok(Self {
            salt,
            key: derive_key(passphrase, &salt, PBKDF2_ROUNDS),
            rounds: PBKDF2_ROUNDS,
        })
    }
}

/// What an authenticated vault file holds.
pub enum Opened {
    /// A credential-only file and the binding it authenticated.
    Sealed {
        binding: VaultBinding,
        credentials: BTreeMap<String, Credential>,
    },
}

/// The policy for a passphrase that will protect a **new** vault: it must not
/// be empty after surrounding whitespace is trimmed. Passphrase strength is
/// the user's choice. [`VaultKey::create`] applies it; a caller that prompts
/// can apply it first and ask again instead of failing late. [`authenticate`]
/// does not apply it (see there).
pub fn check_new_passphrase(passphrase: &str) -> Result<(), VaultError> {
    if passphrase.trim().is_empty() {
        Err(VaultError::EmptyPassphrase)
    } else {
        Ok(())
    }
}

pub(crate) fn refuse_old_version(bytes: &[u8]) -> Result<(), VaultError> {
    if bytes.starts_with(MAGIC)
        && bytes
            .get(MAGIC.len())
            .is_some_and(|version| *version < SEALED_FORMAT_VERSION)
    {
        Err(VaultError::LegacyFormat)
    } else {
        Ok(())
    }
}

/// Authenticate a vault file image with `passphrase`. Any non-empty
/// passphrase that decrypts the file is accepted, including one of only
/// whitespace: releases through 0.1.9.1 created vaults under that rule, and
/// the new-vault trim check must never lock them out.
pub fn authenticate(bytes: &[u8], passphrase: &str) -> Result<(VaultKey, Opened), VaultError> {
    if passphrase.is_empty() {
        return Err(VaultError::EmptyPassphrase);
    }
    let parsed = parse(bytes)?;
    let key = VaultKey {
        salt: parsed.salt,
        key: derive_key(passphrase, &parsed.salt, parsed.rounds),
        rounds: parsed.rounds,
    };
    let opened = open_parsed(&parsed, &key)?;
    Ok((key, opened))
}

/// Authenticate a vault file image with an already derived `key`: the
/// check of a replacement just published. A file under another salt or
/// round count is a wrong key.
pub fn authenticate_with_key(bytes: &[u8], key: &VaultKey) -> Result<Opened, VaultError> {
    let parsed = parse(bytes)?;
    if parsed.salt != key.salt || parsed.rounds != key.rounds {
        return Err(VaultError::WrongPassphrase);
    }
    open_parsed(&parsed, key)
}

fn open_parsed(parsed: &Parsed<'_>, key: &VaultKey) -> Result<Opened, VaultError> {
    let plaintext = Zeroizing::new(
        decrypt(&key.key, parsed.nonce, parsed.ciphertext, parsed.aad)
            .map_err(|_| VaultError::WrongPassphrase)?,
    );
    let credentials: BTreeMap<String, Credential> = serde_json::from_slice(&plaintext)
        .map_err(|error| serde_corruption("deserialize credentials", error))?;
    if credentials
        .iter()
        .any(|(name, credential)| *name != credential.username)
    {
        return Err(VaultError::Corrupt(
            "a credential is stored under another username".into(),
        ));
    }
    Ok(Opened::Sealed {
        binding: parsed.binding.clone(),
        credentials,
    })
}

/// Seal `credentials` under `key` and `binding` as a credential-only image.
/// The caller publishes it ([`crate::replace_checked`], [`crate::create_new`]).
pub fn seal(
    key: &VaultKey,
    binding: &VaultBinding,
    credentials: &BTreeMap<String, Credential>,
) -> Result<Vec<u8>, VaultError> {
    let mut out = SecretBuf(Zeroizing::new(Vec::with_capacity(4096)));
    serde_json::to_writer(&mut out, credentials)
        .map_err(|error| serde_corruption("serialize credentials", error))?;
    build_blob(key, binding, &out.0)
}

fn serde_corruption(context: &'static str, error: serde_json::Error) -> VaultError {
    VaultError::Corrupt(format!(
        "{context}: {:?} at line {} column {}",
        error.classify(),
        error.line(),
        error.column()
    ))
}

/// A `Vec` writer that grows by hand: `Vec`'s own doubling would free the old
/// allocation, plaintext and all, without zeroing it.
struct SecretBuf(Zeroizing<Vec<u8>>);

impl Write for SecretBuf {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if self.0.capacity() - self.0.len() < data.len() {
            let want = (self.0.len() + data.len()).max(self.0.capacity() * 2);
            let mut bigger = Zeroizing::new(Vec::with_capacity(want));
            bigger.extend_from_slice(&self.0);
            self.0 = bigger;
        }
        self.0.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn derive_key(passphrase: &str, salt: &[u8; SALT_LEN], rounds: u32) -> Zeroizing<[u8; KEY_LEN]> {
    let mut key = Zeroizing::new([0u8; KEY_LEN]);
    pbkdf2_hmac::<Sha256>(passphrase.as_bytes(), salt, rounds, key.as_mut());
    key
}

/// Header bytes (magic, version, rounds, salt, nonce and, in format 2, the
/// binding) followed by ciphertext || 16-byte GCM tag. Format 2
/// authenticates the whole header as associated data.
fn build_blob(
    key: &VaultKey,
    binding: &VaultBinding,
    plaintext: &[u8],
) -> Result<Vec<u8>, VaultError> {
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key.key.as_ref()));
    let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
    let mut blob = Vec::with_capacity(HEADER_LEN + 2 * 256 + plaintext.len() + TAG_LEN);
    blob.extend_from_slice(MAGIC);
    blob.push(SEALED_FORMAT_VERSION);
    blob.extend_from_slice(&key.rounds.to_le_bytes());
    blob.extend_from_slice(&key.salt);
    blob.extend_from_slice(&nonce);
    binding.header_bytes(&mut blob);
    let ciphertext = cipher
        .encrypt(
            &nonce,
            Payload {
                msg: plaintext,
                aad: &blob,
            },
        )
        .map_err(|_| VaultError::Corrupt("aes-gcm encrypt failed".into()))?;
    blob.extend_from_slice(&ciphertext);
    Ok(blob)
}

/// One parsed vault file image.
struct Parsed<'a> {
    salt: [u8; SALT_LEN],
    rounds: u32,
    nonce: &'a [u8],
    binding: VaultBinding,
    /// The authenticated header.
    aad: &'a [u8],
    ciphertext: &'a [u8],
}

fn parse(blob: &[u8]) -> Result<Parsed<'_>, VaultError> {
    if blob.len() < HEADER_LEN {
        return Err(VaultError::Corrupt("file too short".into()));
    }
    if &blob[..MAGIC.len()] != MAGIC {
        return Err(VaultError::Corrupt("bad magic".into()));
    }
    let version = blob[MAGIC.len()];
    refuse_old_version(blob)?;
    if version != SEALED_FORMAT_VERSION {
        return Err(VaultError::Corrupt("unsupported format version".into()));
    }
    let rounds = parse_rounds(blob)?;
    let mut salt = [0u8; SALT_LEN];
    salt.copy_from_slice(&blob[MAGIC.len() + 5..HEADER_LEN - NONCE_LEN]);
    let nonce = &blob[HEADER_LEN - NONCE_LEN..HEADER_LEN];
    let (binding, header_end) = parse_binding(blob)?;
    if blob.len() < header_end + TAG_LEN {
        return Err(VaultError::Corrupt("ciphertext too short".into()));
    }
    Ok(Parsed {
        salt,
        rounds,
        nonce,
        aad: &blob[..header_end],
        binding,
        ciphertext: &blob[header_end..],
    })
}

fn parse_rounds(blob: &[u8]) -> Result<u32, VaultError> {
    let rounds_bytes: [u8; 4] = blob[MAGIC.len() + 1..MAGIC.len() + 5]
        .try_into()
        .map_err(|_| VaultError::Corrupt("short rounds field".into()))?;
    let rounds = u32::from_le_bytes(rounds_bytes);
    if rounds == 0 || rounds > MAX_PBKDF2_ROUNDS {
        return Err(VaultError::Corrupt("invalid pbkdf2 rounds".into()));
    }
    Ok(rounds)
}

fn parse_binding(blob: &[u8]) -> Result<(VaultBinding, usize), VaultError> {
    let mut at = HEADER_LEN;
    let server = read_binding_field(blob, &mut at, "server")?;
    let component = read_binding_field(blob, &mut at, "component")?;
    let binding = VaultBinding::new(server, component)
        .ok()
        .filter(|binding| binding.server == server && binding.component == component)
        .ok_or_else(|| VaultError::Corrupt("invalid binding".into()))?;
    Ok((binding, at))
}

fn read_binding_field<'a>(
    blob: &'a [u8],
    at: &mut usize,
    what: &'static str,
) -> Result<&'a str, VaultError> {
    let len = *blob
        .get(*at)
        .ok_or_else(|| VaultError::Corrupt(format!("short {what} field")))? as usize;
    let bytes = blob
        .get(*at + 1..*at + 1 + len)
        .ok_or_else(|| VaultError::Corrupt(format!("short {what} field")))?;
    *at += 1 + len;
    std::str::from_utf8(bytes).map_err(|_| VaultError::Corrupt(format!("invalid {what}")))
}

fn decrypt(
    key: &[u8; KEY_LEN],
    nonce: &[u8],
    ciphertext: &[u8],
    aad: &[u8],
) -> Result<Vec<u8>, aes_gcm::Error> {
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    cipher.decrypt(
        Nonce::from_slice(nonce),
        Payload {
            msg: ciphertext,
            aad,
        },
    )
}
