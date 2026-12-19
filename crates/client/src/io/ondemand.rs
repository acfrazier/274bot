//! Port of `~/experiments/Server/webclient/src/io/OnDemand.ts` plus the Java
//! `OnDemand.java` worker thread. The TS Worker boundary becomes one OS
//! thread (the spec's "OnDemand thread"): the client-side handle owns the
//! version tables and the TS `requests`/`completed` bookkeeping; the worker
//! owns the engine ondemand socket pump — a second connection to the game
//! port, Java `Client.portOff + 43594` — and posts completed files back.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, Read};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, LazyLock, Mutex, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};

use crate::dash3d::model::ModelProvider;
use crate::datastruct::{Arena, LinkList, LinkList2, LinkableTrait, Links};
use crate::io::client_stream::{ClientStream, LoginCancel};
use crate::io::jagfile::JagFile;
use crate::io::packet::Packet;
use crate::io::ClientRevision;
use crate::unpack::PreparedMapArchive;
use crate::Transport;

/// Reconnect gate in Java `OnDemand.send`: the socket is not reopened within
/// 4 s of the last open. Spawn starts past the gate (first send is not
/// gated) and `DropSocket` resets it so a relogin reconnects immediately.
/// After a dead socket (accept-then-close) the 4 s gate is skipped only for
/// the first reconnect following a network completion; repeated recoveries
/// without progress back off exponentially up to this bound. A refused
/// connect still starts the 4 s Java gate so `fail_count` does not race
/// `maininit`'s `> 3` error.
const SOCKET_OPEN_GATE: Duration = Duration::from_millis(4000);
const RECONNECT_BACKOFF_START: Duration = Duration::from_millis(20);

/// One requested file, Java `OnDemandRequest` / TS `OnDemandRequest`. Implements
/// `LinkableTrait` so requests sit on the TS `LinkList2` and completed files on
/// the `LinkList`, using the two independent link chains as in TS.
pub struct OnDemandRequest {
    pub archive: i32,
    pub file: i32,
    pub data: Option<Vec<u8>>,
    pub cycle: i32,
    pub urgent: bool,
    links: Links,
    decoded: bool,
}

impl OnDemandRequest {
    fn new(archive: i32, file: i32) -> Self {
        OnDemandRequest {
            archive,
            file,
            data: None,
            cycle: 0,
            urgent: true,
            links: Links::new(0),
            decoded: false,
        }
    }
}

impl LinkableTrait for OnDemandRequest {
    fn links(&self) -> &Links {
        &self.links
    }

    fn links_mut(&mut self) -> &mut Links {
        &mut self.links
    }

    fn sentinel() -> Self {
        OnDemandRequest::new(0, 0)
    }
}

/// TS `OnDemandProvider` (`requestModel`).
pub trait OnDemandProvider {
    fn request_model(&mut self, id: i32);
}

/// `'static` bridge from the process-wide `Model` store to this OnDemand's
/// worker (`Model.init`'s provider hook). It owns a clone of the command
/// sender, so it can outlive the `Client` that created it; the worker is
/// shared state, not owned here. Archive-0 requests mirror
/// `OnDemand::request(0, id)` (without the request-list dedupe — the
/// engine tolerates repeats, and `request_download` retries until the
/// model unpacks).
pub(crate) struct ModelProviderHandle {
    tx: mpsc::Sender<WorkerCommand>,
}

impl ModelProvider for ModelProviderHandle {
    fn request_model(&mut self, id: i32) {
        let _ = self.tx.send(WorkerCommand::Request {
            archive: 0,
            file: id,
        });
    }
}

/// Client → worker commands (TS `postMessage` inbound messages).
enum WorkerCommand {
    Request {
        archive: i32,
        file: i32,
    },
    PrefetchPriority {
        archive: i32,
        file: i32,
        priority: i32,
    },
    Prefetch {
        archive: i32,
        file: i32,
    },
    ClearPrefetches,
    /// Logout: the engine dropped the update connection, so drop the
    /// worker's stream and reset the reconnect state. Unlike `Stop`, the
    /// worker and the version tables stay alive for the next login.
    DropSocket,
    Stop,
}

/// Worker → client messages (TS `onmessage` outbound messages).
#[derive(Clone)]
enum WorkerMessage {
    Completed {
        archive: i32,
        file: i32,
        urgent: bool,
        data: Option<Arc<Vec<u8>>>,
        decoded: bool,
    },
    Message(String),
    FailCount(i32),
}

/// One OnDemand OS thread + byte-15 socket per `(host, port)`. Fifty
/// `Client`s subscribe; they do not each open an update connection.
struct OnDemandHub {
    cmd: mpsc::Sender<WorkerCommand>,
    subs: Arc<Mutex<HashMap<u64, mpsc::Sender<WorkerMessage>>>>,
    clients: AtomicUsize,
    ingame_n: AtomicUsize,
    running: Arc<AtomicBool>,
    ingame: Arc<AtomicBool>,
    handle: Mutex<Option<JoinHandle<()>>>,
    identity: Option<HubIdentity>,
    /// Cold-fill hub only: the last detach fires it before the join, so a
    /// worker that waits for the update server's connect or handshake
    /// returns at once ([`Worker::open_socket`]).
    handshake_cancel: Option<LoginCancel>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HubIdentity {
    transport: Transport,
    revision: ClientRevision,
    cache_dir: String,
    content_id: String,
    file_store_dir: Option<String>,
    persist_dir: Option<String>,
    tables_sha256: [u8; 32],
    map_archive: Option<Arc<PreparedMapArchive>>,
    /// Bot-host cold cache fill hub ([`OnDemand::new_cold_fill`]). Part of the
    /// identity so an in-game handle never joins a fill hub, or the reverse.
    cold_fill: bool,
}

/// The hub a bound ([`OnDemand::new_bound`]) or cold-fill
/// ([`OnDemand::new_cold_fill`]) handle serves: the paired transport and
/// protocol revision, the update server at `host`:`port`, and the frozen
/// resource identity (`cache_dir`, `content_id`, `file_store_dir`).
#[derive(Clone, Copy, Debug)]
pub struct OnDemandBinding<'a> {
    pub transport: Transport,
    pub revision: ClientRevision,
    pub host: &'a str,
    pub port: u16,
    pub cache_dir: &'a str,
    pub content_id: &'a str,
    pub file_store_dir: Option<&'a str>,
}

struct BoundHubIdentity<'a> {
    transport: Transport,
    revision: ClientRevision,
    cache_dir: &'a str,
    content_id: &'a str,
    file_store_dir: Option<&'a str>,
    persist_dir: Option<&'a str>,
    map_archive: Option<Arc<PreparedMapArchive>>,
    /// The update server's addresses for a cold-fill hub, looked up by the
    /// fill; `None` for every other hub.
    cold_fill_addrs: Option<&'a [SocketAddr]>,
}

/// Cold-fill worker only: how it connects to the update server.
struct ColdConnect {
    /// The update server's addresses, looked up by the fill before the
    /// worker starts. The worker never calls the resolver, so nothing that
    /// joins it waits for a name lookup.
    addrs: Vec<SocketAddr>,
    /// Lets the hub's last detach stop the connect and handshake from
    /// another thread.
    cancel: LoginCancel,
}

static NEXT_SLOT: AtomicUsize = AtomicUsize::new(1);

type HubMap = HashMap<(String, u16), Arc<OnDemandHub>>;
type HubGuard = std::sync::MutexGuard<'static, Option<HubMap>>;
type WorkerEnds = (
    mpsc::Sender<WorkerCommand>,
    mpsc::Receiver<WorkerMessage>,
    Arc<AtomicBool>,
    Arc<AtomicBool>,
    u64,
);

static HUBS: Mutex<Option<HubMap>> = Mutex::new(None);

fn hubs() -> HubGuard {
    HUBS.lock().unwrap_or_else(|p| p.into_inner())
}

/// The immutable versionlist tables every bot's `OnDemand` reads. Parsed once
/// per distinct versionlist and shared process-wide ([`intern_tables`]).
#[derive(PartialEq, Eq, Default)]
struct OnDemandTables {
    /// `versions[archive][file]` from the versionlist jag (Java `versions`).
    versions: Vec<Vec<i32>>,
    /// `crcs[archive][file]` (Java `crcs`).
    crcs: Vec<Vec<i32>>,
    /// `modelUse` — per-model priority flags.
    model_use: Vec<i32>,
    /// `mapIndex`/`mapLand`/`mapLoc`/`mapFree` — per-square map files.
    map_index: Vec<i32>,
    map_land: Vec<i32>,
    map_loc: Vec<i32>,
    map_free: Vec<i32>,
    /// `animFrameIndex`.
    anim_frame_index: Vec<i32>,
    /// `midiJingle` — per-midi jingle flag.
    midi_jingle: Vec<i32>,
}

static EMPTY_TABLES: LazyLock<Arc<OnDemandTables>> = LazyLock::new(Arc::default);

/// Live tables of every `OnDemand` in the process, so identical versionlists
/// (one per bot) share one allocation.
static TABLES: Mutex<Vec<Weak<OnDemandTables>>> = Mutex::new(Vec::new());

fn intern_tables(fresh: OnDemandTables) -> Arc<OnDemandTables> {
    let mut live = TABLES.lock().unwrap_or_else(|p| p.into_inner());
    live.retain(|weak| weak.strong_count() > 0);
    for weak in live.iter() {
        if let Some(shared) = weak.upgrade() {
            if *shared == fresh {
                return shared;
            }
        }
    }
    let shared = Arc::new(fresh);
    live.push(Arc::downgrade(&shared));
    shared
}

pub struct OnDemand {
    tables: Arc<OnDemandTables>,
    /// False for `new_unconnected`: without a versionlist there is nothing to
    /// validate against, so `request` accepts any file (test constructor only).
    has_tables: bool,

    /// TS `OnDemand.message`, updated from worker posts.
    pub message: String,
    /// TS `OnDemand.failCount`.
    pub fail_count: i32,
    /// TS `OnDemand.cycle`; bumped once per `run()`.
    pub cycle: i32,
    running: bool,

    /// TS `requests` LinkList2 over an arena this OnDemand owns.
    arena: Arena<OnDemandRequest>,
    requests: LinkList2<OnDemandRequest>,
    /// TS `completed` LinkList: finished files awaiting `loop_request`.
    completed: LinkList<OnDemandRequest>,

    /// Worker command channel; `None` for `new_unconnected` (no worker).
    tx: Option<mpsc::Sender<WorkerCommand>>,
    rx: mpsc::Receiver<WorkerMessage>,
    worker: Option<JoinHandle<()>>,
    /// Shared `app.ingame` snapshot for the worker's priority byte and the
    /// no-timeout keepalive (TS `setIngame`).
    ingame: Arc<AtomicBool>,
    worker_running: Arc<AtomicBool>,
    /// Hub this handle is subscribed to (`None` for `new_unconnected`).
    hub_key: Option<(String, u16)>,
    slot_id: Option<u64>,
    /// Files this handle `request`ed or prefetched; drain ignores Completeds
    /// for files a sibling asked for (archive-93 map prefetches included).
    want: HashSet<(i32, i32)>,
    reported_ingame: bool,
}

/// The Java `OnDemand.run` loop + socket pump, one OS thread per OnDemand.
/// Owns the `queue`/`missing`/`pending`/`prefetches` lists and the
/// `ClientStream` to the engine ondemand socket.
struct Worker {
    commands: mpsc::Receiver<WorkerCommand>,
    versions: Vec<Vec<i32>>,
    crcs: Vec<Vec<i32>>,
    priorities: Vec<Vec<i32>>,
    top_priority: i32,
    queue: VecDeque<OnDemandRequest>,
    missing: VecDeque<OnDemandRequest>,
    pending: Vec<OnDemandRequest>,
    prefetches: VecDeque<OnDemandRequest>,
    message: String,
    fail_count: i32,
    urgent_count: i32,
    request_count: i32,
    loaded_prefetch_files: i32,
    total_prefetch_files: i32,
    buf: [u8; 500],
    part_offset: i32,
    part_available: i32,
    packet_cycle: i32,
    no_timeout_cycle: i32,
    active: bool,
    /// When `send` may open the update socket again: Java's `socketOpenTime`
    /// plus [`SOCKET_OPEN_GATE`] (or plus the reconnect backoff).
    next_socket_open: Instant,
    current: Option<usize>,
    stream: Option<ClientStream>,
    host: String,
    port: u16,
    transport: Option<Transport>,
    revision: Option<ClientRevision>,
    /// Some when the `main_file_cache` file store is present (Java
    /// `app.fileStreams[0] != null`).
    cache_dir: Option<String>,
    /// Content-identity overlay for completed ondemand files (gzip + trailer).
    persist_dir: Option<PathBuf>,
    /// Already verified decoded map records from the owned runtime snapshot.
    map_archive: Option<Arc<PreparedMapArchive>>,
    /// Cold-fill hub only: end the between-cycle wait once a response is
    /// readable ([`Worker::idle`]). False for every in-game hub.
    wake_on_response: bool,
    /// This loop's Java cycle (20 or 50 ms) and when a cold-fill worker last
    /// counted one for the resend and reconnect timeouts.
    java_cycle: Duration,
    counted_at: Instant,
    /// Cold-fill hub only: the update server's looked-up addresses and the
    /// cancel for its connect and handshake ([`Worker::open_socket`]).
    cold_connect: Option<ColdConnect>,
    recovering: bool,
    reconnect_backoff: Duration,
    saw_network_progress: bool,
    subs: Arc<Mutex<HashMap<u64, mpsc::Sender<WorkerMessage>>>>,
    running: Arc<AtomicBool>,
    ingame: Arc<AtomicBool>,
}

impl OnDemand {
    /// Test constructor: no versionlist, no worker, no socket. `request`
    /// still queues into `requests` so `remaining()` behaves like the live
    /// object (the brief's unit-test path).
    pub fn new_unconnected() -> Self {
        let mut arena = Arena::new();
        let requests = LinkList2::new(&mut arena);
        let (_tx, rx) = mpsc::channel();
        OnDemand {
            tables: Arc::clone(&EMPTY_TABLES),
            has_tables: false,
            message: String::new(),
            fail_count: 0,
            cycle: 0,
            running: true,
            arena,
            requests,
            completed: LinkList::new(),
            tx: None,
            rx,
            worker: None,
            ingame: Arc::new(AtomicBool::new(false)),
            worker_running: Arc::new(AtomicBool::new(false)),
            hub_key: None,
            slot_id: None,
            want: HashSet::new(),
            reported_ingame: false,
        }
    }

    /// How many live hub workers exist for `(host, port)` (0 or 1). Tests
    /// prove fifty slots share one update socket.
    pub fn live_workers_for(host: &str, port: u16) -> usize {
        let map = hubs();
        match map.as_ref() {
            Some(m) if m.contains_key(&(host.to_string(), port)) => 1,
            _ => 0,
        }
    }

    /// Worker keepalive flag: true if any subscribed handle last `run` with
    /// `ingame == true`.
    pub fn hub_ingame_for(host: &str, port: u16) -> bool {
        let map = hubs();
        map.as_ref()
            .and_then(|m| m.get(&(host.to_string(), port)))
            .is_some_and(|h| h.ingame.load(Ordering::Relaxed))
    }

    /// Parse the version/crc/index tables from the versionlist jag and spawn
    /// the worker thread (TS `new OnDemand(versionlist, app)` + Java `init`).
    /// Returns `None` when the versionlist lacks one of the four version or
    /// crc tables (TS throws on those). Unbound handles default to revision
    /// 274 so the Java keepalive still fires.
    pub fn new(
        versionlist: &JagFile,
        host: &str,
        port: u16,
        cache_dir: &str,
        ingame: Arc<AtomicBool>,
    ) -> Option<Self> {
        Self::new_with_revision(
            versionlist,
            host,
            port,
            cache_dir,
            ingame,
            ClientRevision::R274,
        )
    }

    /// Unbound constructor with an explicit protocol revision. Revision 289
    /// must not send the Java keepalive (`00 00 00 0a`); 274 still does.
    pub fn new_with_revision(
        versionlist: &JagFile,
        host: &str,
        port: u16,
        cache_dir: &str,
        _ingame: Arc<AtomicBool>,
        revision: ClientRevision,
    ) -> Option<Self> {
        Self::new_inner(versionlist, host, port, cache_dir, None, Some(revision))
            .ok()
            .flatten()
    }

    /// Bind the worker to one frozen resource identity. `map_archive` must
    /// originate from the matching actual-byte-verified runtime preparation.
    pub fn new_bound(
        versionlist: &JagFile,
        binding: OnDemandBinding<'_>,
        persist_dir: Option<&str>,
        map_archive: Option<Arc<PreparedMapArchive>>,
    ) -> Result<Self, String> {
        let OnDemandBinding {
            transport,
            revision,
            host,
            port,
            cache_dir,
            content_id,
            file_store_dir,
        } = binding;
        if map_archive
            .as_ref()
            .is_some_and(|maps| !maps.matches_binding(revision, content_id, Path::new(cache_dir)))
        {
            return Err("prepared maps do not match the OnDemand binding".into());
        }
        Self::new_inner(
            versionlist,
            host,
            port,
            cache_dir,
            Some(BoundHubIdentity {
                transport,
                revision,
                cache_dir,
                content_id,
                file_store_dir,
                persist_dir,
                map_archive,
                cold_fill_addrs: None,
            }),
            None,
        )?
        .ok_or_else(|| "bound OnDemand versionlist is missing required tables".to_string())
    }

    /// Bot-host cold cache fill only (never an in-game handle): a private
    /// bound hub whose worker, while a request is in flight, wakes as soon as
    /// a response is readable instead of sleeping Java's whole 20/50 ms cycle.
    /// Requests, the 10-urgent in-flight cap and the wire protocol are Java's,
    /// and the resend and reconnect timeouts still count Java's 20/50 ms
    /// cycles, not wake-ups.
    /// The identity differs from every [`Self::new_bound`] hub, so in-game
    /// handles never share this worker or its pacing.
    /// `addrs` are the addresses of `binding.host` at `binding.port`, looked
    /// up by the caller: the worker connects to them and never calls the
    /// resolver, so a cancel never waits for a name lookup. `binding.host`
    /// keys the hub and names the server for the TLS and WebSocket setup.
    pub fn new_cold_fill(
        versionlist: &JagFile,
        binding: OnDemandBinding<'_>,
        addrs: &[SocketAddr],
    ) -> Result<Self, String> {
        let OnDemandBinding {
            transport,
            revision,
            host,
            port,
            cache_dir,
            content_id,
            file_store_dir,
        } = binding;
        Self::new_inner(
            versionlist,
            host,
            port,
            cache_dir,
            Some(BoundHubIdentity {
                transport,
                revision,
                cache_dir,
                content_id,
                file_store_dir,
                persist_dir: None,
                map_archive: None,
                cold_fill_addrs: Some(addrs),
            }),
            None,
        )?
        .ok_or_else(|| "cold-fill OnDemand versionlist is missing required tables".to_string())
    }

    fn new_inner(
        versionlist: &JagFile,
        host: &str,
        port: u16,
        cache_dir: &str,
        bound: Option<BoundHubIdentity<'_>>,
        unbound_revision: Option<ClientRevision>,
    ) -> Result<Option<Self>, String> {
        let Some(versions) = read_table(
            versionlist,
            &[
                "model_version",
                "anim_version",
                "midi_version",
                "map_version",
            ],
            2,
            |buf| buf.g2(),
        ) else {
            return Ok(None);
        };
        let Some(crcs) = read_table(
            versionlist,
            &["model_crc", "anim_crc", "midi_crc", "map_crc"],
            4,
            |buf| buf.g4(),
        ) else {
            return Ok(None);
        };

        // `modelUse` is sized by the model version count, padded with 0
        // (TS fills `versions[0].length` entries from the raw bytes).
        let model_use = match versionlist.read("model_index") {
            Some(data) => (0..versions[0].len())
                .map(|i| data.get(i).copied().unwrap_or(0) as i32)
                .collect(),
            None => Vec::new(),
        };

        // TS reads map/anim/midi indexes as g2/g2/g2/g1, g2, and g1 streams;
        // a missing entry leaves the arrays empty rather than throwing.
        let (map_index, map_land, map_loc, map_free) = match versionlist.read("map_index") {
            Some(data) => {
                let count = data.len() / 7;
                let mut buf = Packet::new(data);
                let mut index = Vec::with_capacity(count);
                let mut land = Vec::with_capacity(count);
                let mut loc = Vec::with_capacity(count);
                let mut free = Vec::with_capacity(count);
                for _ in 0..count {
                    index.push(buf.g2());
                    land.push(buf.g2());
                    loc.push(buf.g2());
                    free.push(buf.g1());
                }
                (index, land, loc, free)
            }
            None => (Vec::new(), Vec::new(), Vec::new(), Vec::new()),
        };
        let anim_frame_index = read_raw_table(versionlist, "anim_index", 2, |buf| buf.g2());
        let midi_jingle = read_raw_table(versionlist, "midi_index", 1, |buf| buf.g1());
        let tables = intern_tables(OnDemandTables {
            versions,
            crcs,
            model_use,
            map_index,
            map_land,
            map_loc,
            map_free,
            anim_frame_index,
            midi_jingle,
        });

        let identity = bound.as_ref().map(|identity| HubIdentity {
            transport: identity.transport,
            revision: identity.revision,
            cache_dir: identity.cache_dir.to_string(),
            content_id: identity.content_id.to_string(),
            file_store_dir: identity.file_store_dir.map(str::to_string),
            persist_dir: identity.persist_dir.map(str::to_string),
            tables_sha256: tables_sha256(&tables.versions, &tables.crcs),
            map_archive: identity.map_archive.clone(),
            cold_fill: identity.cold_fill_addrs.is_some(),
        });
        let store_hint = bound
            .as_ref()
            .and_then(|identity| identity.file_store_dir)
            .unwrap_or(cache_dir);
        let revision = bound
            .as_ref()
            .map(|identity| identity.revision)
            .or(unbound_revision);
        let cold_fill_addrs = bound
            .as_ref()
            .and_then(|identity| identity.cold_fill_addrs)
            .map(<[SocketAddr]>::to_vec);
        let (cmd, message_rx, worker_running, hub_ingame, slot_id) = subscribe_hub(
            host,
            port,
            store_hint,
            &tables,
            identity,
            revision,
            cold_fill_addrs,
        )?;

        let mut arena = Arena::new();
        let requests = LinkList2::new(&mut arena);
        Ok(Some(OnDemand {
            tables,
            has_tables: true,
            message: String::new(),
            fail_count: 0,
            cycle: 0,
            running: true,
            arena,
            requests,
            completed: LinkList::new(),
            tx: Some(cmd),
            rx: message_rx,
            worker: None,
            ingame: hub_ingame,
            worker_running,
            hub_key: Some((host.to_string(), port)),
            slot_id: Some(slot_id),
            want: HashSet::new(),
            reported_ingame: false,
        }))
    }

    /// TS `OnDemand.stop()`: detach this handle. The hub worker stays up
    /// while other slots are subscribed; the last detach Stops it.
    pub fn stop(&mut self) {
        self.running = false;
        self.detach_hub();
        if self.worker.is_some() {
            self.worker_running.store(false, Ordering::Relaxed);
            if let Some(tx) = &self.tx {
                let _ = tx.send(WorkerCommand::Stop);
            }
            if let Some(handle) = self.worker.take() {
                let _ = handle.join();
            }
        }
    }

    fn detach_hub(&mut self) {
        let Some(key) = self.hub_key.take() else {
            return;
        };
        let slot_id = self.slot_id.take();
        let clear_ingame = self.reported_ingame;
        self.reported_ingame = false;
        let join_handle;
        {
            let mut guard = hubs();
            let map = guard.get_or_insert_with(HashMap::new);
            let Some(hub) = map.get(&key).cloned() else {
                return;
            };
            if let Some(id) = slot_id {
                hub.subs
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(&id);
            }
            if clear_ingame {
                let prev = hub.ingame_n.fetch_sub(1, Ordering::Relaxed);
                if prev == 1 {
                    hub.ingame.store(false, Ordering::Relaxed);
                }
            }
            let prev = hub.clients.fetch_sub(1, Ordering::Relaxed);
            if prev == 1 {
                hub.running.store(false, Ordering::Relaxed);
                let _ = hub.cmd.send(WorkerCommand::Stop);
                if let Some(cancel) = &hub.handshake_cancel {
                    cancel.cancel();
                }
                join_handle = hub.handle.lock().unwrap_or_else(|p| p.into_inner()).take();
                map.remove(&key);
            } else {
                join_handle = None;
            }
        }
        if let Some(handle) = join_handle {
            let _ = handle.join();
        }
    }

    /// `logout` path: only the **last** slot may drop the process update
    /// socket. A sibling still in game must keep the byte-15 connection.
    pub fn drop_socket(&self) {
        if let Some(key) = &self.hub_key {
            let guard = hubs();
            if let Some(hub) = guard.as_ref().and_then(|m| m.get(key)) {
                if hub.clients.load(Ordering::Relaxed) > 1 {
                    return;
                }
            }
        }
        if let Some(tx) = &self.tx {
            let _ = tx.send(WorkerCommand::DropSocket);
        }
    }

    /// `getFileCount(archive)`.
    pub fn get_file_count(&self, archive: i32) -> i32 {
        self.tables.versions[archive as usize].len() as i32
    }

    /// A `'static` handle for `Model.init`'s provider hook (`None` for
    /// `new_unconnected`, which has no worker to send to).
    pub fn model_provider(&self) -> Option<Box<dyn ModelProvider + Send>> {
        self.tx.as_ref().map(|tx| {
            Box::new(ModelProviderHandle { tx: tx.clone() }) as Box<dyn ModelProvider + Send>
        })
    }

    /// `getAnimFrameCount()`.
    pub fn get_anim_frame_count(&self) -> i32 {
        self.tables.anim_frame_index.len() as i32
    }

    /// `getMapFile(x, z, type)`: the land (type 0) or location (type 1) file
    /// id for the square, or -1 when the map index has no entry.
    pub fn get_map_file(&self, x: i32, z: i32, ty: i32) -> i32 {
        let map = (x << 8) + z;
        for i in 0..self.tables.map_index.len() {
            if self.tables.map_index[i] == map {
                return if ty == 0 {
                    self.tables.map_land[i]
                } else {
                    self.tables.map_loc[i]
                };
            }
        }
        -1
    }

    /// `prefetchMaps(members)`.
    pub fn prefetch_maps(&mut self, members: bool) {
        for i in 0..self.tables.map_index.len() {
            if members || self.tables.map_free[i] != 0 {
                self.prefetch_priority(3, self.tables.map_loc[i], 2);
                self.prefetch_priority(3, self.tables.map_land[i], 2);
            }
        }
    }

    /// `hasMapLocFile(file)`.
    pub fn has_map_loc_file(&self, file: i32) -> bool {
        self.tables.map_loc.contains(&file)
    }

    /// `getModelUse(id)`.
    pub fn get_model_use(&self, id: i32) -> i32 {
        self.tables.model_use[id as usize] & 0xFF
    }

    /// Java `Client.maininit` (5251-5277) `getModelUse` bits to a prefetch
    /// priority: the first matching bit in the 8/0x20/0x10/0x40/0x80/2/4
    /// ladder wins, then `& 1` overrides everything with 3.
    pub fn model_use_priority(use_bits: i32) -> i32 {
        let priority = if use_bits & 0x8 != 0 {
            10
        } else if use_bits & 0x20 != 0 {
            9
        } else if use_bits & 0x10 != 0 {
            8
        } else if use_bits & 0x40 != 0 {
            7
        } else if use_bits & 0x80 != 0 {
            6
        } else if use_bits & 0x2 != 0 {
            5
        } else if use_bits & 0x4 != 0 {
            4
        } else {
            0
        };
        if use_bits & 0x1 != 0 {
            3
        } else {
            priority
        }
    }

    /// `isMidiJingle(id)`.
    pub fn is_midi_jingle(&self, id: i32) -> bool {
        self.tables.midi_jingle.get(id as usize).copied() == Some(1)
    }

    /// Java `Client.maininit` 5206-5210: urgent `request` of models whose
    /// `getModelUse & 1` bit is set. The red loading bar waits
    /// `remaining()==0` on this set only.
    pub fn request_in_use_models(&mut self) {
        let n = self.get_file_count(0);
        for i in 0..n {
            if self.get_model_use(i) & 1 != 0 {
                self.request(0, i);
            }
        }
    }

    /// Request **every** model (archive 0), not just the `model_use & 1`
    /// "in-use" subset. The bot host unpacks the whole 2004 cache on boot,
    /// so any model a random event (the Maze), an on-demand map, or a
    /// script later needs is already fetched — `Model::load` never misses
    /// because a loc was placed before its model arrived.
    pub fn request_all_models(&mut self) {
        let n = self.get_file_count(0);
        for i in 0..n {
            self.request(0, i);
        }
    }

    /// Unpack every model present in the local file store (idx1) directly —
    /// no OnDemand/server round-trip. The bot host's cache is complete, so a
    /// random-event model (the Maze walls) is available at boot and
    /// `Model::load` never misses because a loc was placed before its model
    /// arrived. Returns the number of models unpacked.
    pub fn unpack_models_from_cache(&self, cache_dir: &str) -> usize {
        let n = self.get_file_count(0);
        let mut count = 0;
        for i in 0..n {
            if let Some(data) = cache_read(cache_dir, 1, i) {
                // The store keeps gzip + a 2-byte version trailer, exactly
                // what `loop_request` strips before handing to `Model::unpack`.
                let body = if data.len() >= 2 {
                    &data[..data.len() - 2]
                } else {
                    &data
                };
                let raw = gunzip(body);
                crate::dash3d::Model::unpack(i, Some(raw.as_slice()));
                count += 1;
            }
        }
        count
    }

    /// Java `Client.maininit` 5251-5285: `prefetchPriority` the rest of the
    /// models, then maps, then midi jingles. These are not in `remaining()`
    /// — OnDemand downloads them after title, and `onDemand.message`
    /// becomes `"Loading extra files - x%"` under the login buttons.
    pub fn prefetch_extra_files(&mut self, members: bool, lowmem: bool) {
        let n = self.get_file_count(0);
        for i in 0..n {
            let priority = Self::model_use_priority(self.get_model_use(i));
            if priority != 0 {
                self.prefetch_priority(0, i, priority);
            }
        }
        self.prefetch_maps(members);
        if !lowmem {
            let midi = self.get_file_count(2);
            for i in 1..midi {
                if self.is_midi_jingle(i) {
                    self.prefetch_priority(2, i, 1);
                }
            }
        }
    }

    /// `prefetchPriority(archive, file, priority)` — forwarded to the worker,
    /// which validates against the local cache before raising the priority
    /// (Java does the same read on its thread).
    pub fn prefetch_priority(&mut self, archive: i32, file: i32, priority: i32) {
        self.want_file(archive, file);
        if let Some(tx) = &self.tx {
            let _ = tx.send(WorkerCommand::PrefetchPriority {
                archive,
                file,
                priority,
            });
        }
    }

    /// `clearPrefetches()`.
    pub fn clear_prefetches(&mut self) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(WorkerCommand::ClearPrefetches);
        }
    }

    /// `prefetch(archive, file)`.
    pub fn prefetch(&mut self, archive: i32, file: i32) {
        self.want_file(archive, file);
        if let Some(tx) = &self.tx {
            let _ = tx.send(WorkerCommand::Prefetch { archive, file });
        }
    }

    /// `request(archive, file)`: guard against invalid files, dedupe against
    /// the `requests` list, queue the request, and tell the worker. Without a
    /// versionlist (`new_unconnected`) the guard is skipped.
    pub fn request(&mut self, archive: i32, file: i32) {
        if self.has_tables && !self.valid_file(archive, file) {
            return;
        }
        if self.find_request_id(archive, file).is_some() {
            return;
        }
        self.want_file(archive, file);
        let id = self.arena.alloc(OnDemandRequest::new(archive, file));
        self.requests.push(&mut self.arena, id);
        if let Some(tx) = &self.tx {
            let _ = tx.send(WorkerCommand::Request { archive, file });
        }
    }

    /// `remaining()`: outstanding requests, counted on the `requests` list as
    /// Java/TS do (includes in-flight requests until `loop_request` pops).
    pub fn remaining(&self) -> usize {
        self.requests.size(&self.arena)
    }

    /// Pop a completed request. Wire/store payloads lose their two-byte
    /// version trailer and are gunzipped; verified snapshot maps are already
    /// decoded and pass through without recompression or trailer stripping.
    pub fn loop_request(&mut self) -> Option<OnDemandRequest> {
        let mut req = self.pop_completed_raw()?;
        if !req.decoded {
            if let Some(data) = req.data.take() {
                let body = if data.len() >= 2 {
                    &data[..data.len() - 2]
                } else {
                    &data
                };
                req.data = Some(gunzip(body));
            }
            req.decoded = true;
        }
        Some(req)
    }

    /// Pop one completed request with its **raw** payload (gzip + the 2-byte
    /// version trailer, exactly as the wire/store carry it) and unlink it from
    /// `requests`. Cold cache preparation needs the raw bytes to run
    /// `validate` against the versionlist crc/version tables before gunzipping.
    pub(crate) fn pop_completed_raw(&mut self) -> Option<OnDemandRequest> {
        let req = self.completed.pop_front()?;
        if let Some(id) = self.find_request_id(req.archive, req.file) {
            self.arena.unlink2(id);
            self.arena.take(id);
        }
        Some(req)
    }

    /// Version/CRC table entries for `(archive, file)`, or `None` when the
    /// tables do not cover the file. `OnDemand.validate` arguments.
    pub(crate) fn version_crc(&self, archive: i32, file: i32) -> Option<(i32, i32)> {
        if archive < 0 || file < 0 {
            return None;
        }
        let version = *self
            .tables
            .versions
            .get(archive as usize)?
            .get(file as usize)?;
        let crc = *self.tables.crcs.get(archive as usize)?.get(file as usize)?;
        Some((version, crc))
    }

    /// `OnDemand.run()` heartbeat: sync the shared ingame flag, bump `cycle`,
    /// and pull worker messages into `completed`/`message`/`fail_count`.
    pub fn run(&mut self, ingame: bool) {
        if !self.running {
            return;
        }
        self.set_reported_ingame(ingame);
        self.cycle += 1;
        self.drain_worker();
    }

    fn want_file(&mut self, archive: i32, file: i32) {
        self.want.insert((archive, file));
        // Worker remaps non-urgent archive-3 completions to 93.
        if archive == 3 {
            self.want.insert((93, file));
        }
    }

    fn set_reported_ingame(&mut self, ingame: bool) {
        if self.hub_key.is_none() {
            self.ingame.store(ingame, Ordering::Relaxed);
            return;
        }
        if ingame == self.reported_ingame {
            return;
        }
        self.reported_ingame = ingame;
        let Some(key) = &self.hub_key else { return };
        let guard = hubs();
        let Some(hub) = guard.as_ref().and_then(|m| m.get(key)) else {
            return;
        };
        if ingame {
            hub.ingame_n.fetch_add(1, Ordering::Relaxed);
            hub.ingame.store(true, Ordering::Relaxed);
        } else {
            let prev = hub.ingame_n.fetch_sub(1, Ordering::Relaxed);
            if prev == 1 {
                hub.ingame.store(false, Ordering::Relaxed);
            }
        }
    }

    fn valid_file(&self, archive: i32, file: i32) -> bool {
        archive >= 0
            && (archive as usize) < self.tables.versions.len()
            && file >= 0
            && (file as usize) < self.tables.versions[archive as usize].len()
            && self.tables.versions[archive as usize][file as usize] != 0
    }

    fn find_request_id(&mut self, archive: i32, file: i32) -> Option<usize> {
        let mut id = self.requests.head(&self.arena);
        while let Some(node_id) = id {
            let node = self.arena.get(node_id);
            if node.archive == archive && node.file == file {
                return Some(node_id);
            }
            id = self.requests.next(&self.arena);
        }
        None
    }

    fn drain_worker(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            self.accept_worker_message(msg);
        }
    }

    /// Block until the worker posts its next message or `until` passes, then
    /// drain the rest. Cold-fill consumers wake on each completion instead of
    /// polling `run`.
    fn wait_worker(&mut self, until: Instant) {
        let timeout = until.saturating_duration_since(Instant::now());
        if let Ok(msg) = self.rx.recv_timeout(timeout) {
            self.accept_worker_message(msg);
            self.drain_worker();
        }
    }

    fn accept_worker_message(&mut self, msg: WorkerMessage) {
        match msg {
            WorkerMessage::Completed {
                archive,
                file,
                urgent,
                data,
                decoded,
            } => {
                // `want` is the per-handle request/prefetch set. Archive 0/1
                // Completeds also arrive from `Model::request_download` via
                // the process provider, which never touches `want` — drop
                // those and `check_scene` stays on scene 1 (-3, loc models).
                let keep = archive == 0 || archive == 1 || self.want.remove(&(archive, file));
                if !keep {
                    return;
                }
                let mut req = OnDemandRequest::new(archive, file);
                req.urgent = urgent;
                req.data = data.map(|d| Arc::try_unwrap(d).unwrap_or_else(|d| (*d).clone()));
                req.decoded = decoded;
                self.completed.push(req);
            }
            WorkerMessage::Message(m) => self.message = m,
            WorkerMessage::FailCount(n) => self.fail_count = n,
        }
    }
}

impl OnDemandProvider for OnDemand {
    /// `requestModel(id)`.
    fn request_model(&mut self, id: i32) {
        self.request(0, id);
    }
}

impl Drop for OnDemand {
    fn drop(&mut self) {
        self.stop();
    }
}

fn subscribe_hub(
    host: &str,
    port: u16,
    cache_dir: &str,
    tables: &OnDemandTables,
    identity: Option<HubIdentity>,
    revision: Option<ClientRevision>,
    cold_fill_addrs: Option<Vec<SocketAddr>>,
) -> Result<WorkerEnds, String> {
    let key = (host.to_string(), port);
    let slot_id = NEXT_SLOT.fetch_add(1, Ordering::Relaxed) as u64;
    let (msg_tx, msg_rx) = mpsc::channel();
    let mut guard = hubs();
    let map = guard.get_or_insert_with(HashMap::new);
    if let Some(hub) = map.get(&key) {
        if hub.identity != identity {
            return Err("OnDemand identity mismatch for occupied endpoint".into());
        }
        hub.clients.fetch_add(1, Ordering::Relaxed);
        hub.subs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(slot_id, msg_tx);
        return Ok((
            hub.cmd.clone(),
            msg_rx,
            hub.running.clone(),
            hub.ingame.clone(),
            slot_id,
        ));
    }
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let cold_connect = cold_fill_addrs.map(|addrs| ColdConnect {
        addrs,
        cancel: LoginCancel::new(),
    });
    let cold_fill = cold_connect.is_some();
    let handshake_cancel = cold_connect.as_ref().map(|cold| cold.cancel.clone());
    let mut first = HashMap::new();
    first.insert(slot_id, msg_tx);
    let subs = Arc::new(Mutex::new(first));
    let running = Arc::new(AtomicBool::new(true));
    let ingame = Arc::new(AtomicBool::new(false));
    let worker = Worker {
        commands: cmd_rx,
        versions: tables.versions.clone(),
        crcs: tables.crcs.clone(),
        priorities: tables.versions.iter().map(|v| vec![0; v.len()]).collect(),
        top_priority: 0,
        queue: VecDeque::new(),
        missing: VecDeque::new(),
        pending: Vec::new(),
        prefetches: VecDeque::new(),
        message: String::new(),
        fail_count: 0,
        urgent_count: 0,
        request_count: 0,
        loaded_prefetch_files: 0,
        total_prefetch_files: 0,
        buf: [0; 500],
        part_offset: 0,
        part_available: 0,
        packet_cycle: 0,
        no_timeout_cycle: 0,
        active: false,
        next_socket_open: Instant::now(),
        current: None,
        stream: None,
        host: host.to_string(),
        port,
        transport: identity.as_ref().map(|identity| identity.transport),
        revision,
        cache_dir: resolve_file_store(cache_dir),
        persist_dir: identity
            .as_ref()
            .and_then(|identity| identity.persist_dir.as_ref().map(PathBuf::from)),
        map_archive: identity
            .as_ref()
            .and_then(|identity| identity.map_archive.clone()),
        wake_on_response: cold_fill,
        java_cycle: Duration::from_millis(20),
        counted_at: Instant::now(),
        cold_connect,
        recovering: false,
        reconnect_backoff: Duration::ZERO,
        saw_network_progress: false,
        subs: Arc::clone(&subs),
        running: Arc::clone(&running),
        ingame: Arc::clone(&ingame),
    };
    let handle = thread::Builder::new()
        .name("ondemand".into())
        .stack_size(1024 * 1024)
        .spawn(move || worker_main(worker))
        .map_err(|error| format!("failed to spawn OnDemand worker: {error}"))?;
    let hub = Arc::new(OnDemandHub {
        cmd: cmd_tx.clone(),
        subs,
        clients: AtomicUsize::new(1),
        ingame_n: AtomicUsize::new(0),
        running: Arc::clone(&running),
        ingame: Arc::clone(&ingame),
        handle: Mutex::new(Some(handle)),
        identity,
        handshake_cancel,
    });
    map.insert(key, hub);
    Ok((cmd_tx, msg_rx, running, ingame, slot_id))
}

fn tables_sha256(versions: &[Vec<i32>], crcs: &[Vec<i32>]) -> [u8; 32] {
    let mut digest = Sha256::new();
    for tables in [versions, crcs] {
        digest.update((tables.len() as u64).to_be_bytes());
        for table in tables {
            digest.update((table.len() as u64).to_be_bytes());
            for value in table {
                digest.update(value.to_be_bytes());
            }
        }
    }
    digest.finalize().into()
}

/// Worker thread body: Java `OnDemand.run` with the command channel drained
/// each pass (TS message handling). Sleeps 20 ms (50 ms when only prefetches
/// remain and a local cache exists), then one pump cycle. Queued demand is
/// pumped immediately so a matching local map is not delayed by the idle
/// prefetch interval. A cold-fill worker ([`OnDemand::new_cold_fill`]) ends
/// the same wait early when a response is readable.
fn worker_main(mut worker: Worker) {
    while worker.running.load(Ordering::Relaxed) {
        worker.drain_commands();
        let delay = if !worker.queue.is_empty() {
            0
        } else if worker.top_priority == 0 && worker.cache_dir.is_some() {
            50
        } else {
            20
        };
        worker.java_cycle = Duration::from_millis(delay.max(20));
        if delay > 0 {
            worker.idle(worker.java_cycle);
        }
        worker.tick();
    }
}

impl Worker {
    /// The wait between Java cycles. Only a cold-fill worker with a request
    /// in flight stops early, once the next chunk header or part is readable;
    /// every other worker sleeps the whole cycle as Java does.
    fn idle(&mut self, cycle: Duration) {
        if self.wake_on_response && !self.pending.is_empty() {
            if let Some(stream) = self.stream.as_mut() {
                let need = if self.part_available == 0 {
                    6
                } else {
                    self.part_available
                };
                stream.wait_available(need, cycle);
                return;
            }
        }
        thread::sleep(cycle);
    }

    fn drain_commands(&mut self) {
        while let Ok(cmd) = self.commands.try_recv() {
            match cmd {
                WorkerCommand::Request { archive, file } => {
                    if !self.valid_file(archive, file) {
                        continue;
                    }
                    if self.promote_urgent(archive, file) {
                        continue;
                    }
                    self.queue.push_back(OnDemandRequest::new(archive, file));
                }
                WorkerCommand::PrefetchPriority {
                    archive,
                    file,
                    priority,
                } => {
                    self.prefetch_priority(archive, file, priority);
                }
                WorkerCommand::Prefetch { archive, file } => {
                    self.prefetch(archive, file);
                }
                WorkerCommand::ClearPrefetches => self.prefetches.clear(),
                WorkerCommand::DropSocket => {
                    if let Some(mut stream) = self.stream.take() {
                        stream.close();
                    }
                    self.packet_cycle = 0;
                    self.part_available = 0;
                    self.current = None;
                    self.reconnect_backoff = Duration::ZERO;
                    self.saw_network_progress = false;
                    self.next_socket_open = Instant::now();
                }
                WorkerCommand::Stop => {
                    self.running.store(false, Ordering::Relaxed);
                }
            }
        }
    }

    /// A later urgent `request` must not be dropped just because a
    /// prefetch of the same file is already queued: `complete` remaps
    /// non-urgent archive-3 to 93, and `check_scene` would wait forever
    /// for the map square.
    fn promote_urgent(&mut self, archive: i32, file: i32) -> bool {
        let bump = |r: &mut OnDemandRequest| {
            if r.archive == archive && r.file == file {
                r.urgent = true;
                true
            } else {
                false
            }
        };
        self.queue.iter_mut().any(bump)
            || self.missing.iter_mut().any(bump)
            || self.pending.iter_mut().any(bump)
            || self.prefetches.iter_mut().any(bump)
    }

    fn emit(&self, msg: WorkerMessage) {
        let mut subs = self.subs.lock().unwrap_or_else(|p| p.into_inner());
        subs.retain(|_, s| s.send(msg.clone()).is_ok());
    }

    fn valid_file(&self, archive: i32, file: i32) -> bool {
        archive >= 0
            && (archive as usize) < self.versions.len()
            && file >= 0
            && (file as usize) < self.versions[archive as usize].len()
            && self.versions[archive as usize][file as usize] != 0
    }

    /// Java `prefetchPriority`: only meaningful when a local cache exists;
    /// the file is dropped from the prefetch set when the cache copy already
    /// validates against its crc/version.
    fn prefetch_priority(&mut self, archive: i32, file: i32, priority: i32) {
        if self.cache_dir.is_none() && self.persist_dir.is_none() {
            return;
        }
        if !self.valid_file(archive, file) {
            return;
        }
        if archive == 3
            && self
                .map_archive
                .as_ref()
                .is_some_and(|maps| maps.contains(file))
        {
            return;
        }
        if let Some(data) = self.cached_payload(archive, file) {
            // Java skips the extra-files download. This port never writes
            // idx, so Model::unpack only runs on Completed: post archive-0
            // cache hits the same way `complete` posts non-urgent models.
            if archive == 0 {
                let mut req = OnDemandRequest::new(archive, file);
                req.urgent = false;
                req.data = Some(data);
                self.complete(req);
            }
            return;
        }
        self.priorities[archive as usize][file as usize] = priority;
        if priority > self.top_priority {
            self.top_priority = priority;
        }
        self.total_prefetch_files += 1;
    }

    /// Java `prefetch`: only files already given a priority are pushed, and
    /// only when a prefetch pass is active (`topPriority != 0`). Unlike the
    /// Java subscript swap (a 317 bug), the guard indexes by archive/file.
    fn prefetch(&mut self, archive: i32, file: i32) {
        if (self.cache_dir.is_none() && self.persist_dir.is_none())
            || !self.valid_file(archive, file)
        {
            return;
        }
        if self.priorities[archive as usize][file as usize] == 0 || self.top_priority == 0 {
            return;
        }
        let mut req = OnDemandRequest::new(archive, file);
        req.urgent = false;
        self.prefetches.push_back(req);
    }

    /// Java `handleQueue`: serve requests from the local cache when the copy
    /// validates; anything else goes to `missing` and then the network.
    fn handle_queue(&mut self) {
        while let Some(mut req) = self.queue.pop_front() {
            self.active = true;
            if req.archive == 3 {
                if let Some(data) = self
                    .map_archive
                    .as_ref()
                    .and_then(|maps| maps.read(req.file).ok().flatten())
                {
                    req.data = Some(data);
                    req.decoded = true;
                    self.complete(req);
                    continue;
                }
            }
            if let Some(cached) = self.cached_payload(req.archive, req.file) {
                req.data = Some(cached);
                self.complete(req);
            } else {
                self.missing.push_back(req);
            }
        }
    }

    /// Java `handlePending`: count urgent/non-urgent pending, then promote
    /// `missing` requests into `pending` (up to 10 urgent) and send them.
    fn handle_pending(&mut self) {
        self.urgent_count = 0;
        self.request_count = 0;
        for req in &self.pending {
            if req.urgent {
                self.urgent_count += 1;
            } else {
                self.request_count += 1;
            }
        }
        while self.urgent_count < 10 {
            let Some(req) = self.missing.pop_front() else {
                break;
            };
            if self.priorities[req.archive as usize][req.file as usize] != 0 {
                self.loaded_prefetch_files += 1;
            }
            self.priorities[req.archive as usize][req.file as usize] = 0;
            let (archive, file, urgent) = (req.archive, req.file, req.urgent);
            self.pending.push(req);
            self.urgent_count += 1;
            self.send(archive, file, urgent);
            self.active = true;
        }
    }

    /// Java `handleExtra`: while nothing urgent is pending, serve prefetches
    /// by priority (lowest priority first, `topPriority` stepping down).
    fn handle_extra(&mut self) {
        while self.urgent_count == 0 {
            if self.request_count >= 10 || self.top_priority == 0 {
                return;
            }
            while let Some(extra) = self.prefetches.pop_front() {
                if self.priorities[extra.archive as usize][extra.file as usize] != 0 {
                    self.priorities[extra.archive as usize][extra.file as usize] = 0;
                    let (archive, file, urgent) = (extra.archive, extra.file, extra.urgent);
                    self.pending.push(extra);
                    self.send(archive, file, urgent);
                    self.active = true;
                    self.bump_prefetch_progress();
                    self.request_count += 1;
                    if self.request_count == 10 {
                        return;
                    }
                }
            }
            for archive in 0..4 {
                for file in 0..self.priorities[archive].len() {
                    if self.priorities[archive][file] == self.top_priority {
                        self.priorities[archive][file] = 0;
                        let mut req = OnDemandRequest::new(archive as i32, file as i32);
                        req.urgent = false;
                        self.pending.push(req);
                        self.send(archive as i32, file as i32, false);
                        self.active = true;
                        self.bump_prefetch_progress();
                        self.request_count += 1;
                        if self.request_count == 10 {
                            return;
                        }
                    }
                }
            }
            self.top_priority -= 1;
        }
    }

    fn bump_prefetch_progress(&mut self) {
        if self.loaded_prefetch_files < self.total_prefetch_files {
            self.loaded_prefetch_files += 1;
        }
        self.set_message(format!(
            "Loading extra files - {}%",
            self.loaded_prefetch_files * 100 / self.total_prefetch_files
        ));
    }

    /// Java `read`: consume the 6-byte chunk header and the part payload from
    /// the ondemand socket. Errors close the socket and reset the part state,
    /// exactly like the Java `catch (IOException)`.
    fn read(&mut self) {
        if self.try_read().is_err() {
            self.recover_and_resend();
        }
    }

    fn try_read(&mut self) -> Result<(), ()> {
        let available = {
            let Some(stream) = &mut self.stream else {
                return Ok(());
            };
            stream.available().map_err(|_| ())?
        };

        if self.part_available == 0 && available >= 6 {
            self.active = true;
            let mut hdr = [0u8; 6];
            {
                let Some(stream) = &mut self.stream else {
                    return Ok(());
                };
                stream.read_bytes(&mut hdr, 0, 6).map_err(|_| ())?;
            }
            let archive = hdr[0] as i32;
            let file = ((hdr[1] as i32) << 8) + hdr[2] as i32;
            let size = ((hdr[3] as i32) << 8) + hdr[4] as i32;
            let part = hdr[5] as i32;

            self.current = None;
            let mut i = 0;
            while i < self.pending.len() {
                if self.pending[i].archive == archive && self.pending[i].file == file {
                    self.current = Some(i);
                }
                if self.current.is_some() {
                    self.pending[i].cycle = 0;
                }
                i += 1;
            }

            if let Some(ci) = self.current {
                self.packet_cycle = 0;
                if size == 0 {
                    // "Rej": the engine has no such file; urgent requests are
                    // completed with null data, others are dropped (Java).
                    let req = self.pending.remove(ci);
                    self.current = None;
                    if req.urgent {
                        self.emit(WorkerMessage::Completed {
                            archive: req.archive,
                            file: req.file,
                            urgent: true,
                            data: None,
                            decoded: false,
                        });
                    }
                } else {
                    if self.pending[ci].data.is_none() && part == 0 {
                        self.pending[ci].data = Some(vec![0u8; size as usize]);
                    }
                    if self.pending[ci].data.is_none() && part != 0 {
                        // Java throws "missing start of file" here; the catch
                        // in read() resets the socket.
                        return Err(());
                    }
                }
            }

            self.part_offset = part * 500;
            self.part_available = 500;
            if self.part_available > size - part * 500 {
                self.part_available = size - part * 500;
            }
        }

        if self.part_available > 0 && available >= self.part_available {
            self.active = true;
            let (data_len, into_buf) = match self.current {
                Some(ci) => (self.pending[ci].data.as_ref().map_or(0, |d| d.len()), false),
                None => (self.buf.len(), true),
            };
            {
                let Some(stream) = &mut self.stream else {
                    return Ok(());
                };
                if into_buf {
                    stream
                        .read_bytes(&mut self.buf, 0, self.part_available as usize)
                        .map_err(|_| ())?;
                } else {
                    let ci = self.current.expect("current matched above");
                    let data = self.pending[ci]
                        .data
                        .as_mut()
                        .expect("part data allocated with the header");
                    stream
                        .read_bytes(
                            data,
                            self.part_offset as usize,
                            self.part_available as usize,
                        )
                        .map_err(|_| ())?;
                }
            }
            if self.part_available + self.part_offset >= data_len as i32 && self.current.is_some() {
                let ci = self.current.take().expect("current matched above");
                let req = self.pending.remove(ci);
                self.note_network_complete(&req);
                self.complete(req);
            }
            self.part_available = 0;
        }
        Ok(())
    }

    /// Java `send`: open the ondemand socket on first use (4 s reconnect
    /// gate), write the 4-byte request, and reset the timeout bookkeeping.
    fn send(&mut self, archive: i32, file: i32, urgent: bool) {
        if self.stream.is_none() {
            let now = Instant::now();
            if now < self.next_socket_open {
                return;
            }
            if self.open_socket().is_err() {
                self.part_available = 0;
                // Java stamps `socketOpenTime` around the attempt, so a
                // refused connect sits out the 4 s gate (`fail_count` +1 per
                // open). Fast backoff is only for dead sockets.
                self.next_socket_open = now + SOCKET_OPEN_GATE;
                self.set_fail_count(self.fail_count + 1);
                return;
            }
            self.next_socket_open = now + SOCKET_OPEN_GATE;
            self.packet_cycle = 0;
        }
        self.buf[0] = archive as u8;
        self.buf[1] = (file >> 8) as u8;
        self.buf[2] = file as u8;
        self.buf[3] = if urgent {
            2
        } else if self.ingame.load(Ordering::Relaxed) {
            0
        } else {
            1
        };
        let ok = self
            .stream
            .as_mut()
            .is_some_and(|s| s.write(&self.buf, 4).is_ok());
        if ok {
            self.no_timeout_cycle = 0;
            self.set_fail_count(-10000);
        } else if self.recovering {
            self.note_dead_stream();
            self.set_fail_count(self.fail_count + 1);
        } else {
            self.recover_and_resend();
            self.set_fail_count(self.fail_count + 1);
        }
    }

    /// Java `openSocket(portOff + 43594)`: handshake is byte 15, then the
    /// engine replies with 8 bytes. A cold-fill worker connects to the
    /// addresses its fill looked up, through
    /// [`ClientStream::connect_cancellable`], so its hub's last detach can
    /// end a connect or handshake that the server never answers; every
    /// other worker resolves its host and waits as Java does.
    fn open_socket(&mut self) -> io::Result<()> {
        let mut stream = match (self.transport, &self.cold_connect) {
            (Some(transport), Some(cold)) => ClientStream::connect_cancellable(
                transport,
                &self.host,
                self.port,
                &cold.addrs,
                &cold.cancel,
            )?,
            (Some(transport), None) => ClientStream::connect_for(transport, &self.host, self.port)?,
            (None, _) => ClientStream::connect(&self.host, self.port)?,
        };
        stream.write(&[15], 1)?;
        for _ in 0..8 {
            stream.read()?;
        }
        if self.cold_connect.is_some() {
            // The handshake is over: a later cancel leaves this stream alone.
            stream.set_deadline(None)?;
        }
        self.saw_network_progress = false;
        self.stream = Some(stream);
        Ok(())
    }

    /// `complete`: remove the request from `pending`, convert finished
    /// non-urgent map prefetches to urgent archive 93 (TS `complete`), and
    /// post completions to the client. Java persists every completed file to
    /// its local cache, so only urgent files hit `completed` there; this port
    /// never writes the cache, so archive-0 files are posted even when not
    /// urgent — that is what warms the process-wide `Model` store for
    /// first-login `get_temp_model` (`on_demand_loop` -> `Model::unpack`).
    fn complete(&mut self, mut req: OnDemandRequest) {
        if let Some(i) = self
            .pending
            .iter()
            .position(|p| p.archive == req.archive && p.file == req.file)
        {
            self.pending.remove(i);
        }
        if !req.urgent && req.archive == 3 {
            req.urgent = true;
            req.archive = 93;
        }
        if req.urgent || req.archive == 0 {
            self.emit(WorkerMessage::Completed {
                archive: req.archive,
                file: req.file,
                urgent: req.urgent,
                data: req.data.map(Arc::new),
                decoded: req.decoded,
            });
        }
    }

    /// One `OnDemand.run` cycle: up to 100 queue/pending/extra/read passes,
    /// then the pending resend/timeout bookkeeping from Java `run`.
    fn tick(&mut self) {
        self.active = true;
        for i in 0..100 {
            if !self.active {
                break;
            }
            self.active = false;
            self.handle_queue();
            self.handle_pending();
            if self.urgent_count == 0 && i >= 5 {
                break;
            }
            self.handle_extra();
            if self.stream.is_some() {
                self.read();
            }
        }

        // Pending files already left `missing`, so `handle_pending` will not
        // send them again. After a dead socket the reconnect gate may have
        // deferred `recover_and_resend`; retry here each tick so we do not
        // wait a 50-cycle resend for the gate to lift.
        if self.stream.is_none() && !self.pending.is_empty() {
            let jobs: Vec<(i32, i32, bool)> = self
                .pending
                .iter()
                .map(|req| (req.archive, req.file, req.urgent))
                .collect();
            for (archive, file, urgent) in jobs {
                self.send(archive, file, urgent);
                if self.stream.is_none() {
                    break;
                }
            }
        }

        // Java counts the resend (50) and reconnect (750) timeouts in whole
        // cycles. A cold-fill worker ticks on every response, so it counts
        // one cycle only once a Java cycle has passed since the last count,
        // and keeps the part of the next cycle that has already passed:
        // responses every 19 ms still count one cycle per 20 ms. A tick more
        // than one cycle late counts once, as Java's one slow cycle does.
        if self.wake_on_response {
            let now = Instant::now();
            let elapsed = now.saturating_duration_since(self.counted_at);
            if elapsed < self.java_cycle {
                return;
            }
            let cycle = self.java_cycle.as_nanos();
            let into_next = (elapsed.as_nanos() - cycle) % cycle;
            self.counted_at = now
                .checked_sub(Duration::from_nanos(into_next as u64))
                .unwrap_or(now);
        }

        let mut loading = false;
        let mut resend: Vec<(i32, i32, bool)> = Vec::new();
        for req in self.pending.iter_mut() {
            if req.urgent {
                loading = true;
                req.cycle += 1;
                if req.cycle > 50 {
                    req.cycle = 0;
                    resend.push((req.archive, req.file, req.urgent));
                }
            }
        }
        if !loading {
            for req in self.pending.iter_mut() {
                loading = true;
                req.cycle += 1;
                if req.cycle > 50 {
                    req.cycle = 0;
                    resend.push((req.archive, req.file, req.urgent));
                }
            }
        }
        for (archive, file, urgent) in resend {
            self.send(archive, file, urgent);
        }

        if loading {
            self.packet_cycle += 1;
            if self.packet_cycle > 750 {
                self.recover_and_resend();
            }
        } else {
            self.packet_cycle = 0;
            self.set_message(String::new());
        }

        if self.ingame.load(Ordering::Relaxed)
            && self.stream.is_some()
            && (self.top_priority > 0 || self.cache_dir.is_none())
            && self.wants_java_keepalive()
        {
            self.no_timeout_cycle += 1;
            if self.no_timeout_cycle > 500 {
                self.no_timeout_cycle = 0;
                self.buf[0] = 0;
                self.buf[1] = 0;
                self.buf[2] = 0;
                self.buf[3] = 10;
                let ok = self
                    .stream
                    .as_mut()
                    .is_some_and(|s| s.write(&self.buf, 4).is_ok());
                if !ok {
                    if self.revision == Some(ClientRevision::R377) {
                        self.packet_cycle = 5000;
                    } else {
                        self.recover_and_resend();
                    }
                }
            }
        }
    }

    fn wants_java_keepalive(&self) -> bool {
        matches!(
            self.revision,
            Some(ClientRevision::R274 | ClientRevision::R377)
        )
    }

    fn cached_payload(&self, archive: i32, file: i32) -> Option<Vec<u8>> {
        if archive < 0 || file < 0 {
            return None;
        }
        let crc = *self.crcs.get(archive as usize)?.get(file as usize)?;
        let version = *self.versions.get(archive as usize)?.get(file as usize)?;
        if let Some(data) = self.read_persisted(archive, file) {
            if validate(crc, version, Some(&data)) {
                return Some(data);
            }
        }
        let data = self
            .cache_dir
            .as_ref()
            .and_then(|dir| cache_read(dir, archive + 1, file))?;
        validate(crc, version, Some(&data)).then_some(data)
    }

    fn read_persisted(&self, archive: i32, file: i32) -> Option<Vec<u8>> {
        let path = self
            .persist_dir
            .as_ref()?
            .join(archive.to_string())
            .join(file.to_string());
        std::fs::read(path).ok()
    }

    fn persist_completed(&self, archive: i32, file: i32, data: &[u8]) {
        if !(0..=3).contains(&archive) || file < 0 {
            return;
        }
        let Some(root) = &self.persist_dir else {
            return;
        };
        let Some(crc) = self
            .crcs
            .get(archive as usize)
            .and_then(|t| t.get(file as usize))
        else {
            return;
        };
        let Some(version) = self
            .versions
            .get(archive as usize)
            .and_then(|t| t.get(file as usize))
        else {
            return;
        };
        if !validate(*crc, *version, Some(data)) {
            return;
        }
        let dir = root.join(archive.to_string());
        if std::fs::create_dir_all(&dir).is_err() {
            return;
        }
        let path = dir.join(file.to_string());
        static TMP: AtomicU64 = AtomicU64::new(1);
        let tmp = dir.join(format!(
            ".{file}.{}.{}.tmp",
            std::process::id(),
            TMP.fetch_add(1, Ordering::Relaxed)
        ));
        if std::fs::write(&tmp, data).is_err() {
            return;
        }
        let _ = std::fs::rename(tmp, path);
    }

    fn note_network_complete(&mut self, req: &OnDemandRequest) {
        if let Some(data) = req.data.as_ref() {
            self.persist_completed(req.archive, req.file, data);
        }
        self.saw_network_progress = true;
        self.reconnect_backoff = Duration::ZERO;
    }

    fn apply_reconnect_gate(&mut self) {
        if self.saw_network_progress {
            // Consume progress so only this recovery skips the gate.
            self.saw_network_progress = false;
            self.next_socket_open = Instant::now();
            self.reconnect_backoff = Duration::ZERO;
            return;
        }
        if self.reconnect_backoff.is_zero() {
            self.reconnect_backoff = RECONNECT_BACKOFF_START;
        } else {
            self.reconnect_backoff = self
                .reconnect_backoff
                .saturating_mul(2)
                .min(SOCKET_OPEN_GATE);
        }
        self.next_socket_open = Instant::now() + self.reconnect_backoff;
    }

    fn note_dead_stream(&mut self) {
        if let Some(mut stream) = self.stream.take() {
            stream.close();
        }
        self.part_available = 0;
        self.current = None;
        self.apply_reconnect_gate();
    }

    fn recover_and_resend(&mut self) {
        if self.recovering {
            self.note_dead_stream();
            return;
        }
        self.recovering = true;
        self.note_dead_stream();
        let jobs: Vec<(i32, i32, bool)> = self
            .pending
            .iter()
            .map(|req| (req.archive, req.file, req.urgent))
            .collect();
        for req in &mut self.pending {
            req.cycle = 0;
        }
        for (archive, file, urgent) in jobs {
            self.send(archive, file, urgent);
            if self.stream.is_none() {
                break;
            }
        }
        self.recovering = false;
    }

    fn set_message(&mut self, message: String) {
        if self.message == message {
            return;
        }
        self.message = message;
        self.emit(WorkerMessage::Message(self.message.clone()));
    }

    fn set_fail_count(&mut self, fail_count: i32) {
        if self.fail_count == fail_count {
            return;
        }
        self.fail_count = fail_count;
        self.emit(WorkerMessage::FailCount(fail_count));
    }
}

/// Directory that actually holds `main_file_cache.dat`. `--cache` is the
/// jag pack (`pack/client`); the idx store lives in `pack/` one level up,
/// matching `cache_read`'s parent fallback. Java `fileStreams[0] != null`.
fn resolve_file_store(cache_dir: &str) -> Option<String> {
    let here = std::path::Path::new(cache_dir);
    if here.join("main_file_cache.dat").is_file() {
        return Some(cache_dir.to_string());
    }
    let parent = here.parent()?;
    if parent.join("main_file_cache.dat").is_file() {
        return Some(parent.to_str()?.to_string());
    }
    None
}

/// One read from the `main_file_cache` file store, the read path of the
/// engine `FileStream.read` / Java `FileStream.readFromFile` (the client
/// never writes its cache, so the write path is not ported). `pub(crate)`
/// so the client's `maininit` can unpack the whole store eagerly without a
/// server round-trip.
pub(crate) fn cache_read(cache_dir: &str, archive: i32, file: i32) -> Option<Vec<u8>> {
    cache_read_in(cache_dir, archive, file).or_else(|| {
        // Engine layout: jag packs live in pack/client, the main_file_cache
        // lives in pack/ (one directory up).
        let parent = std::path::Path::new(cache_dir).parent()?;
        cache_read_in(parent.to_str()?, archive, file)
    })
}

fn cache_read_in(cache_dir: &str, archive: i32, file: i32) -> Option<Vec<u8>> {
    if !(0..=4).contains(&archive) || file < 0 {
        return None;
    }
    use std::io::{Read, Seek, SeekFrom};
    let mut idx = std::fs::File::open(format!("{cache_dir}/main_file_cache.idx{archive}")).ok()?;
    let mut dat = std::fs::File::open(format!("{cache_dir}/main_file_cache.dat")).ok()?;
    idx.seek(SeekFrom::Start(file as u64 * 6)).ok()?;
    let mut rec = [0u8; 6];
    idx.read_exact(&mut rec).ok()?;
    let size = ((rec[0] as i32) << 16) + ((rec[1] as i32) << 8) + rec[2] as i32;
    let mut sector = ((rec[3] as i32) << 16) + ((rec[4] as i32) << 8) + rec[5] as i32;
    if size <= 0 || size > 2_000_000 {
        return None;
    }
    let mut out = Vec::with_capacity(size as usize);
    let mut part = 0i32;
    while (out.len() as i32) < size {
        if sector == 0 {
            return None;
        }
        dat.seek(SeekFrom::Start(sector as u64 * 520)).ok()?;
        let mut block = [0u8; 520];
        dat.read_exact(&mut block).ok()?;
        let file_id = ((block[0] as i32) << 8) + block[1] as i32;
        let part_id = ((block[2] as i32) << 8) + block[3] as i32;
        let next = ((block[4] as i32) << 16) + ((block[5] as i32) << 8) + block[6] as i32;
        let archive_id = block[7] as i32;
        if file_id != file || part_id != part || archive_id != archive + 1 {
            return None;
        }
        let take = ((size as usize) - out.len()).min(512);
        out.extend_from_slice(&block[8..8 + take]);
        sector = next;
        part += 1;
    }
    Some(out)
}

/// Cold-cache entry source: the client's update-protocol worker. The `unpack`
/// module drives snapshot preparation through this trait, so the snapshot
/// writer never owns a socket and the worker never owns the snapshot format.
/// Implementations must return only payloads that validate against the
/// versionlist crc/version tables (Java `OnDemand.validate`).
impl crate::unpack::EntrySource for OnDemand {
    fn request_entry(&mut self, archive: i32, file: i32) -> Result<(), String> {
        if self.has_tables && !self.valid_file(archive, file) {
            return Err(format!(
                "archive {archive} file {file}: not a required versionlist entry"
            ));
        }
        self.request(archive, file);
        Ok(())
    }

    fn take_entries(
        &mut self,
        until: Instant,
        out: &mut Vec<crate::unpack::FetchedEntry>,
    ) -> Result<(), String> {
        self.run(false);
        if self.completed.head().is_none() {
            self.wait_worker(until);
        }
        while let Some(mut req) = self.pop_completed_raw() {
            let archive = req.archive;
            // Archive 93 is the worker's remap of a map prefetch, never a
            // requested cold-fill entry.
            if !(0..4).contains(&archive) {
                continue;
            }
            let Some((version, crc)) = self.version_crc(archive, req.file) else {
                return Err(format!(
                    "archive {archive} file {}: no versionlist entry",
                    req.file
                ));
            };
            let Some(data) = req.data.take() else {
                return Err(format!(
                    "archive {archive} file {}: the engine reports the entry absent",
                    req.file
                ));
            };
            if !validate(crc, version, Some(&data)) {
                return Err(format!(
                    "archive {archive} file {}: downloaded payload failed the versionlist \
                     version/CRC check",
                    req.file
                ));
            }
            let body = if data.len() >= 2 {
                &data[..data.len() - 2]
            } else {
                &data
            };
            let mut payload = Vec::new();
            GzDecoder::new(body)
                .read_to_end(&mut payload)
                .map_err(|_| {
                    format!(
                        "archive {archive} file {}: downloaded payload is not a gzip stream",
                        req.file
                    )
                })?;
            out.push(crate::unpack::FetchedEntry {
                archive,
                file: req.file,
                payload,
            });
        }
        Ok(())
    }
}

/// Java `OnDemand.validate`: the 2-byte version trailer must match and the
/// CRC32 of the payload must match the versionlist table.
pub(crate) fn validate(crc: i32, version: i32, src: Option<&[u8]>) -> bool {
    let Some(src) = src else { return false };
    if src.len() < 2 {
        return false;
    }
    let trailer = src.len() - 2;
    let got_version = ((src[trailer] as i32) << 8) + src[trailer + 1] as i32;
    got_version == version && Packet::getcrc(src, 0, trailer) == crc
}

/// `gunzipSync(subarray(0, length - 2))` from TS `loop`. A corrupt stream
/// keeps the raw bytes so the failure surfaces downstream (the spec treats
/// bad ondemand data as a hard load error rather than an empty world).
fn gunzip(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    if GzDecoder::new(src).read_to_end(&mut out).is_err() {
        return src.to_vec();
    }
    out
}

/// One g2/g4 table (`model_version`, `map_crc`, ...) from the versionlist.
fn read_table<F: Fn(&mut Packet) -> i32>(
    jag: &JagFile,
    names: &[&str],
    width: usize,
    read: F,
) -> Option<Vec<Vec<i32>>> {
    let mut tables = Vec::with_capacity(names.len());
    for name in names {
        let data = jag.read(name)?;
        let mut buf = Packet::new(data);
        let count = buf.length() / width;
        let mut table = Vec::with_capacity(count);
        for _ in 0..count {
            table.push(read(&mut buf));
        }
        tables.push(table);
    }
    Some(tables)
}

/// One raw index table (`anim_index` as g2s, `midi_index` as g1s).
fn read_raw_table<F: Fn(&mut Packet) -> i32>(
    jag: &JagFile,
    name: &str,
    width: usize,
    read: F,
) -> Vec<i32> {
    match jag.read(name) {
        Some(data) => {
            let mut buf = Packet::new(data);
            let count = buf.length() / width;
            (0..count).map(|_| read(&mut buf)).collect()
        }
        None => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::OnDemand;

    fn keepalive_worker(revision: super::ClientRevision) -> (super::Worker, std::net::TcpStream) {
        use super::*;
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut stream = ClientStream::connect("127.0.0.1", port).unwrap();
        // Synchronous writes make each tick's wire output observable without sleeps.
        stream
            .set_deadline(Some(Instant::now() + Duration::from_secs(10)))
            .unwrap();
        let (peer, _) = listener.accept().unwrap();
        peer.set_nonblocking(true).unwrap();
        let (_, commands) = mpsc::channel();
        let worker = Worker {
            commands,
            versions: vec![vec![]; 4],
            crcs: vec![vec![]; 4],
            priorities: vec![vec![]; 4],
            top_priority: 0,
            queue: VecDeque::new(),
            missing: VecDeque::new(),
            pending: Vec::new(),
            prefetches: VecDeque::new(),
            message: String::new(),
            fail_count: 0,
            urgent_count: 0,
            request_count: 0,
            loaded_prefetch_files: 0,
            total_prefetch_files: 0,
            buf: [0; 500],
            part_offset: 0,
            part_available: 0,
            packet_cycle: 0,
            no_timeout_cycle: 0,
            active: false,
            next_socket_open: Instant::now() + SOCKET_OPEN_GATE,
            current: None,
            stream: Some(stream),
            host: "127.0.0.1".into(),
            port,
            transport: Some(Transport::Tcp),
            revision: Some(revision),
            cache_dir: None,
            persist_dir: None,
            map_archive: None,
            wake_on_response: false,
            java_cycle: Duration::from_millis(20),
            counted_at: Instant::now(),
            cold_connect: None,
            recovering: false,
            reconnect_backoff: Duration::ZERO,
            saw_network_progress: false,
            subs: Arc::new(Mutex::new(HashMap::new())),
            running: Arc::new(AtomicBool::new(true)),
            ingame: Arc::new(AtomicBool::new(true)),
        };
        (worker, peer)
    }

    fn assert_no_keepalive(peer: &std::net::TcpStream) {
        let error = peer.peek(&mut [0; 1]).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
    }

    fn keepalive_packet(mut peer: &std::net::TcpStream) -> [u8; 4] {
        use std::io::Read;
        peer.set_nonblocking(false).unwrap();
        peer.set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        let mut packet = [0; 4];
        peer.read_exact(&mut packet).unwrap();
        peer.set_nonblocking(true).unwrap();
        packet
    }

    #[test]
    fn keepalive_377_and_274_send_on_501st_eligible_iteration() {
        use super::ClientRevision;
        for revision in [ClientRevision::R377, ClientRevision::R274] {
            let (mut worker, peer) = keepalive_worker(revision);
            for _ in 0..2 {
                for _ in 0..500 {
                    worker.tick();
                }
                assert_no_keepalive(&peer);
                assert_eq!(worker.no_timeout_cycle, 500);
                worker.tick();
                assert_eq!(keepalive_packet(&peer), [0, 0, 0, 10], "{revision:?}");
                assert_eq!(worker.no_timeout_cycle, 0);
                assert_no_keepalive(&peer);
            }
        }
    }

    #[test]
    fn keepalive_377_ordinary_send_resets_counter() {
        use super::ClientRevision;
        let (mut worker, peer) = keepalive_worker(ClientRevision::R377);
        for _ in 0..500 {
            worker.tick();
        }
        assert_no_keepalive(&peer);
        worker.send(3, 0x1234, true);
        assert_eq!(keepalive_packet(&peer), [3, 0x12, 0x34, 2]);
        assert_eq!(worker.no_timeout_cycle, 0);
        for _ in 0..500 {
            worker.tick();
        }
        assert_no_keepalive(&peer);
        worker.tick();
        assert_eq!(keepalive_packet(&peer), [0, 0, 0, 10]);
        assert_no_keepalive(&peer);
    }

    #[test]
    fn keepalive_377_ineligible_iterations_preserve_counter() {
        use super::{ClientRevision, Ordering};
        let (mut worker, peer) = keepalive_worker(ClientRevision::R377);
        for _ in 0..500 {
            worker.tick();
        }
        worker.ingame.store(false, Ordering::Relaxed);
        for _ in 0..501 {
            worker.tick();
        }
        assert_no_keepalive(&peer);
        assert_eq!(worker.no_timeout_cycle, 500);
        worker.ingame.store(true, Ordering::Relaxed);
        worker.tick();
        assert_eq!(keepalive_packet(&peer), [0, 0, 0, 10]);
    }

    #[test]
    fn keepalive_377_requires_an_existing_stream() {
        use super::ClientRevision;
        let (mut worker, _peer) = keepalive_worker(ClientRevision::R377);
        worker.stream = None;
        for _ in 0..501 {
            worker.tick();
        }
        assert!(worker.stream.is_none());
        assert_eq!(worker.no_timeout_cycle, 0);
    }

    #[test]
    fn keepalive_377_disk_cache_requires_prefetch_priority() {
        use super::{ClientRevision, OnDemandRequest};
        let (mut worker, peer) = keepalive_worker(ClientRevision::R377);
        worker.cache_dir = Some(String::new());
        for _ in 0..501 {
            worker.tick();
        }
        assert_no_keepalive(&peer);
        assert_eq!(worker.no_timeout_cycle, 0);
        worker.top_priority = 1;
        worker.pending.push(OnDemandRequest::new(0, 0));
        worker.no_timeout_cycle = 500;
        worker.tick();
        assert_eq!(keepalive_packet(&peer), [0, 0, 0, 10]);
        assert_no_keepalive(&peer);
    }

    #[test]
    fn keepalive_289_stays_suppressed() {
        use super::ClientRevision;
        let (mut worker, peer) = keepalive_worker(ClientRevision::R289);
        for _ in 0..1002 {
            worker.tick();
        }
        assert_no_keepalive(&peer);
        assert_eq!(worker.no_timeout_cycle, 0);
    }

    #[test]
    fn keepalive_377_and_274_failed_writes_preserve_revision_behavior() {
        use super::{ClientRevision, Duration};
        use std::io::Write;
        for revision in [ClientRevision::R377, ClientRevision::R274] {
            let (mut worker, mut peer) = keepalive_worker(revision);
            let stream = worker.stream.as_mut().unwrap();
            stream.set_deadline(None).unwrap();
            // Exercise the read before the heartbeat without failing that read.
            peer.write_all(&[0; 6]).unwrap();
            stream.wait_available(6, Duration::from_secs(2));
            assert_eq!(stream.available().unwrap(), 6);
            stream.fail_next_tcp_write_for_test();
            worker.no_timeout_cycle = 500;
            worker.tick();
            assert_eq!(worker.no_timeout_cycle, 0, "{revision:?}");
            if revision == ClientRevision::R377 {
                assert_eq!(worker.packet_cycle, 5000);
                assert!(worker.stream.is_some());
                assert_no_keepalive(&peer);
            } else {
                assert_ne!(worker.packet_cycle, 5000);
                assert!(worker.stream.is_none());
            }
        }
    }

    /// Java `Client.maininit` (5251-5277) maps `getModelUse` bits to a
    /// prefetch priority: the first matching bit in the 8/0x20/0x10/0x40/
    /// 0x80/2/4 ladder wins, then `& 1` overrides everything with 3.
    #[test]
    fn model_use_priority_matches_java() {
        assert_eq!(OnDemand::model_use_priority(0), 0);
        assert_eq!(OnDemand::model_use_priority(1), 3); // &1 last, wins
        assert_eq!(OnDemand::model_use_priority(2), 5);
        assert_eq!(OnDemand::model_use_priority(4), 4);
        assert_eq!(OnDemand::model_use_priority(8), 10);
        assert_eq!(OnDemand::model_use_priority(0x10), 8);
        assert_eq!(OnDemand::model_use_priority(0x20), 9);
        assert_eq!(OnDemand::model_use_priority(0x40), 7);
        assert_eq!(OnDemand::model_use_priority(0x80), 6);
        assert_eq!(OnDemand::model_use_priority(0x09), 3); // 8 then &1 -> 3
    }

    #[test]
    fn packet53_requests_each_unique_source_land_and_loc_without_a_worker() {
        use crate::client::{Client, ClientConfig, ClientRevision};
        use crate::config::Cache;
        use crate::io::Packet;
        use std::sync::Arc;

        let mut c = Client::from_shared_with_revision(
            ClientConfig {
                host: "127.0.0.1".into(),
                port: 0,
                cache_dir: env!("CARGO_MANIFEST_DIR").into(),
                members: true,
                lowmem: true,
            },
            Arc::new(Cache::default()),
            Arc::new(Vec::new()),
            Vec::new(),
            ClientRevision::R377,
        );
        c.ingame = true;
        c.scene_state = 2;
        let mut od = OnDemand::new_unconnected();
        od.tables = Arc::new(super::OnDemandTables {
            map_index: vec![12900],
            map_land: vec![11],
            map_loc: vec![12],
            ..Default::default()
        });
        c.on_demand = Some(od);
        let corpus: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/revision_377/packets.json"
        ))
        .unwrap();
        let case = corpus["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["opcode"] == 53)
            .unwrap();
        let bytes = case["payload_hex"]
            .as_str()
            .unwrap()
            .as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect();
        let mut packet = Packet::new(bytes);
        packet.set_frame_end(packet.length());
        c.psize = packet.length() as i32;
        c.handle_packet(53, &mut packet);
        assert!(c.ingame, "{:?}", c.take_session_exit_reason());
        assert_eq!(c.map_build_index, [12900]); // Three templates share one square.
        assert_eq!(c.map_build_ground_file, [11]);
        assert_eq!(c.map_build_location_file, [12]);
        let od = c.on_demand.as_ref().unwrap();
        assert_eq!(od.remaining(), 2); // Exactly one land and one location request.
        assert!(od.worker.is_none());
        assert!(od.tx.is_none());
    }

    /// Builds a versionlist jag holding the four version and crc tables the
    /// constructor requires; `model_versions` varies the content.
    fn versionlist(model_versions: &[u16]) -> crate::io::jagfile::JagFile {
        use crate::io::jagfile::JagFile;
        use bzip2::{write::BzEncoder, Compression};
        use std::io::Write;

        let g2 =
            |values: &[u16]| -> Vec<u8> { values.iter().flat_map(|v| v.to_be_bytes()).collect() };
        let g4 =
            |values: &[u32]| -> Vec<u8> { values.iter().flat_map(|v| v.to_be_bytes()).collect() };
        let g3 = |value: usize| [(value >> 16) as u8, (value >> 8) as u8, value as u8];
        let model_crcs: Vec<u32> = model_versions
            .iter()
            .map(|v| 0x1000_0000 + *v as u32)
            .collect();
        let members = [
            ("model_version", g2(model_versions)),
            ("anim_version", g2(&[1])),
            ("midi_version", g2(&[1])),
            ("map_version", g2(&[1])),
            ("model_crc", g4(&model_crcs)),
            ("anim_crc", g4(&[2])),
            ("midi_crc", g4(&[3])),
            ("map_crc", g4(&[4])),
        ];
        let mut inner = (members.len() as u16).to_be_bytes().to_vec();
        for (name, data) in &members {
            inner.extend_from_slice(&JagFile::gen_hash(name).to_be_bytes());
            inner.extend_from_slice(&g3(data.len()));
            inner.extend_from_slice(&g3(data.len()));
        }
        for (_, data) in &members {
            inner.extend_from_slice(data);
        }
        let mut encoder = BzEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(&inner).unwrap();
        let packed = encoder.finish().unwrap()[4..].to_vec();
        assert_ne!(inner.len(), packed.len());
        let mut archive = g3(inner.len()).to_vec();
        archive.extend_from_slice(&g3(packed.len()));
        archive.extend_from_slice(&packed);
        JagFile::new(archive)
    }

    #[test]
    fn identical_versionlists_share_one_tables_allocation() {
        use std::sync::atomic::AtomicBool;
        use std::sync::Arc;

        let open = |model_versions: &[u16]| {
            OnDemand::new(
                &versionlist(model_versions),
                "tables-share.invalid",
                1,
                env!("CARGO_MANIFEST_DIR"),
                Arc::new(AtomicBool::new(false)),
            )
            .expect("versionlist carries the required tables")
        };
        let mut a = open(&[7, 8, 9]);
        let mut b = open(&[7, 8, 9]);
        let mut c = open(&[7, 8, 10]);
        assert!(Arc::ptr_eq(&a.tables, &b.tables));
        assert!(!Arc::ptr_eq(&a.tables, &c.tables));
        assert_eq!(a.get_file_count(0), 3);
        assert_eq!(c.version_crc(0, 2), Some((10, 0x1000_000a)));
        a.stop();
        b.stop();
        c.stop();
    }
}

#[cfg(test)]
#[path = "ondemand_wire_tests.rs"]
mod wire_tests;
