//! Pre-freeze preparation. Source files are read-only; an Arc owns the staged
//! packs and snapshot until the last profile releases them. No persisted
//! identity sidecar is trusted, and clients share this result rather than
//! scanning or copying a snapshot per bot.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::net::{SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use super::fill::NetworkSnapshot;
use super::http::HttpFetch;
use super::{FetchEndpoint, JagRefresh};
use crate::content_identity::DecodedContentIdentity;
use crate::io::{ClientRevision, JagFile, OnDemand};
use crate::Transport;

pub struct RuntimeCacheRequest<'a> {
    pub revision: ClientRevision,
    pub transport: Transport,
    /// Read-only source packs and optional main_file_cache store.
    pub jag_source: &'a Path,
    /// Retained snapshots and parent of process-owned runtime directories.
    pub snapshot_root: &'a Path,
    pub asset_host: &'a str,
    pub asset_port: u16,
    pub game_host: &'a str,
    pub game_port: u16,
}

#[derive(Debug)]
pub struct PreparedRuntimeCache {
    owned: Arc<OwnedDirectory>,
    pub jag_dir: PathBuf,
    pub snapshot_dir: PathBuf,
    pub version: String,
    pub expected_crc: [i32; 9],
    pub identity: DecodedContentIdentity,
    pub transfer_sha256: BTreeMap<String, String>,
    pub source: String,
    pub asset_host: String,
    pub asset_port: u16,
    pub fetched: Vec<String>,
    pub reused: Vec<String>,
    /// Read-only original `main_file_cache` when identity-checked maps exist.
    pub store_dir: Option<PathBuf>,
    /// Content-identity overlay for completed ondemand payloads.
    pub persist_dir: PathBuf,
    /// Indexed, read-only maps from the actual-byte-verified runtime copy.
    pub map_archive: Arc<PreparedMapArchive>,
}

impl PreparedRuntimeCache {
    pub fn unpack_root(&self) -> &Path {
        &self.owned.path
    }
}

/// A capability for the verified decoded maps, not a path or digest sidecar.
/// One file/index is shared by the session's OnDemand hub. Holding it also
/// keeps the private runtime directory alive; no decoded world is cloned per bot.
#[derive(Debug)]
pub struct PreparedMapArchive {
    file: Mutex<File>,
    records: HashMap<i32, (u64, u32)>,
    revision: ClientRevision,
    content_id: String,
    jag_dir: PathBuf,
    owned: Arc<OwnedDirectory>,
}

impl PartialEq for PreparedMapArchive {
    fn eq(&self, other: &Self) -> bool {
        self.revision == other.revision
            && self.content_id == other.content_id
            && self.jag_dir == other.jag_dir
            && self.owned.path == other.owned.path
    }
}

impl Eq for PreparedMapArchive {}

fn scan_map_records(file: &mut File) -> Result<HashMap<i32, (u64, u32)>, String> {
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    let mut records = HashMap::new();
    let mut position = 0u64;
    while position < size {
        let mut header = [[0u8; 4]; 2];
        file.read_exact(header.as_flattened_mut())
            .map_err(|e| e.to_string())?;
        let [id, len] = header;
        let id = i32::try_from(u32::from_le_bytes(id)).map_err(|e| e.to_string())?;
        let len = u32::from_le_bytes(len);
        let payload = position.checked_add(8).ok_or("map offset overflow")?;
        position = payload
            .checked_add(u64::from(len))
            .ok_or("map length overflow")?;
        if position > size || records.insert(id, (payload, len)).is_some() {
            return Err("invalid prepared map record".into());
        }
        file.seek(SeekFrom::Start(position))
            .map_err(|e| e.to_string())?;
    }
    Ok(records)
}

impl PreparedMapArchive {
    fn open(
        snapshot_dir: &Path,
        revision: ClientRevision,
        identity: &DecodedContentIdentity,
        jag_dir: &Path,
        owned: Arc<OwnedDirectory>,
    ) -> Result<Self, String> {
        let mut file = File::open(snapshot_dir.join("maps.bin")).map_err(|e| e.to_string())?;
        let records = scan_map_records(&mut file)?;
        Ok(Self {
            file: Mutex::new(file),
            records,
            revision,
            content_id: identity.content_id_hex(),
            jag_dir: jag_dir.to_owned(),
            owned,
        })
    }

    pub(crate) fn matches_binding(
        &self,
        revision: ClientRevision,
        content_id: &str,
        jag_dir: &Path,
    ) -> bool {
        self.revision == revision && self.content_id == content_id && self.jag_dir == jag_dir
    }

    pub(crate) fn unpack_root(&self) -> &Path {
        &self.owned.path
    }

    pub(crate) fn contains(&self, id: i32) -> bool {
        self.records.contains_key(&id)
    }

    pub(crate) fn read(&self, id: i32) -> io::Result<Option<Vec<u8>>> {
        let Some(&(offset, len)) = self.records.get(&id) else {
            return Ok(None);
        };
        let mut file = self.file.lock().unwrap_or_else(|p| p.into_inner());
        file.seek(SeekFrom::Start(offset))?;
        let mut data = vec![0; len as usize];
        file.read_exact(&mut data)?;
        Ok(Some(data))
    }
}

#[derive(Debug)]
struct OwnedDirectory {
    path: PathBuf,
    _retention: RetentionLease,
}
impl Drop for OwnedDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Registered outside the retained directory, under the short revision lock.
/// The map capability also holds this lease, protecting its persistence overlay.
#[derive(Debug)]
struct RetentionLease(PathBuf);

impl Drop for RetentionLease {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[derive(Debug)]
pub enum RuntimeCacheError {
    Asset {
        kind: crate::client::client::AssetFetchError,
        message: String,
    },
    /// The system resolver could not look up an update server's name
    /// (`host`). This is a connection failure.
    Lookup {
        host: String,
        message: String,
    },
    Other(String),
}

impl RuntimeCacheError {
    pub fn is_connection(&self) -> bool {
        matches!(
            self,
            Self::Asset {
                kind: crate::client::client::AssetFetchError::Connection
                    | crate::client::client::AssetFetchError::Incomplete,
                ..
            } | Self::Lookup { .. }
        )
    }

    /// The update server name that the system resolver could not look up.
    pub fn failed_lookup(&self) -> Option<&str> {
        match self {
            Self::Lookup { host, .. } => Some(host),
            _ => None,
        }
    }
}

impl std::fmt::Display for RuntimeCacheError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Asset { message, .. } | Self::Lookup { message, .. } | Self::Other(message) => {
                f.write_str(message)
            }
        }
    }
}

impl std::error::Error for RuntimeCacheError {}

impl From<String> for RuntimeCacheError {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

impl From<&str> for RuntimeCacheError {
    fn from(message: &str) -> Self {
        Self::Other(message.into())
    }
}

impl From<super::UnpackError> for RuntimeCacheError {
    fn from(error: super::UnpackError) -> Self {
        match error.asset_failure {
            Some(kind) => Self::Asset {
                kind,
                message: error.message,
            },
            None => Self::Other(error.message),
        }
    }
}

/// Parse `.runtime-<pid>-<n>` where both sides are exact non-empty decimal runs.
/// Pid must be a positive value representable as a platform process id (never 0).
fn parse_runtime_staging_name(name: &str) -> Option<(u32, u64)> {
    let rest = name.strip_prefix(".runtime-")?;
    let (pid_str, n_str) = rest.split_once('-')?;
    if pid_str.is_empty()
        || n_str.is_empty()
        || !pid_str.bytes().all(|b| b.is_ascii_digit())
        || !n_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let pid: u32 = pid_str.parse().ok()?;
    let n: u64 = n_str.parse().ok()?;
    if !is_valid_foreign_pid(pid) {
        return None;
    }
    Some((pid, n))
}

/// Pid values safe to probe and to treat as foreign staging owners.
pub(super) fn is_valid_foreign_pid(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(unix)]
    {
        // Positive pid_t only; never hand 0/negative to kill(2).
        libc::pid_t::try_from(pid).is_ok_and(|p| p > 0)
    }
    #[cfg(not(unix))]
    {
        // Windows process ids are DWORD: every nonzero u32 is probeable.
        true
    }
}

/// Windows `ERROR_INVALID_PARAMETER`. Only this `OpenProcess` failure means dead.
#[cfg(any(windows, test))]
const OPEN_PROCESS_DEAD: u32 = 87;

/// Windows `ERROR_ACCESS_DENIED`. This failure means the process may still be live.
#[cfg(any(windows, test))]
const OPEN_PROCESS_ACCESS_DENIED: u32 = 5;

#[cfg(windows)]
const _: () = {
    assert!(windows_sys::Win32::Foundation::ERROR_INVALID_PARAMETER == OPEN_PROCESS_DEAD);
    assert!(windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED == OPEN_PROCESS_ACCESS_DENIED);
};

/// Classify an `OpenProcess` failure from an injected code.
///
/// Only `ERROR_INVALID_PARAMETER` means the process is gone. Access denied and
/// every other error mean it may still be live.
#[cfg(any(windows, test))]
fn open_process_failure_means_alive(error: u32) -> bool {
    error != OPEN_PROCESS_DEAD
}

/// True when `pid` still appears to own a live process. Unknown results count as
/// alive so a staging directory that might still be in use is never deleted.
pub fn process_is_alive(pid: u32) -> bool {
    if !is_valid_foreign_pid(pid) {
        // Invalid/special pids are treated as live so their dirs are kept.
        return true;
    }
    #[cfg(unix)]
    {
        let pid_t = pid as libc::pid_t;
        // SAFETY: signal 0 performs no delivery; it only probes existence/permissions.
        // `pid_t` is a positive value checked by `is_valid_foreign_pid`.
        let result = unsafe { libc::kill(pid_t, 0) };
        if result == 0 {
            return true;
        }
        match std::io::Error::last_os_error().raw_os_error() {
            Some(libc::EPERM) => true,
            Some(libc::ESRCH) => false,
            _ => true,
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };

        // SAFETY: query-only open; handle is closed before return on every path.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            // SAFETY: OpenProcess failed and set the thread last-error we read here.
            let err = unsafe { GetLastError() };
            // Only the documented no-such-process failure means dead. ACCESS_DENIED
            // and every other error are treated as alive (keep the directory).
            return open_process_failure_means_alive(err);
        }
        let mut exit_code = 0u32;
        // SAFETY: `handle` is a process handle from OpenProcess above.
        let ok = unsafe { GetExitCodeProcess(handle, &mut exit_code) };
        // SAFETY: closes the handle opened above.
        unsafe {
            let _ = CloseHandle(handle);
        };
        if ok == 0 {
            return true;
        }
        exit_code == STILL_ACTIVE as u32
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        true
    }
}

/// Walk `root` and remove `.runtime-<pid>-<n>` left by dead foreign processes.
/// `is_alive` is injected so tests can supply a deterministic probe.
fn sweep_runtime_staging(root: &Path, self_pid: u32, is_alive: impl Fn(u32) -> bool) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        let Some((pid, _)) = parse_runtime_staging_name(name) else {
            continue;
        };
        if pid == self_pid || is_alive(pid) {
            continue;
        }
        let _ = std::fs::remove_dir_all(entry.path());
    }
}

/// Once per process per snapshot root, drop `.runtime-<pid>-<n>` directories left
/// by dead foreign processes. Errors and non-matching names are ignored.
fn sweep_leaked_runtime_staging(snapshot_root: &Path) {
    static SWEPT_ROOTS: LazyLock<Mutex<HashSet<PathBuf>>> =
        LazyLock::new(|| Mutex::new(HashSet::new()));
    {
        let mut guard = match SWEPT_ROOTS.lock() {
            Ok(g) => g,
            Err(e) => e.into_inner(),
        };
        if guard.contains(snapshot_root) {
            return;
        }
        guard.insert(snapshot_root.to_path_buf());
    }

    sweep_runtime_staging(snapshot_root, std::process::id(), process_is_alive);
}

/// Prepare a runtime cache in one call: [`RuntimeCacheFill`] stepped with no
/// deadline until it is ready.
pub fn prepare_runtime_cache(
    request: &RuntimeCacheRequest<'_>,
) -> Result<Arc<PreparedRuntimeCache>, RuntimeCacheError> {
    let mut fill = RuntimeCacheFill::begin(request);
    loop {
        if let RuntimeCacheStep::Ready(prepared) = fill.step(None)? {
            return Ok(prepared);
        }
    }
}

/// Outcome of one [`RuntimeCacheFill::step`].
#[derive(Debug)]
pub enum RuntimeCacheStep {
    /// More steps follow. During an update-server fill `total` is the number
    /// of required entries and `written` the records written so far.
    Continue {
        written: u32,
        total: Option<u32>,
    },
    Ready(Arc<PreparedRuntimeCache>),
}

/// [`prepare_runtime_cache`] in bounded steps for a cooperative scheduler.
/// One step does one of: the asset host's name lookup; the `/crc` request;
/// the preparation and retention locks; one JAG pack; the retained or
/// local-store snapshot; the game host's name lookup; the start of the
/// update-server fill; the update-server fill; the publication; the decoded
/// identity; retention, pruning and the map index. With a deadline, a step
/// waits for the update server and for the locks only until the deadline:
/// an unfinished HTTP request or a lock that another holder keeps continues
/// in the next step. A name lookup step is the one exception: it can run
/// past its deadline by as long as the system resolver takes, once per
/// host per fill (`looked_up`). The fill reports each such step to the
/// observer that [`Self::observe_slow_lookups`] sets, and writes nothing
/// itself. The calls and their order are those of the one-call preparation.
///
/// Between steps the fill holds the preparation lock, the retention lease,
/// the runtime and staging directories, an HTTP request in flight and the
/// fill's OnDemand worker. Dropping it before it is ready, or after an
/// error, stops the worker (it does not wait for the update server's
/// handshake or for a name lookup) and removes the staging and runtime
/// directories, the lease and the lock, in that order. Nothing is
/// published, so a later fill starts again cleanly.
pub struct RuntimeCacheFill {
    request: OwnedRuntimeCacheRequest,
    lookups: Lookups,
    slow_lookups: Option<fn(&SlowLookup<'_>)>,
    stage: Stage,
}

/// A name lookup step of a [`RuntimeCacheFill`] that ended after its
/// deadline. This is the one exception to the step deadline (see
/// [`RuntimeCacheFill`]). The fill gives it to the observer that
/// [`RuntimeCacheFill::observe_slow_lookups`] sets, for the caller's log.
#[derive(Debug, Clone, Copy)]
pub struct SlowLookup<'a> {
    /// `"asset host"` or `"game host"`.
    pub role: &'static str,
    /// The name that the fill looked up.
    pub host: &'a str,
    /// The time that the system resolver took.
    pub took: Duration,
    /// The time from the step deadline to the end of the lookup.
    pub past_deadline: Duration,
}

/// The server addresses that this fill looked up, each at most once
/// ([`looked_up`]), kept until the fill ends.
#[derive(Default)]
struct Lookups {
    /// The asset host's, for the `/crc` request and the stepped JAG
    /// requests.
    asset: Option<Vec<SocketAddr>>,
    /// The game host's, for the OnDemand worker, which never looks up a
    /// name itself.
    game: Option<Vec<SocketAddr>>,
}

/// The addresses of `host` at `port` in `slot`; if the fill has not looked
/// them up yet, look them up now, keep them in `slot` and return `Ok(None)`:
/// the lookup ends the step.
///
/// Exception to the step deadline: the standard library and the system
/// resolver have no non-blocking or cancellable name lookup, and the fill
/// adds no thread, so this step can run past `until` by as long as the
/// resolver takes. To keep that cost small, the step does the lookup and
/// nothing else, the fill looks up each host at most once and keeps the
/// addresses until it ends, and a step that runs past its deadline goes to
/// `observer` (a failed lookup too). The OnDemand worker gets only
/// addresses, so a cancel never waits for a lookup.
fn looked_up<'a>(
    slot: &'a mut Option<Vec<SocketAddr>>,
    observer: Option<fn(&SlowLookup<'_>)>,
    role: &'static str,
    host: &str,
    port: u16,
    until: Option<Instant>,
) -> io::Result<Option<&'a [SocketAddr]>> {
    if slot.is_some() {
        return Ok(slot.as_deref());
    }
    let started = Instant::now();
    let addrs = (host, port).to_socket_addrs();
    let ended = Instant::now();
    if let (Some(observer), Some(until)) = (observer, until.filter(|until| ended > *until)) {
        observer(&SlowLookup {
            role,
            host,
            took: ended - started,
            past_deadline: ended - until,
        });
    }
    *slot = Some(addrs?.collect());
    Ok(None)
}

struct OwnedRuntimeCacheRequest {
    revision: ClientRevision,
    transport: Transport,
    jag_source: PathBuf,
    snapshot_root: PathBuf,
    asset_host: String,
    asset_port: u16,
    game_host: String,
    game_port: u16,
}

impl OwnedRuntimeCacheRequest {
    fn endpoint(&self) -> FetchEndpoint<'_> {
        FetchEndpoint {
            transport: self.transport,
            host: &self.asset_host,
            port: self.asset_port,
        }
    }
}

enum Stage {
    /// The `/crc` request, once a stepped one has started.
    Negotiate(Option<Box<HttpFetch>>),
    /// The namespace lock, once taken, waits here for the retention lock.
    Lock(Negotiation, Option<super::PreparationLock>),
    /// The pack slot, and its download once a stepped one has started.
    Jag(Box<Held>, usize, Option<Box<HttpFetch>>),
    Snapshot(Box<Held>),
    LocalStore(Box<Held>),
    /// The local store failed: start the update-server fill, after the game
    /// host's name lookup if the fill has not done it yet.
    Worker(Box<Held>, Box<JagFile>),
    Network(Box<Held>),
    Publish(Box<Held>),
    Identity(Box<Held>),
    Finish(Box<Held>, DecodedContentIdentity),
    /// Retention is done; pruning waits for the retention lock.
    Prune(Box<Held>, DecodedContentIdentity, Retained),
    /// Ready, failed or dropped: nothing is held.
    Done,
}

/// Where the finish step left the retained copy.
struct Retained {
    persist_dir: PathBuf,
    /// Retention succeeded, so the revision's older copies are pruned.
    prune: bool,
}

struct Negotiation {
    checksums: [i32; 9],
    revision_root: PathBuf,
    negotiation_key: String,
}

/// State that lives across steps. Fields drop in declaration order: the
/// worker stops before the staging directory goes, and the lock is last.
struct Held {
    worker: Option<OnDemand>,
    snapshot: Option<NetworkSnapshot>,
    owned: Arc<OwnedDirectory>,
    _lock: super::PreparationLock,
    checksums: [i32; 9],
    revision_root: PathBuf,
    negotiation_key: String,
    negotiation_root: PathBuf,
    jag_sources: Vec<PathBuf>,
    jag_dir: PathBuf,
    refresh: JagRefresh,
    files: Option<SnapshotFiles>,
    local_error: String,
    entries: Option<u32>,
}

/// Paths and digests fixed once the JAG packs are in place.
struct SnapshotFiles {
    transfer_sha256: BTreeMap<String, String>,
    versionlist: Vec<u8>,
    version: String,
    snapshot_dir: PathBuf,
    retained_root: PathBuf,
    retained: PathBuf,
    source: String,
    needs_retention: bool,
}

impl Held {
    fn files(&self) -> &SnapshotFiles {
        self.files
            .as_ref()
            .expect("snapshot files follow the JAG stage")
    }

    fn files_mut(&mut self) -> &mut SnapshotFiles {
        self.files
            .as_mut()
            .expect("snapshot files follow the JAG stage")
    }

    fn cache(&self) -> Result<&str, RuntimeCacheError> {
        Ok(self
            .jag_dir
            .to_str()
            .ok_or("runtime cache path is not UTF-8")?)
    }

    fn root(&self) -> Result<&str, RuntimeCacheError> {
        Ok(self
            .owned
            .path
            .to_str()
            .ok_or("runtime snapshot path is not UTF-8")?)
    }

    fn progress(&self) -> RuntimeCacheStep {
        RuntimeCacheStep::Continue {
            written: self.entries.unwrap_or(0),
            total: self.entries,
        }
    }
}

#[path = "runtime_fill.rs"]
mod runtime_fill;

#[path = "runtime_retention.rs"]
mod runtime_retention;
#[cfg(test)]
use runtime_retention::prune_retained_copies_with_liveness;
use runtime_retention::{
    hashes, negotiation_key, prune_retained_copies, register_retention_owner, retained_jag_sources,
};

#[cfg(test)]
#[path = "runtime_tests.rs"]
mod tests;
