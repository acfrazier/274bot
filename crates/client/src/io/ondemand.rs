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

/// Extra-file prefetch flags for [`OnDemand::prefetch_extra_files`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrefetchMode {
    pub members: bool,
    pub lowmem: bool,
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
pub(crate) enum WorkerMessage {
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

pub(crate) struct BoundHubIdentity<'a> {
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

mod handle;
mod handle_requests;
mod store;
mod tables;
mod worker;
mod worker_io;

pub(crate) use store::{cache_read, validate};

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
