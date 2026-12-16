//! Shared `Arc<GruPolicy>` checkpoint cache keyed by canonical path metadata and SHA-256 digest so
//! multi-bot boss raids (for example 4 bots vs Kalphite Queen) share a single `2.7 MB` weight
//! buffer in RAM.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use sha2::{Digest, Sha256};

use crate::combat_engine::{BUNDLED_PVE_POLICY, BUNDLED_PVP_POLICY};
use crate::lockstep_gym::GruPolicy;

use super::NeuralCombatError;

/// Bundled general PvE checkpoint, compiled in only with `neural-combat`.
static BUNDLED_PVE_BYTES: &[u8] = include_bytes!("../../models/pve_general_gru.rlg");
/// Bundled Wilderness swarm PvP checkpoint, compiled in only with `neural-combat`.
static BUNDLED_PVP_BYTES: &[u8] = include_bytes!("../../models/pvp_wildy_swarm_gru.rlg");

/// Checkpoint bytes for a bundled policy key (`""` / `pve` / `bundled:pve`, `pvp` /
/// `bundled:pvp`; ASCII case-insensitive, surrounding whitespace ignored), else `None`.
fn bundled_policy_bytes(key: &str) -> Option<&'static [u8]> {
    let key = key.trim();
    let is = |name: &str| key.eq_ignore_ascii_case(name);
    if key.is_empty() || is(BUNDLED_PVE_POLICY) || is("bundled:pve") {
        Some(BUNDLED_PVE_BYTES)
    } else if is(BUNDLED_PVP_POLICY) || is("bundled:pvp") {
        Some(BUNDLED_PVP_BYTES)
    } else {
        None
    }
}

/// Shared immutable handle to a decoded [`GruPolicy`] and its 32-byte SHA-256 weight digest.
#[derive(Debug, Clone)]
pub struct NeuralPolicyHandle {
    policy: Arc<GruPolicy>,
    sha256: [u8; 32],
}

impl NeuralPolicyHandle {
    /// Shared process-wide cache load from a bundled policy key or `.rlg` file `path`.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, NeuralCombatError> {
        global_policy_cache().load_file(path)
    }

    /// Shared process-wide cache decode from in-memory `RLG2` / `RLG1` `bytes`.
    pub fn from_bytes_shared(bytes: &[u8]) -> Result<Self, NeuralCombatError> {
        global_policy_cache().load_bytes(bytes)
    }

    /// Borrow the shared `Arc<GruPolicy>` weight buffer.
    pub fn policy(&self) -> &Arc<GruPolicy> {
        &self.policy
    }

    /// Raw 32-byte SHA-256 digest of the serialized `RLG` checkpoint bytes.
    pub const fn sha256(&self) -> &[u8; 32] {
        &self.sha256
    }

    /// Lowercase 64-character hex SHA-256 digest of the checkpoint bytes.
    pub fn sha256_hex(&self) -> String {
        let mut out = String::with_capacity(64);
        for byte in self.sha256 {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "{byte:02x}");
        }
        out
    }

    /// True when `self` and `other` share the exact same heap allocation for [`GruPolicy`].
    pub fn shares_weights_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.policy, &other.policy)
    }
}

#[derive(Clone)]
struct PathStamp {
    len: u64,
    modified: Option<SystemTime>,
    sha256: [u8; 32],
}

#[derive(Default)]
struct CacheInner {
    by_sha: HashMap<[u8; 32], Arc<GruPolicy>>,
    by_path: HashMap<PathBuf, PathStamp>,
}

/// Thread-safe cache deduplicating decoded [`GruPolicy`] weights across slots by path and SHA-256.
#[derive(Default)]
pub struct NeuralPolicyCache {
    inner: Mutex<CacheInner>,
}

impl NeuralPolicyCache {
    /// Construct an empty policy weight cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of distinct [`GruPolicy`] weight buffers resident in this cache.
    pub fn cached_policy_count(&self) -> usize {
        self.inner
            .lock()
            .expect("neural policy cache mutex poisoned")
            .by_sha
            .len()
    }

    /// Load a bundled policy (`""` / `pve` / `bundled:pve`, `pvp` / `bundled:pvp`) or the `.rlg`
    /// file at `path`, returning the cached `Arc<GruPolicy>` if the bundled digest, file
    /// metadata or SHA-256 matches. A bundled key shadows a file of the same name.
    pub fn load_file(
        &self,
        path: impl AsRef<Path>,
    ) -> Result<NeuralPolicyHandle, NeuralCombatError> {
        let path_ref = path.as_ref();
        if let Some(bytes) = path_ref.to_str().and_then(bundled_policy_bytes) {
            return self.load_bytes(bytes);
        }
        let key = fs::canonicalize(path_ref).unwrap_or_else(|_| path_ref.to_path_buf());
        if let Ok(meta) = fs::metadata(&key) {
            let modified = meta.modified().ok();
            if let Some(hit) = self.lookup_by_path_meta(&key, meta.len(), modified) {
                return Ok(hit);
            }
            let bytes = fs::read(&key).map_err(crate::lockstep_gym::PolicyError::Io)?;
            let handle = self.load_bytes(&bytes)?;
            self.record_path_stamp(
                key,
                PathStamp {
                    len: meta.len(),
                    modified,
                    sha256: handle.sha256,
                },
            );
            return Ok(handle);
        }
        let bytes = fs::read(path_ref).map_err(crate::lockstep_gym::PolicyError::Io)?;
        self.load_bytes(&bytes)
    }

    /// Decode `bytes` (`RLG2` or `RLG1`) or reuse an existing `Arc<GruPolicy>` with matching SHA-256.
    pub fn load_bytes(&self, bytes: &[u8]) -> Result<NeuralPolicyHandle, NeuralCombatError> {
        let sha256 = sha256_of(bytes);
        {
            let guard = self
                .inner
                .lock()
                .expect("neural policy cache mutex poisoned");
            if let Some(existing) = guard.by_sha.get(&sha256) {
                return Ok(NeuralPolicyHandle {
                    policy: Arc::clone(existing),
                    sha256,
                });
            }
        }
        let decoded = Arc::new(GruPolicy::from_bytes(bytes)?);
        let mut guard = self
            .inner
            .lock()
            .expect("neural policy cache mutex poisoned");
        let policy = Arc::clone(
            guard
                .by_sha
                .entry(sha256)
                .or_insert_with(|| Arc::clone(&decoded)),
        );
        Ok(NeuralPolicyHandle { policy, sha256 })
    }

    fn lookup_by_path_meta(
        &self,
        key: &Path,
        len: u64,
        modified: Option<SystemTime>,
    ) -> Option<NeuralPolicyHandle> {
        let guard = self
            .inner
            .lock()
            .expect("neural policy cache mutex poisoned");
        let stamp = guard.by_path.get(key)?;
        if stamp.len != len || stamp.modified != modified {
            return None;
        }
        let policy = guard.by_sha.get(&stamp.sha256)?;
        Some(NeuralPolicyHandle {
            policy: Arc::clone(policy),
            sha256: stamp.sha256,
        })
    }

    fn record_path_stamp(&self, key: PathBuf, stamp: PathStamp) {
        self.inner
            .lock()
            .expect("neural policy cache mutex poisoned")
            .by_path
            .insert(key, stamp);
    }
}

fn sha256_of(bytes: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(bytes);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn global_policy_cache() -> &'static NeuralPolicyCache {
    static CACHE: OnceLock<NeuralPolicyCache> = OnceLock::new();
    CACHE.get_or_init(NeuralPolicyCache::new)
}
