//! Live-harness pacing against a lockstep rev-289 engine (`LOCKSTEP_SOCK`).
//!
//! The engine of `tools/engine-patches/289/lockstep-289.patch` runs no clock: a world cycle
//! happens only when a `{"cmd":"step","n":1}` line arrives on its control socket. With
//! `BOT_LOCKSTEP_SOCK` set, a live cell therefore runs at the speed of the CPU, not at 300 ms
//! per tick. One in-game slot owns the world clock ([`Pacer`]): after a frame budget it flushes
//! its pending packets, tells the engine how many bytes to wait for (`expectedBytes`, so no
//! action lands a tick late) and steps once, then runs frames until the whole tick has been
//! read. While no slot owns the clock, a free-running stepper ([`Link`]) cycles the world so
//! logins, logouts and their saves finish.
//!
//! Scope: one in-game slot per process (a second pacing slot panics). Compiled only with the
//! `lockstep` feature, so production builds carry none of it.

use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpStream;
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use api::host_log;
use api::hostlog::{Category, Level};
use api::interact::Driver;
use client_adapter::Client;

const SOCK_ENV: &str = "BOT_LOCKSTEP_SOCK";
const FRAMES_ENV: &str = "BOT_LOCKSTEP_FRAMES";
const TICK_MS_ENV: &str = "BOT_LOCKSTEP_TICK_MS";
const DEFAULT_FRAMES_PER_TICK: u32 = 15;
const QUIET_FRAMES: u32 = 2;
const TCP_SCHEME: &str = "tcp://";
const RPC_TIMEOUT: Duration = Duration::from_secs(120);
const IDLE_POLL: Duration = Duration::from_millis(2);
const KEEPALIVE_EVERY_TICKS: u64 = 32;
const CATCH_UP_BOUND: Duration = Duration::from_secs(10);

enum Sock {
    Tcp(TcpStream),
    #[cfg(unix)]
    Unix(UnixStream),
}

#[cfg(unix)]
impl From<UnixStream> for Sock {
    fn from(stream: UnixStream) -> Self {
        Self::Unix(stream)
    }
}

impl Sock {
    fn try_clone(&self) -> io::Result<Self> {
        match self {
            Self::Tcp(stream) => stream.try_clone().map(Self::Tcp),
            #[cfg(unix)]
            Self::Unix(stream) => stream.try_clone().map(Self::Unix),
        }
    }

    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            Self::Tcp(stream) => stream.set_read_timeout(timeout),
            #[cfg(unix)]
            Self::Unix(stream) => stream.set_read_timeout(timeout),
        }
    }
}

impl Read for Sock {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Tcp(stream) => stream.read(buf),
            #[cfg(unix)]
            Self::Unix(stream) => stream.read(buf),
        }
    }
}

impl Write for Sock {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Tcp(stream) => stream.write(buf),
            #[cfg(unix)]
            Self::Unix(stream) => stream.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Tcp(stream) => stream.flush(),
            #[cfg(unix)]
            Self::Unix(stream) => stream.flush(),
        }
    }
}

#[cfg(unix)]
fn connect_unix(path: &str) -> io::Result<Sock> {
    UnixStream::connect(path).map(Sock::from)
}

#[cfg(not(unix))]
fn connect_unix(_: &str) -> io::Result<Sock> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "lockstep Unix control sockets require a Unix host; use tcp://host:port",
    ))
}

fn connect_tcp(addr: &str) -> io::Result<Sock> {
    let stream = TcpStream::connect(addr)?;
    stream.set_nodelay(true)?;
    Ok(Sock::Tcp(stream))
}

fn connect(spec: &str) -> io::Result<(Sock, Sock)> {
    let writer = match spec.strip_prefix(TCP_SCHEME) {
        Some(addr) => connect_tcp(addr)?,
        None => connect_unix(spec)?,
    };
    writer.set_read_timeout(Some(RPC_TIMEOUT))?;
    let reader = writer.try_clone()?;
    Ok((writer, reader))
}

struct StepReply {
    tick: u64,
    out_bytes: BTreeMap<i32, u64>,
}

fn parse_reply(line: &str) -> Result<StepReply, String> {
    let value: serde_json::Value =
        serde_json::from_str(line).map_err(|error| format!("bad reply `{line}`: {error}"))?;
    if value["ok"].as_bool() != Some(true) {
        return Err(format!("engine refused step: {line}"));
    }
    let tick = value["tick"].as_u64().ok_or("reply has no tick")?;
    let mut out_bytes = BTreeMap::new();
    for (slot, bytes) in value["outBytes"].as_object().into_iter().flatten() {
        let (Ok(slot), Some(bytes)) = (slot.parse(), bytes.as_u64()) else {
            return Err(format!("bad outBytes entry in `{line}`"));
        };
        out_bytes.insert(slot, bytes);
    }
    Ok(StepReply { tick, out_bytes })
}

struct Conn {
    writer: Sock,
    reader: BufReader<Sock>,
    line: String,
    latest: BTreeMap<i32, u64>,
    tick: u64,
}

impl Conn {
    fn step(&mut self, expected: Option<(i32, u64)>) -> io::Result<()> {
        let request = match expected {
            Some((slot, bytes)) => {
                format!("{{\"cmd\":\"step\",\"n\":1,\"expectedBytes\":{{\"{slot}\":{bytes}}}}}\n")
            }
            None => "{\"cmd\":\"step\",\"n\":1}\n".to_owned(),
        };
        self.writer.write_all(request.as_bytes())?;
        self.line.clear();
        if self.reader.read_line(&mut self.line)? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "lockstep engine closed its control socket",
            ));
        }
        let reply = parse_reply(self.line.trim()).map_err(io::Error::other)?;
        self.tick = reply.tick;
        self.latest = reply.out_bytes;
        Ok(())
    }
}

/// The process's one connection to the lockstep engine.
pub struct Link {
    conn: Mutex<Conn>,
    paced: AtomicBool,
    logins: AtomicU32,
    online: AtomicBool,
    draining: AtomicBool,
    closed: AtomicBool,
    frames_per_tick: u32,
    min_tick: Duration,
}

impl Link {
    fn new(
        writer: impl Into<Sock>,
        reader: impl Into<Sock>,
        frames_per_tick: u32,
        min_tick: Duration,
    ) -> Self {
        Self {
            conn: Mutex::new(Conn {
                writer: writer.into(),
                reader: BufReader::new(reader.into()),
                line: String::new(),
                latest: BTreeMap::new(),
                tick: 0,
            }),
            paced: AtomicBool::new(false),
            logins: AtomicU32::new(0),
            online: AtomicBool::new(false),
            draining: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            frames_per_tick,
            min_tick,
        }
    }

    fn conn(&self) -> MutexGuard<'_, Conn> {
        self.conn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn step(&self, conn: &mut Conn, expected: Option<(i32, u64)>) -> io::Result<()> {
        if let Err(error) = conn.step(expected) {
            self.closed.store(true, Ordering::Release);
            return Err(error);
        }
        let online = !conn.latest.is_empty();
        self.online.store(online, Ordering::Release);
        if !online {
            self.draining.store(false, Ordering::Release);
        }
        Ok(())
    }

    fn free_run_wanted(&self) -> bool {
        !self.paced.load(Ordering::Acquire)
            && (self.logins.load(Ordering::Acquire) > 0
                || (self.draining.load(Ordering::Acquire) && self.online.load(Ordering::Acquire)))
    }
}

fn free_run(link: &Link) {
    loop {
        if !link.free_run_wanted() {
            thread::sleep(IDLE_POLL);
            continue;
        }
        let mut conn = link.conn();
        if !link.paced.load(Ordering::Acquire) {
            if let Err(error) = link.step(&mut conn, None) {
                host_log!(
                    Category::Lifecycle,
                    Level::Error,
                    "lockstep free-runner stopping ({SOCK_ENV}): {error}"
                );
                return;
            }
        }
    }
}

fn frames_per_tick() -> u32 {
    std::env::var(FRAMES_ENV)
        .ok()
        .and_then(|raw| raw.parse().ok())
        .filter(|frames| *frames > 0)
        .unwrap_or(DEFAULT_FRAMES_PER_TICK)
}

fn min_tick() -> Duration {
    let millis = std::env::var(TICK_MS_ENV)
        .ok()
        .and_then(|raw| raw.parse().ok())
        .unwrap_or(0);
    Duration::from_millis(millis)
}

fn open_link(path: &str) -> Arc<Link> {
    let (writer, reader) =
        connect(path).unwrap_or_else(|error| panic!("{SOCK_ENV}={path} is unreachable: {error}"));
    let link = Arc::new(Link::new(writer, reader, frames_per_tick(), min_tick()));
    let runner = Arc::clone(&link);
    thread::Builder::new()
        .name("lockstep-free-run".into())
        .spawn(move || free_run(&runner))
        .expect("failed to spawn the lockstep free-runner");
    host_log!(
        Category::Lifecycle,
        Level::Info,
        "lockstep engine attached sock={path} frames_per_tick={}",
        link.frames_per_tick
    );
    link
}

static LINK: LazyLock<Option<Arc<Link>>> = LazyLock::new(|| {
    let path = std::env::var(SOCK_ENV)
        .ok()
        .filter(|path| !path.is_empty())?;
    Some(open_link(&path))
});

/// The process's link, connected on first use; `None` when `BOT_LOCKSTEP_SOCK` is unset.
pub fn link() -> Option<&'static Arc<Link>> {
    LINK.as_ref()
}

/// While alive, the engine is cycled freely so a login handshake can complete.
pub struct LoginDrive(Arc<Link>);

impl Drop for LoginDrive {
    fn drop(&mut self) {
        self.0.logins.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Hold the world cycling for the duration of a login handshake; `None` without a lockstep
/// engine, or once its control socket has died.
pub fn login_drive() -> Option<LoginDrive> {
    let link = link().filter(|link| !link.closed.load(Ordering::Acquire))?;
    link.logins.fetch_add(1, Ordering::AcqRel);
    Some(LoginDrive(Arc::clone(link)))
}

fn bytes_in(client: &Client) -> u64 {
    client.stream_traffic().map_or(0, |(bytes_in, _)| bytes_in)
}

fn bytes_out(client: &Client) -> u64 {
    client
        .stream_traffic()
        .map_or(0, |(_, bytes_out)| bytes_out)
}

fn flush_out(client: &mut Client) -> bool {
    if client.outbound_len() == 0 {
        return true;
    }
    Driver::finish_pending_packet(client);
    let mut flushed = true;
    if let Some(Err(error)) = client.write_outbound() {
        flushed = false;
        host_log!(
            Category::Lifecycle,
            Level::Warn,
            "lockstep flush failed: {error}"
        );
    }
    client.discard_outbound();
    client.set_last_outbound(Instant::now());
    flushed
}

fn server_slot(client: &Client, latest: &BTreeMap<i32, u64>) -> Option<i32> {
    if latest.contains_key(&client.self_slot()) {
        return Some(client.self_slot());
    }
    match latest.keys().collect::<Vec<_>>()[..] {
        [only] => Some(*only),
        _ => None,
    }
}

/// One in-game slot's ownership of the world clock.
pub struct Pacer {
    link: Arc<Link>,
    owns: bool,
    frames: u32,
    ticks: u64,
    out_base: u64,
    awaiting: Option<u64>,
    awaiting_since: Instant,
    last_step: Instant,
    engine_time: Duration,
    started: Instant,
}

impl Pacer {
    /// A pacer when `BOT_LOCKSTEP_SOCK` is set.
    pub fn from_env() -> Option<Self> {
        Some(Self::with_link(Arc::clone(link()?)))
    }

    fn with_link(link: Arc<Link>) -> Self {
        Self {
            link,
            owns: false,
            frames: 0,
            ticks: 0,
            out_base: 0,
            awaiting: None,
            awaiting_since: Instant::now(),
            last_step: Instant::now(),
            engine_time: Duration::ZERO,
            started: Instant::now(),
        }
    }

    /// Whether this client is in a session the pacer should drive.
    pub fn drives(client: &Client) -> bool {
        client.ingame() && client.stream_connected()
    }

    /// End this session's ownership: the free-runner drains the world until the player is gone.
    pub fn release(&mut self) {
        if self.owns {
            self.owns = false;
            self.awaiting = None;
            self.link.draining.store(true, Ordering::Release);
            self.link.paced.store(false, Ordering::Release);
        }
    }

    fn acquire(&mut self, client: &Client) {
        let conn = self.link.conn();
        if self.link.paced.swap(true, Ordering::AcqRel) {
            panic!("{SOCK_ENV} paces exactly one in-game slot per process");
        }
        self.owns = true;
        self.link.draining.store(false, Ordering::Release);
        self.frames = 0;
        self.out_base = bytes_out(client);
        self.awaiting =
            server_slot(client, &conn.latest).and_then(|slot| conn.latest.get(&slot).copied());
        self.awaiting_since = Instant::now();
    }

    /// Run after every in-game frame: let the client finish reading the last tick, then once a
    /// frame budget has passed, flush and step the world. A `quiet` slot (observer idle, nothing
    /// forcing frame cadence) is one the production loop would park until the next tick's
    /// packet, so it steps after [`QUIET_FRAMES`] instead of the full budget. The pacing floor
    /// (`BOT_LOCKSTEP_TICK_MS`) is slept out here, before the step: returning to the frame loop
    /// instead would run extra client frames, so `BOT_LOCKSTEP_FRAMES` would stop bounding the
    /// frames per world tick.
    pub fn after_frame(&mut self, client: &mut Client, quiet: bool) {
        if !self.owns {
            self.acquire(client);
        }
        if let Some(target) = self.awaiting {
            if bytes_in(client) < target && self.awaiting_since.elapsed() < CATCH_UP_BOUND {
                return;
            }
            self.awaiting = None;
        }
        self.frames += 1;
        let due = match (client.scene_state() == 2, quiet) {
            (false, _) => 1,
            (true, true) => QUIET_FRAMES.min(self.link.frames_per_tick),
            (true, false) => self.link.frames_per_tick,
        };
        if self.frames >= due {
            let remaining = self.link.min_tick.saturating_sub(self.last_step.elapsed());
            if !remaining.is_zero() {
                thread::sleep(remaining);
            }
            self.step_world(client);
        }
    }

    fn step_world(&mut self, client: &mut Client) {
        let flushed = flush_out(client);
        let written = bytes_out(client);
        let sent = written.saturating_sub(self.out_base);
        self.out_base = written;
        let mut conn = self.link.conn();
        let expected = server_slot(client, &conn.latest)
            .filter(|_| flushed && sent > 0)
            .map(|slot| (slot, sent));
        let engine_started = Instant::now();
        if let Err(error) = self.link.step(&mut conn, expected) {
            panic!("lockstep step failed ({SOCK_ENV}): {error}");
        }
        self.engine_time += engine_started.elapsed();
        let slot = server_slot(client, &conn.latest);
        self.awaiting = slot.and_then(|slot| conn.latest.get(&slot).copied());
        self.awaiting_since = Instant::now();
        self.last_step = self.awaiting_since;
        self.frames = 0;
        self.ticks += 1;
        if self.ticks.is_multiple_of(KEEPALIVE_EVERY_TICKS) {
            let now = Instant::now();
            client.set_last_outbound(now.checked_sub(Duration::from_secs(2)).unwrap_or(now));
        }
    }
}

impl Drop for Pacer {
    fn drop(&mut self) {
        self.release();
        if self.ticks > 0 {
            host_log!(
                Category::Lifecycle,
                Level::Info,
                "lockstep pacer ticks={} wall_ms={} engine_ms={}",
                self.ticks,
                self.started.elapsed().as_millis(),
                self.engine_time.as_millis()
            );
        }
    }
}

#[cfg(all(test, unix))]
#[path = "lockstep_tests.rs"]
mod tests;

#[cfg(test)]
mod transport_tests {
    use std::net::TcpListener;

    use super::*;

    fn spawn_tcp_engine() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        thread::spawn(move || {
            let Ok((socket, _)) = listener.accept() else {
                return;
            };
            let Ok(mut writer) = socket.try_clone() else {
                return;
            };
            let mut tick = 0u64;
            let mut line = String::new();
            let mut reader = BufReader::new(socket);
            while reader.read_line(&mut line).is_ok_and(|read| read > 0) {
                let reply = if line.trim() == "{\"cmd\":\"step\",\"n\":1}" {
                    tick += 1;
                    format!("{{\"ok\":true,\"tick\":{tick},\"outBytes\":{{}}}}\n")
                } else {
                    "{\"ok\":false}\n".to_owned()
                };
                line.clear();
                if writer.write_all(reply.as_bytes()).is_err() {
                    return;
                }
            }
        });
        format!("{TCP_SCHEME}{addr}")
    }

    #[test]
    fn tcp_loopback_step_round_trip() {
        let spec = spawn_tcp_engine();
        let (writer, reader) = connect(&spec).expect("connect over tcp");
        let link = Link::new(writer, reader, 1, Duration::ZERO);
        let mut conn = link.conn();
        for expected_tick in 1..=2 {
            link.step(&mut conn, None).expect("step over tcp");
            assert_eq!(conn.tick, expected_tick);
            assert!(conn.latest.is_empty());
        }
        assert!(!link.closed.load(Ordering::Acquire));
    }

    #[test]
    fn invalid_tcp_address_is_an_error() {
        assert!(connect("tcp://not an address").is_err());
        assert!(connect("tcp://127.0.0.1").is_err(), "a port is required");
    }

    #[test]
    fn refused_tcp_connection_is_an_error() {
        let port = TcpListener::bind("127.0.0.1:0")
            .and_then(|listener| listener.local_addr())
            .map(|addr| addr.port())
            .expect("reserve a port");
        assert!(connect(&format!("{TCP_SCHEME}127.0.0.1:{port}")).is_err());
    }
}
