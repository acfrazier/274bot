#![expect(
    dead_code,
    reason = "shared by several integration-test binaries; each binary uses a subset of the helpers"
)]

use client::io::{JagFile, Packet};
use client::unpack::{prepare_runtime_cache, PreparedRuntimeCache, RuntimeCacheRequest};
use client::Transport;
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub const PACK_NAMES: [&str; 8] = [
    "title",
    "config",
    "interface",
    "media",
    "versionlist",
    "textures",
    "wordenc",
    "sounds",
];

const SLOTS: [usize; 8] = [1, 2, 3, 4, 5, 6, 7, 8];
const PADDING_BYTES: usize = 128 * 1024;

#[derive(Clone)]
pub struct Entry {
    pub archive: u8,
    pub file: u16,
    pub payload: Vec<u8>,
    compressed: Vec<u8>,
}

#[derive(Clone)]
pub struct PackSet {
    pub packs: Vec<Vec<u8>>,
    pub entries: Vec<Entry>,
    versionlist_members: Vec<(String, Vec<u8>)>,
    seed: u8,
}

impl PackSet {
    pub fn new(seed: u8) -> Self {
        let payloads = [
            vec![seed; 18],
            (0..24).map(|n| seed.wrapping_add(n)).collect(),
            (0..32)
                .map(|n| seed.wrapping_mul(3).wrapping_add(n))
                .collect(),
            (0..40)
                .map(|n| seed.wrapping_mul(7).wrapping_add(n))
                .collect(),
        ];
        let entries: Vec<Entry> = payloads
            .into_iter()
            .enumerate()
            .map(|(archive, payload)| Entry {
                archive: archive as u8,
                file: 0,
                compressed: gzip(&payload),
                payload,
            })
            .collect();

        let mut versionlist_members = Vec::new();
        for (archive, name) in ["model", "anim", "midi", "map"].iter().enumerate() {
            let entry = &entries[archive];
            let crc = Packet::getcrc(&entry.compressed, 0, entry.compressed.len());
            versionlist_members.push((format!("{name}_version"), vec![0, 1]));
            versionlist_members.push((format!("{name}_crc"), crc.to_be_bytes().to_vec()));
            versionlist_members.push((format!("{name}_index"), vec![0]));
        }
        versionlist_members.push(("fixture_padding".to_string(), padding()));

        let versionlist = jag(&versionlist_members, 9);
        let mut packs = Vec::with_capacity(PACK_NAMES.len());
        for name in PACK_NAMES {
            if name == "versionlist" {
                packs.push(versionlist.clone());
            } else {
                let bytes = format!("fixture-{seed}-{name}").into_bytes();
                let mut members = vec![("data".to_string(), bytes)];
                if name == "config" {
                    members.push(("fixture_padding".to_string(), padding()));
                }
                packs.push(jag(&members, 9));
            }
        }
        Self {
            seed,
            packs,
            entries,
            versionlist_members,
        }
    }

    /// `counts[archive]` entries per archive with varied deterministic
    /// payloads; every 13th index is intentionally absent (version 0). Every
    /// compressed body fits one 500-byte OnDemand part.
    pub fn with_entries(seed: u8, counts: [u16; 4]) -> Self {
        let mut entries = Vec::new();
        let mut versionlist_members = Vec::new();
        for (archive, name) in ["model", "anim", "midi", "map"].iter().enumerate() {
            let mut versions = Vec::new();
            let mut crcs = Vec::new();
            for file in 0..counts[archive] {
                if file % 13 == 12 {
                    versions.extend_from_slice(&[0, 0]);
                    crcs.extend_from_slice(&[0; 4]);
                    continue;
                }
                let mut state = u32::from(seed) << 24 | (archive as u32) << 16 | u32::from(file);
                let payload: Vec<u8> = (0..16 + usize::from(file) * 37 % 150)
                    .map(|_| {
                        state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                        (state >> 16) as u8
                    })
                    .collect();
                let compressed = gzip(&payload);
                assert!(compressed.len() + 2 <= 500, "fixture entries fit one part");
                let crc = Packet::getcrc(&compressed, 0, compressed.len());
                versions.extend_from_slice(&[0, 1]);
                crcs.extend_from_slice(&crc.to_be_bytes());
                entries.push(Entry {
                    archive: archive as u8,
                    file,
                    payload,
                    compressed,
                });
            }
            versionlist_members.push((format!("{name}_version"), versions));
            versionlist_members.push((format!("{name}_crc"), crcs));
            versionlist_members.push((format!("{name}_index"), vec![0]));
        }
        versionlist_members.push(("fixture_padding".to_string(), padding()));
        let versionlist = jag(&versionlist_members, 9);
        let packs = PACK_NAMES
            .iter()
            .map(|name| {
                if *name == "versionlist" {
                    versionlist.clone()
                } else {
                    jag(
                        &[(
                            "data".to_string(),
                            format!("fixture-{seed}-{name}").into_bytes(),
                        )],
                        9,
                    )
                }
            })
            .collect();
        Self {
            seed,
            packs,
            entries,
            versionlist_members,
        }
    }

    /// Same decoded JAG members and entry tables, but a different packed
    /// versionlist stream. The large deterministic member makes the codec
    /// change observable even for this synthetic fixture.
    pub fn recompressed_versionlist(&self) -> Self {
        let mut replacement = self.clone();
        let index = PACK_NAMES
            .iter()
            .position(|name| *name == "versionlist")
            .expect("pack name is in PACK_NAMES");
        replacement.packs[index] = jag(&self.versionlist_members, 1);
        assert_ne!(
            replacement.packs[index], self.packs[index],
            "fixture codecs must produce distinct packed versionlists"
        );
        replacement
    }

    /// Re-encodes config without changing its decoded members.
    pub fn recompressed_config(&self) -> Self {
        let mut replacement = self.clone();
        let index = PACK_NAMES
            .iter()
            .position(|name| *name == "config")
            .expect("pack name is in PACK_NAMES");
        let members = vec![
            (
                "data".to_string(),
                format!("fixture-{}-config", self.seed).into_bytes(),
            ),
            ("fixture_padding".to_string(), padding()),
        ];
        replacement.packs[index] = jag(&members, 1);
        assert_ne!(
            replacement.packs[index], self.packs[index],
            "fixture codecs must produce distinct packed config JAGs"
        );
        replacement
    }

    pub fn write_to(&self, dir: &Path) -> io::Result<()> {
        std::fs::create_dir_all(dir)?;
        for (name, bytes) in PACK_NAMES.iter().zip(&self.packs) {
            std::fs::write(dir.join(name), bytes)?;
        }
        Ok(())
    }
}

fn padding() -> Vec<u8> {
    let mut out = Vec::with_capacity(PADDING_BYTES);
    let mut state = 0x9e37_79b9u32;
    for _ in 0..PADDING_BYTES {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        out.push(state as u8);
    }
    out
}

fn gzip(raw: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    encoder.write_all(raw).expect("bytes are written");
    encoder.finish().expect("encoder finishes")
}

fn jag(files: &[(String, Vec<u8>)], level: u32) -> Vec<u8> {
    let mut raw = (files.len() as u16).to_be_bytes().to_vec();
    for (name, bytes) in files {
        raw.extend_from_slice(&JagFile::gen_hash(name).to_be_bytes());
        put_g3(&mut raw, bytes.len());
        put_g3(&mut raw, bytes.len());
    }
    for (_, bytes) in files {
        raw.extend_from_slice(bytes);
    }
    let mut encoder = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::new(level));
    encoder.write_all(&raw).expect("bytes are written");
    let compressed = encoder.finish().expect("encoder finishes");
    let compressed = &compressed[4..]; // JagFile supplies the BZh header.
    assert_ne!(
        raw.len(),
        compressed.len(),
        "fixture jag must use bzip2 packing"
    );
    let mut out = Vec::with_capacity(6 + compressed.len());
    put_g3(&mut out, raw.len());
    put_g3(&mut out, compressed.len());
    out.extend_from_slice(compressed);
    out
}

fn put_g3(out: &mut Vec<u8>, value: usize) {
    out.extend_from_slice(&(value as u32).to_be_bytes()[1..]);
}

pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(label: &str) -> Self {
        Self::under(&std::env::temp_dir(), label)
    }

    /// On tmpfs where the host has one, so step timings measure the steps,
    /// not the disk's fsync latency.
    pub fn in_memory(label: &str) -> Self {
        let shm = Path::new("/dev/shm");
        if shm.is_dir() {
            Self::under(shm, label)
        } else {
            Self::new(label)
        }
    }

    fn under(base: &Path, label: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = base.join(format!(
            "startup-snapshot-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("test directory is created");
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Default)]
struct ResponseGate {
    permits: Mutex<usize>,
    changed: Condvar,
}

impl ResponseGate {
    fn acquire(&self, stop: &AtomicBool) -> bool {
        let mut permits = self.permits.lock().expect("mutex is not poisoned");
        while *permits == 0 && !stop.load(Ordering::Acquire) {
            permits = self
                .changed
                .wait(permits)
                .expect("condvar wait is not poisoned");
        }
        if stop.load(Ordering::Acquire) {
            false
        } else {
            *permits -= 1;
            true
        }
    }

    fn release(&self, count: usize) {
        let mut permits = self.permits.lock().expect("mutex is not poisoned");
        *permits = permits.saturating_add(count);
        self.changed.notify_all();
    }

    fn wake(&self) {
        let _permits = self.permits.lock().expect("mutex is not poisoned");
        self.changed.notify_all();
    }
}

fn wait_until<T>(
    state: &Mutex<T>,
    changed: &Condvar,
    timeout: Duration,
    ready: impl Fn(&T) -> bool,
) -> bool {
    let deadline = Instant::now() + timeout;
    let mut state = state.lock().expect("mutex is not poisoned");
    while !ready(&state) {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return false;
        }
        let (next, result) = changed
            .wait_timeout(state, remaining)
            .expect("condvar wait is not poisoned");
        state = next;
        if result.timed_out() && !ready(&state) {
            return false;
        }
    }
    true
}

#[derive(Default)]
struct HttpCounts {
    crcs: usize,
    jags: HashMap<String, usize>,
    responses: usize,
}

impl HttpCounts {
    fn requests(&self) -> usize {
        self.crcs + self.jags.values().sum::<usize>()
    }
}

struct HttpState {
    packs: PackSet,
    counts: Mutex<HttpCounts>,
    changed: Condvar,
    response_gate: Option<Arc<ResponseGate>>,
    stop: AtomicBool,
}

pub struct HttpServer {
    port: u16,
    state: Arc<HttpState>,
    thread: Option<JoinHandle<()>>,
}

impl HttpServer {
    pub fn start(packs: PackSet) -> Self {
        Self::start_slow(packs, Duration::ZERO)
    }

    /// [`Self::start`] that holds every response for `delay` after it has
    /// read the request, as a slow update server does.
    pub fn start_slow(packs: PackSet, delay: Duration) -> Self {
        Self::start_inner(packs, delay, false)
    }

    /// [`Self::start`] that holds each response until the test releases it.
    pub fn start_gated(packs: PackSet) -> Self {
        Self::start_inner(packs, Duration::ZERO, true)
    }

    fn start_inner(packs: PackSet, delay: Duration, gated: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("loopback listener binds");
        let port = listener
            .local_addr()
            .expect("listener has a local address")
            .port();
        let crc_body = checksum_body(&packs);
        let response_gate = gated.then(|| Arc::new(ResponseGate::default()));
        let state = Arc::new(HttpState {
            packs,
            counts: Mutex::new(HttpCounts::default()),
            changed: Condvar::new(),
            response_gate,
            stop: AtomicBool::new(false),
        });
        let server_state = Arc::clone(&state);
        let thread = thread::spawn(move || loop {
            let (mut socket, _) = match listener.accept() {
                Ok(connection) => connection,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => panic!("synthetic HTTP accept failed: {error}"),
            };
            if server_state.stop.load(Ordering::Acquire) {
                break;
            }
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .expect("read timeout is set");
            let path = read_http_path(&mut socket);
            let body = if path == "/crc" {
                {
                    let mut counts = server_state.counts.lock().expect("mutex is not poisoned");
                    counts.crcs += 1;
                    server_state.changed.notify_all();
                }
                crc_body.as_slice()
            } else if let Some((name, bytes)) = PACK_NAMES
                .iter()
                .zip(&server_state.packs.packs)
                .find(|(name, _)| path.starts_with(&format!("/{name}")))
            {
                {
                    let mut counts = server_state.counts.lock().expect("mutex is not poisoned");
                    *counts.jags.entry((*name).to_string()).or_default() += 1;
                    server_state.changed.notify_all();
                }
                bytes.as_slice()
            } else {
                panic!("unexpected synthetic update-server request {path}");
            };
            if let Some(gate) = &server_state.response_gate {
                if !gate.acquire(&server_state.stop) {
                    break;
                }
            }
            thread::sleep(delay);
            if respond_http(&mut socket, body).is_err() {
                break;
            }
            let mut counts = server_state.counts.lock().expect("mutex is not poisoned");
            counts.responses += 1;
            server_state.changed.notify_all();
        });
        Self {
            port,
            state,
            thread: Some(thread),
        }
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn crc_count(&self) -> usize {
        self.state
            .counts
            .lock()
            .expect("mutex is not poisoned")
            .crcs
    }

    pub fn jag_count(&self, name: &str) -> usize {
        *self
            .state
            .counts
            .lock()
            .expect("mutex is not poisoned")
            .jags
            .get(name)
            .unwrap_or(&0)
    }

    pub fn request_count(&self) -> usize {
        self.state
            .counts
            .lock()
            .expect("mutex is not poisoned")
            .requests()
    }

    pub fn response_count(&self) -> usize {
        self.state
            .counts
            .lock()
            .expect("mutex is not poisoned")
            .responses
    }

    pub fn wait_for_crcs(&self, count: usize, timeout: Duration) -> bool {
        wait_until(&self.state.counts, &self.state.changed, timeout, |counts| {
            counts.crcs >= count
        })
    }

    pub fn wait_for_requests(&self, count: usize, timeout: Duration) -> bool {
        wait_until(&self.state.counts, &self.state.changed, timeout, |counts| {
            counts.requests() >= count
        })
    }

    pub fn wait_for_responses(&self, count: usize, timeout: Duration) -> bool {
        wait_until(&self.state.counts, &self.state.changed, timeout, |counts| {
            counts.responses >= count
        })
    }

    pub fn release_next_response(&self) {
        self.state
            .response_gate
            .as_ref()
            .expect("response release requires a gated HTTP server")
            .release(1);
    }
}

impl Drop for HttpServer {
    fn drop(&mut self) {
        self.state.stop.store(true, Ordering::Release);
        if let Some(gate) = &self.state.response_gate {
            gate.wake();
        }
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn read_http_path(socket: &mut TcpStream) -> String {
    let mut request = Vec::new();
    let mut byte = [0u8; 1];
    while !request.ends_with(b"\r\n\r\n") {
        socket
            .read_exact(&mut byte)
            .expect("peer bytes are received");
        request.push(byte[0]);
        assert!(request.len() < 16 * 1024, "oversized HTTP request headers");
    }
    String::from_utf8(request)
        .expect("bytes are valid utf-8")
        .split_whitespace()
        .nth(1)
        .expect("http request line has a path")
        .to_string()
}

fn respond_http(socket: &mut TcpStream, body: &[u8]) -> io::Result<()> {
    write!(
        socket,
        "HTTP/1.0 200 OK\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )?;
    socket.write_all(body)
}

fn checksum_body(packs: &PackSet) -> Vec<u8> {
    let mut checksums = [0i32; 9];
    for (bytes, slot) in packs.packs.iter().zip(SLOTS) {
        checksums[slot] = Packet::getcrc(bytes, 0, bytes.len());
    }
    let mut body = Vec::with_capacity(40);
    for checksum in checksums {
        body.extend_from_slice(&checksum.to_be_bytes());
    }
    let folded = checksums.iter().fold(1234i32, |value, checksum| {
        value.wrapping_shl(1).wrapping_add(*checksum)
    });
    body.extend_from_slice(&folded.to_be_bytes());
    body
}

#[derive(Default)]
struct GateState {
    arrivals: usize,
    released: bool,
}

pub struct EntryGate {
    state: Mutex<GateState>,
    changed: Condvar,
}

impl EntryGate {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(GateState::default()),
            changed: Condvar::new(),
        })
    }

    pub fn arrivals(&self) -> usize {
        self.state.lock().expect("mutex is not poisoned").arrivals
    }

    pub fn wait_for_arrivals(&self, count: usize, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self.state.lock().expect("mutex is not poisoned");
        while state.arrivals < count {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (next, result) = self
                .changed
                .wait_timeout(state, remaining)
                .expect("condvar wait is not poisoned");
            state = next;
            if result.timed_out() && state.arrivals < count {
                return false;
            }
        }
        true
    }

    pub fn release(&self) {
        let mut state = self.state.lock().expect("mutex is not poisoned");
        state.released = true;
        self.changed.notify_all();
    }

    fn pause_connection(&self) {
        let mut state = self.state.lock().expect("mutex is not poisoned");
        state.arrivals += 1;
        self.changed.notify_all();
        while !state.released {
            state = self
                .changed
                .wait(state)
                .expect("condvar wait is not poisoned");
        }
    }
}

struct EntryState {
    entries: Vec<Entry>,
    requests: Mutex<Vec<(u8, u16)>>,
    changed: Condvar,
    active: Mutex<Vec<TcpStream>>,
    gate: Option<Arc<EntryGate>>,
    stop: AtomicBool,
}

pub struct EntryServer {
    port: u16,
    state: Arc<EntryState>,
    thread: Option<JoinHandle<()>>,
}

impl EntryServer {
    pub fn start(entries: Vec<Entry>) -> Self {
        Self::start_inner(entries, None)
    }

    pub fn gated(entries: Vec<Entry>, gate: Arc<EntryGate>) -> Self {
        Self::start_inner(entries, Some(gate))
    }

    fn start_inner(entries: Vec<Entry>, gate: Option<Arc<EntryGate>>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("loopback listener binds");
        let port = listener
            .local_addr()
            .expect("listener has a local address")
            .port();
        let state = Arc::new(EntryState {
            entries,
            requests: Mutex::new(Vec::new()),
            changed: Condvar::new(),
            active: Mutex::new(Vec::new()),
            gate,
            stop: AtomicBool::new(false),
        });
        let server_state = Arc::clone(&state);
        let thread = thread::spawn(move || {
            let mut handlers = Vec::new();
            loop {
                let (socket, _) = match listener.accept() {
                    Ok(connection) => connection,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => panic!("synthetic entry accept failed: {error}"),
                };
                if server_state.stop.load(Ordering::Acquire) {
                    break;
                }
                server_state
                    .active
                    .lock()
                    .expect("mutex is not poisoned")
                    .push(socket.try_clone().expect("socket handle is cloned"));
                let client_state = Arc::clone(&server_state);
                handlers.push(thread::spawn(move || {
                    serve_entry_connection(socket, client_state)
                }));
            }
            for handler in handlers {
                let _ = handler.join();
            }
        });
        Self {
            port,
            state,
            thread: Some(thread),
        }
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn request_count(&self) -> usize {
        self.state
            .requests
            .lock()
            .expect("mutex is not poisoned")
            .len()
    }

    pub fn wait_for_requests(&self, count: usize, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut requests = self.state.requests.lock().expect("mutex is not poisoned");
        while requests.len() < count {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (next, result) = self
                .state
                .changed
                .wait_timeout(requests, remaining)
                .expect("condvar wait is not poisoned");
            requests = next;
            if result.timed_out() && requests.len() < count {
                return false;
            }
        }
        true
    }
}

impl Drop for EntryServer {
    fn drop(&mut self) {
        self.state.stop.store(true, Ordering::Release);
        if let Some(gate) = &self.state.gate {
            gate.release();
        }
        for socket in self
            .state
            .active
            .lock()
            .expect("mutex is not poisoned")
            .iter()
        {
            let _ = socket.shutdown(Shutdown::Both);
        }
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve_entry_connection(mut socket: TcpStream, state: Arc<EntryState>) {
    socket
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("read timeout is set");
    let mut handshake = [0u8; 1];
    if socket.read_exact(&mut handshake).is_err() || handshake[0] != 15 {
        return;
    }
    if socket.write_all(&[0; 8]).is_err() {
        return;
    }

    let mut gate_pending = state.gate.is_some();
    loop {
        if state.stop.load(Ordering::Acquire) {
            return;
        }
        let mut request = [0u8; 4];
        if socket.read_exact(&mut request).is_err() {
            return;
        }
        let archive = request[0];
        let file = u16::from_be_bytes([request[1], request[2]]);
        {
            let mut requests = state.requests.lock().expect("mutex is not poisoned");
            requests.push((archive, file));
            state.changed.notify_all();
        }
        if gate_pending {
            state
                .gate
                .as_ref()
                .expect("request gate is configured")
                .pause_connection();
            gate_pending = false;
        }
        let Some(entry) = state
            .entries
            .iter()
            .find(|entry| entry.archive == archive && entry.file == file)
        else {
            return;
        };
        let mut body = entry.compressed.clone();
        body.extend_from_slice(&[0, 1]);
        let Ok(length) = u16::try_from(body.len()) else {
            return;
        };
        let mut header = [0u8; 6];
        header[0] = archive;
        header[1..3].copy_from_slice(&file.to_be_bytes());
        header[3..5].copy_from_slice(&length.to_be_bytes());
        header[5] = 0;
        if socket.write_all(&header).is_err() || socket.write_all(&body).is_err() {
            return;
        }
    }
}

/// What a [`PacedEntryServer`] saw. `requests` counts request packets, and
/// `unique_requests` counts distinct archive/file entries. `responses` counts
/// successful writes for those entries. `max_outstanding` is the largest number
/// of distinct entries that have not received a successful response.
/// `idle_restarts` counts new entries that arrived with no entry outstanding.
/// `last_idle_restart` is the 0-based index of the latest such entry.
#[derive(Debug, Clone, Copy, Default)]
pub struct PacedStats {
    pub requests: usize,
    pub unique_requests: usize,
    pub responses: usize,
    pub max_outstanding: usize,
    pub idle_restarts: usize,
    pub last_idle_restart: Option<usize>,
    pub write_failures: usize,
    outstanding: usize,
}

#[derive(Default)]
struct PacedRequest {
    requests: usize,
    scheduled: bool,
    completed: bool,
}

struct PacedState {
    entries: HashMap<(u8, u16), Vec<u8>>,
    /// Requests the server reads but never answers.
    hold: Vec<(u8, u16)>,
    seen: Mutex<HashMap<(u8, u16), PacedRequest>>,
    delay: Duration,
    service: Duration,
    stats: Mutex<PacedStats>,
    changed: Condvar,
    response_gate: Option<Arc<ResponseGate>>,
    stop: AtomicBool,
    active: Mutex<Vec<TcpStream>>,
}

/// OnDemand entry server that answers each request `delay` after it arrives
/// and at most one response per `service` interval, in arrival order, from a
/// writer separate from the request reader. The reader counts every request
/// packet while responses are held and tracks distinct entries separately.
pub struct PacedEntryServer {
    port: u16,
    state: Arc<PacedState>,
    thread: Option<JoinHandle<()>>,
}

impl PacedEntryServer {
    pub fn start(entries: Vec<Entry>, delay: Duration, service: Duration) -> Self {
        Self::start_holding(entries, delay, service, &[])
    }

    /// [`Self::start`] that never answers the `hold` entries.
    pub fn start_holding(
        entries: Vec<Entry>,
        delay: Duration,
        service: Duration,
        hold: &[(u8, u16)],
    ) -> Self {
        Self::start_inner(entries, delay, service, hold, false)
    }

    /// [`Self::start`] that holds each response until the test releases it.
    pub fn start_gated(entries: Vec<Entry>) -> Self {
        Self::start_inner(entries, Duration::ZERO, Duration::ZERO, &[], true)
    }

    fn start_inner(
        entries: Vec<Entry>,
        delay: Duration,
        service: Duration,
        hold: &[(u8, u16)],
        gated: bool,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("loopback listener binds");
        let port = listener
            .local_addr()
            .expect("listener has a local address")
            .port();
        let entries = entries
            .into_iter()
            .map(|entry| {
                let mut body = entry.compressed.clone();
                body.extend_from_slice(&[0, 1]);
                ((entry.archive, entry.file), body)
            })
            .collect();
        let response_gate = gated.then(|| Arc::new(ResponseGate::default()));
        let state = Arc::new(PacedState {
            entries,
            hold: hold.to_vec(),
            seen: Mutex::new(HashMap::new()),
            delay,
            service,
            stats: Mutex::new(PacedStats::default()),
            changed: Condvar::new(),
            response_gate,
            stop: AtomicBool::new(false),
            active: Mutex::new(Vec::new()),
        });
        let server_state = Arc::clone(&state);
        let thread = thread::spawn(move || {
            let mut handlers = Vec::new();
            loop {
                let (socket, _) = match listener.accept() {
                    Ok(connection) => connection,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => panic!("paced entry accept failed: {error}"),
                };
                if server_state.stop.load(Ordering::Acquire) {
                    break;
                }
                server_state
                    .active
                    .lock()
                    .expect("mutex is not poisoned")
                    .push(socket.try_clone().expect("socket handle is cloned"));
                let client_state = Arc::clone(&server_state);
                handlers.push(thread::spawn(move || {
                    serve_paced_connection(socket, client_state)
                }));
            }
            for handler in handlers {
                let _ = handler.join();
            }
        });
        Self {
            port,
            state,
            thread: Some(thread),
        }
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn stats(&self) -> PacedStats {
        *self.state.stats.lock().expect("mutex is not poisoned")
    }

    /// Wait until the reader observes `count` requests.
    pub fn wait_for_requests(&self, count: usize, timeout: Duration) -> bool {
        wait_until(&self.state.stats, &self.state.changed, timeout, |stats| {
            stats.requests >= count
        })
    }

    /// Wait until the reader observes `count` distinct entries.
    pub fn wait_for_unique_requests(&self, count: usize, timeout: Duration) -> bool {
        wait_until(&self.state.stats, &self.state.changed, timeout, |stats| {
            stats.unique_requests >= count
        })
    }

    /// Wait until the writer sends `count` responses.
    pub fn wait_for_responses(&self, count: usize, timeout: Duration) -> bool {
        wait_until(&self.state.stats, &self.state.changed, timeout, |stats| {
            stats.responses >= count
        })
    }

    pub fn release_next_response(&self) {
        self.state
            .response_gate
            .as_ref()
            .expect("response release requires a gated entry server")
            .release(1);
    }

    /// How many times the server read a request for this entry.
    pub fn requests_for(&self, archive: u8, file: u16) -> usize {
        self.state
            .seen
            .lock()
            .expect("mutex is not poisoned")
            .get(&(archive, file))
            .map(|seen| seen.requests)
            .unwrap_or(0)
    }

    pub fn shutdown(&mut self) {
        if self.thread.is_none() {
            return;
        }
        self.state.stop.store(true, Ordering::Release);
        if let Some(gate) = &self.state.response_gate {
            gate.wake();
        }
        for socket in self
            .state
            .active
            .lock()
            .expect("mutex is not poisoned")
            .iter()
        {
            let _ = socket.shutdown(Shutdown::Both);
        }
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
impl Drop for PacedEntryServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn serve_paced_connection(mut socket: TcpStream, state: Arc<PacedState>) {
    // One write per response and no Nagle delay: a split header and body
    // would otherwise wait for the client's delayed ACK.
    socket.set_nodelay(true).expect("nodelay is set");
    let mut handshake = [0u8; 1];
    if socket.read_exact(&mut handshake).is_err() || handshake[0] != 15 {
        return;
    }
    if socket.write_all(&[0; 8]).is_err() {
        return;
    }
    let (due_tx, due_rx) = std::sync::mpsc::channel::<(Instant, u8, u16)>();
    let mut writer = socket.try_clone().expect("socket handle is cloned");
    let writer_state = Arc::clone(&state);
    let writer_thread = thread::spawn(move || {
        let mut last = Instant::now()
            .checked_sub(writer_state.service)
            .expect("monotonic clock is further along than the writer service time");
        while let Ok((arrived, archive, file)) = due_rx.recv() {
            if writer_state.hold.contains(&(archive, file)) {
                continue;
            }
            if let Some(gate) = &writer_state.response_gate {
                if !gate.acquire(&writer_state.stop) {
                    break;
                }
            }
            let due = (arrived + writer_state.delay).max(last + writer_state.service);
            thread::sleep(due.saturating_duration_since(Instant::now()));
            let Some(body) = writer_state.entries.get(&(archive, file)) else {
                return;
            };
            let mut response = Vec::with_capacity(6 + body.len());
            response.push(archive);
            response.extend_from_slice(&file.to_be_bytes());
            response.extend_from_slice(&(body.len() as u16).to_be_bytes());
            response.push(0);
            response.extend_from_slice(body);
            // Hold the stats lock through the write so a new unique request
            // cannot race the outstanding decrement.
            let mut stats = writer_state.stats.lock().expect("mutex is not poisoned");
            if writer.write_all(&response).is_err() {
                stats.write_failures += 1;
                {
                    let mut seen = writer_state.seen.lock().expect("mutex is not poisoned");
                    for key in std::iter::once((archive, file))
                        .chain(due_rx.try_iter().map(|(_, archive, file)| (archive, file)))
                    {
                        if let Some(request) = seen.get_mut(&key) {
                            request.scheduled = false;
                        }
                    }
                }
                writer_state.changed.notify_all();
                drop(stats);
                // A disconnected request can consume a gate permit without a reply.
                // Return it so a live retry can use the permit.
                if let Some(gate) = &writer_state.response_gate {
                    gate.release(1);
                }
                return;
            }
            last = Instant::now();
            {
                let mut seen = writer_state.seen.lock().expect("mutex is not poisoned");
                let request = seen
                    .get_mut(&(archive, file))
                    .expect("written entries have an observed request");
                request.scheduled = false;
                request.completed = true;
            }
            stats.outstanding -= 1;
            stats.responses += 1;
            writer_state.changed.notify_all();
        }
    });
    loop {
        if state.stop.load(Ordering::Acquire) {
            break;
        }
        let mut request = [0u8; 4];
        if socket.read_exact(&mut request).is_err() {
            break;
        }
        let (archive, file) = (request[0], u16::from_be_bytes([request[1], request[2]]));
        let key = (archive, file);
        let (is_new, schedule) = {
            let mut seen = state.seen.lock().expect("mutex is not poisoned");
            let request = seen.entry(key).or_default();
            let is_new = request.requests == 0;
            request.requests += 1;
            let schedule = !request.completed && !request.scheduled;
            if schedule {
                request.scheduled = true;
            }
            (is_new, schedule)
        };
        let arrived = Instant::now();
        let mut stats = state.stats.lock().expect("mutex is not poisoned");
        stats.requests += 1;
        if is_new {
            if stats.unique_requests > 0 && stats.outstanding == 0 {
                stats.idle_restarts += 1;
                stats.last_idle_restart = Some(stats.unique_requests);
            }
            stats.unique_requests += 1;
            stats.outstanding += 1;
            stats.max_outstanding = stats.max_outstanding.max(stats.outstanding);
        }
        state.changed.notify_all();
        if schedule && due_tx.send((arrived, archive, file)).is_err() {
            if let Some(request) = state
                .seen
                .lock()
                .expect("mutex is not poisoned")
                .get_mut(&key)
            {
                if !request.completed {
                    request.scheduled = false;
                }
            }
            state.changed.notify_all();
            break;
        }
    }
    drop(due_tx);
    let _ = writer_thread.join();
}

pub fn prepare(
    source: &Path,
    root: &Path,
    asset_port: u16,
    game_port: u16,
    revision: client::io::ClientRevision,
) -> Result<Arc<PreparedRuntimeCache>, String> {
    prepare_runtime_cache(&RuntimeCacheRequest {
        revision,
        transport: Transport::Tcp,
        jag_source: source,
        snapshot_root: root,
        asset_host: "127.0.0.1",
        asset_port,
        game_host: "127.0.0.1",
        game_port,
    })
    .map_err(|error| error.to_string())
}

pub fn flip_same_size_bytes(path: &Path) -> io::Result<()> {
    let mut bytes = std::fs::read(path)?;
    if bytes.len() <= 8 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "fixture too short to mutate byte 8",
        ));
    }
    bytes[8] ^= 1;
    std::fs::write(path, bytes)
}

pub fn forge_integrity_digest(retained_dir: &Path) -> io::Result<()> {
    forge_digest(retained_dir, "payload.models.bin.sha256")
}

pub fn forge_manifest_digest(retained_dir: &Path) -> io::Result<()> {
    forge_digest(retained_dir, "manifest.sha256")
}

fn forge_digest(retained_dir: &Path, field: &str) -> io::Result<()> {
    let path = retained_dir.join("integrity");
    let original = std::fs::read_to_string(&path)?;
    let mut changed = false;
    let mut output = String::new();
    for line in original.lines() {
        let Some((key, value)) = line.split_once('=') else {
            output.push_str(line);
            output.push('\n');
            continue;
        };
        if !changed && key == field {
            let replacement = if value == "0".repeat(value.len()) {
                "1".repeat(value.len())
            } else {
                "0".repeat(value.len())
            };
            output.push_str(key);
            output.push('=');
            output.push_str(&replacement);
            output.push('\n');
            changed = true;
        } else {
            output.push_str(line);
            output.push('\n');
        }
    }
    if !changed {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("integrity sidecar has no {field} field"),
        ));
    }
    std::fs::write(path, output)
}
