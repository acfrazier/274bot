//! First-run SoundFont fetch: highmem MIDI needs `SCC1_Florestan.sf2` in the
//! client cache, and an end-user install has none. The file is downloaded once
//! from the active server's web origin, validated, and cached before the
//! client's background SoundFont preload runs. Every failure leaves MIDI
//! silent, as before this module existed.

use std::fs;
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use api::hostlog::{Category, Level};

/// The file the client's SoundFont search finds first in `cache_dir`.
const FONT_FILE: &str = "SCC1_Florestan.sf2";
/// Names the client's own search already accepts under `cache_dir`.
const LOCAL_NAMES: [&str; 3] = [FONT_FILE, "Florestan.sf2", "soundfont.sf2"];
/// Where the server publishes the font, in the order they are tried.
const REMOTE_PATHS: [&str; 2] = ["/client/SCC1_Florestan.sf2", "/bot/SCC1_Florestan.sf2"];
/// Largest body accepted, so a misbehaving server cannot exhaust memory.
const MAX_BODY: usize = 16 * 1024 * 1024;
/// Largest response head accepted before the body starts.
const MAX_HEAD: usize = 16 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(10);
/// One whole download, however slowly the server trickles it.
const DEADLINE: Duration = Duration::from_secs(120);

/// The active server's web origin: where its `/client` and `/bot` files live.
pub struct Origin {
    pub transport: api::Transport,
    pub host: String,
    pub port: u16,
}

/// How the cache stands once [`ensure_sound_font`] returns.
#[derive(Debug, PartialEq, Eq)]
pub enum Availability {
    /// A SoundFont was already in the cache; no network traffic happened.
    Cached,
    /// The font was downloaded and cached by this call.
    Fetched,
    /// No font is cached and none could be fetched; MIDI stays silent.
    Missing,
}

/// Make the client's SoundFont preload find a font when the server hosts one,
/// without ever blocking the caller: the fetch and the preload run on one
/// background thread.
pub fn preload_or_fetch_sound_font_async(
    cache_dir: &str,
    origin: Option<Origin>,
) -> io::Result<JoinHandle<()>> {
    let cache_dir = cache_dir.to_string();
    std::thread::Builder::new()
        .name("soundfont-fetch".into())
        .spawn(move || {
            let availability = ensure_sound_font(Path::new(&cache_dir), origin.as_ref());
            if availability == Availability::Missing {
                api::host_log!(
                    Category::Lifecycle,
                    Level::Info,
                    "soundfont: none cached or fetchable; midi stays silent"
                );
            }
            client_adapter::sound::midi::preload_sound_font_async(&cache_dir);
        })
}

/// Leave a SoundFont in `cache_dir` when one is already there or the origin
/// serves one.
pub fn ensure_sound_font(cache_dir: &Path, origin: Option<&Origin>) -> Availability {
    if LOCAL_NAMES
        .iter()
        .any(|name| cache_dir.join(name).is_file())
    {
        return Availability::Cached;
    }
    let Some(origin) = origin else {
        return Availability::Missing;
    };
    for path in REMOTE_PATHS {
        let Ok(body) = get(origin, path) else {
            continue;
        };
        if !is_sound_font(&body) {
            continue;
        }
        return match store(cache_dir, &body) {
            Ok(()) => {
                api::host_log!(
                    Category::Lifecycle,
                    Level::Info,
                    "soundfont: fetched {path} ({} bytes) into the client cache",
                    body.len()
                );
                Availability::Fetched
            }
            Err(_) => Availability::Missing,
        };
    }
    Availability::Missing
}

/// A RIFF `sfbk` file whose declared size the bytes cover, so a cut-off
/// transfer or an HTML error page never becomes the cached font.
fn is_sound_font(bytes: &[u8]) -> bool {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"sfbk" {
        return false;
    }
    let declared = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    declared >= 4 && declared + 8 <= bytes.len()
}

/// Write through a temp file in `cache_dir` and rename, so a reader never
/// sees a partial font; the temp file is removed when anything fails.
fn store(cache_dir: &Path, body: &[u8]) -> io::Result<()> {
    fs::create_dir_all(cache_dir)?;
    let temp = cache_dir.join(format!("{FONT_FILE}.tmp.{}", std::process::id()));
    let written =
        fs::write(&temp, body).and_then(|()| fs::rename(&temp, cache_dir.join(FONT_FILE)));
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}

/// `GET path` from `origin` over its transport (TLS for a `wss` profile).
fn get(origin: &Origin, path: &str) -> io::Result<Vec<u8>> {
    let started = Instant::now();
    let tcp = connect(&origin.host, origin.port)?;
    if origin.transport.uses_tls() {
        let connector = native_tls::TlsConnector::new().map_err(io::Error::other)?;
        let mut stream = connector
            .connect(&origin.host, tcp)
            .map_err(io::Error::other)?;
        exchange(&mut stream, &origin.host, path, started)
    } else {
        let mut stream = tcp;
        exchange(&mut stream, &origin.host, path, started)
    }
}

fn connect(host: &str, port: u16) -> io::Result<TcpStream> {
    let mut last = io::Error::from(io::ErrorKind::NotFound);
    for address in (host, port).to_socket_addrs()? {
        match TcpStream::connect_timeout(&address, IO_TIMEOUT) {
            Ok(tcp) => {
                tcp.set_read_timeout(Some(IO_TIMEOUT))?;
                tcp.set_write_timeout(Some(IO_TIMEOUT))?;
                return Ok(tcp);
            }
            Err(error) => last = error,
        }
    }
    Err(last)
}

/// Send the request and return the body of a `200` reply. A reply that ends
/// in a read error (a TLS close without `close_notify`) keeps the bytes it
/// delivered; [`is_sound_font`] and `Content-Length` decide whether they are
/// whole.
fn exchange(
    stream: &mut (impl Read + Write),
    host: &str,
    path: &str,
    started: Instant,
) -> io::Result<Vec<u8>> {
    write!(
        stream,
        "GET {path} HTTP/1.0\r\nHost: {host}\r\nConnection: close\r\n\r\n"
    )?;
    stream.flush()?;
    let mut received = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    while started.elapsed() < DEADLINE {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(count) => received.extend_from_slice(&chunk[..count]),
        }
        if received.len() > MAX_HEAD + MAX_BODY {
            return Err(io::Error::other("reply exceeds the size cap"));
        }
    }
    parse_reply(&received)
}

fn invalid(what: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

fn parse_reply(received: &[u8]) -> io::Result<Vec<u8>> {
    let split = received
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .filter(|&split| split <= MAX_HEAD)
        .ok_or(invalid("no response head"))?;
    let head = std::str::from_utf8(&received[..split]).map_err(|_| invalid("response head"))?;
    let mut lines = head.split("\r\n");
    let status = lines.next().unwrap_or_default();
    if !(status.starts_with("HTTP/1.0 200 ") || status.starts_with("HTTP/1.1 200 ")) {
        return Err(invalid("not a 200 reply"));
    }
    let body = &received[split + 4..];
    if body.len() > MAX_BODY {
        return Err(invalid("body exceeds the size cap"));
    }
    match content_length(lines) {
        Some(length) if body.len() < length => Err(invalid("body shorter than Content-Length")),
        _ => Ok(body.to_vec()),
    }
}

fn content_length<'a>(mut headers: impl Iterator<Item = &'a str>) -> Option<usize> {
    headers.find_map(|line| {
        let (name, value) = line.split_once(':')?;
        if name.eq_ignore_ascii_case("content-length") {
            value.trim().parse().ok()
        } else {
            None
        }
    })
}
