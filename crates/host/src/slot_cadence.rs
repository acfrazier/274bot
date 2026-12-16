//! Slot frame-loop cadence: the 20 ms / 1 fps / idle park decisions, the
//! socket park itself, and the paint-cadence gates the slot loop reads.

use std::thread;
use std::time::{Duration, Instant};

use client_adapter::render::backend::BackendKind;
use client_adapter::Client;

use crate::slot_io::{SlotInput, SlotPark};

/// The 274 client's frame time: one `mainloop` pass every 20 ms.
pub(crate) const FRAME_MS: Duration = Duration::from_millis(20);
/// Java 289's steady-state title flame frame time.
pub(crate) const TITLE_FLAME_FRAME_TIME: Duration = Duration::from_millis(37);

/// Park bound for an idle slot: the 274 server's game-tick cadence
/// (`PLAYER_INFO` every ~600 ms), so a missed/absent packet never leaves a
/// parked slot asleep past one tick.
pub(crate) const IDLE_PARK_MS: Duration = Duration::from_millis(600);

/// Park bound while the client socket is stalled (a wake consumed no bytes:
/// EOF, or a packet still mid-flight). Shorter than the tick bound so the
/// wall-clock game-loop watchdog still notices a dead server promptly, but
/// long enough that a permanently-readable socket cannot busy-spin the slot.
pub(crate) const STALL_PARK_MS: Duration = Duration::from_millis(200);

/// Park bound for a watch-only 1 fps sidecar: the 1 s wall-clock repaint
/// cadence. The slot wakes once a second to drain the socket and decide
/// the paint; a packet arriving mid-park still wakes the poll immediately,
/// so nothing is ever dropped.
pub(crate) const WATCH_PARK_MS: Duration = Duration::from_secs(1);

/// Watch-only repaint bound: the rail/sidecar picture refreshes once a
/// wall-clock second. Elapsed time, not a tick count — the slot is parked
/// on [`WATCH_PARK_MS`], so ticks (one per wake) are not a clock.
pub(crate) const WATCH_PAINT_MS: Duration = Duration::from_secs(1);

/// Frame-loop cadence: a slot that captures input, is still loading (TV
/// static re-rolls every 20 ms), or runs full-rate (the panel's sidecar-50
/// pref, or the TV full-rate latch) keeps the fixed 20 ms loop — that loop
pub(crate) fn slot_want_cpu(input: Option<&SlotInput>) -> bool {
    let from_slot = input.map(|i| i.prefer_cpu()).unwrap_or(false);
    let from_env = std::env::var("BOT_CPU").map(|v| v == "1").unwrap_or(false);
    from_slot || from_env
}

/// Whether this slot's 20 ms loop is the **input** cadence (`SlotInput`
/// but not capture/full-rate is **watch-only 1 fps**: the picture only
/// refreshes once a second, so the slot parks on the 1 s wall-clock bound
/// instead of holding the 20 ms sim loop for a 1 fps sidecar. `busy`
/// (script/cheat/nav work from the observe hook) also keeps a slot on the
/// frame loop.
pub(crate) fn frame_cadence(client: &Client, input: Option<&SlotInput>) -> bool {
    input.map(|i| i.enabled()).unwrap_or(false)
        || input.is_some_and(SlotInput::key_input_active)
        || (client.draw
            && (input.map(|i| i.full_rate()).unwrap_or(false)
                || (client.ingame && client.scene_state != 2)))
}

/// A watch-only 1 fps sidecar: the renderer is on but nothing needs the
/// 20 ms loop (no capture, no full-rate, not still loading) — it parks on
/// the 1 s wall-clock repaint bound.
pub(crate) fn watch_only(client: &Client, input: Option<&SlotInput>) -> bool {
    client.draw && !frame_cadence(client, input)
}

/// Payload bytes the client's stream has consumed; 0 when no stream.
pub(crate) fn stream_bytes(client: &Client) -> u64 {
    client.stream.as_ref().map(|s| s.bytes_in()).unwrap_or(0)
}

/// Why a head was retired from the slot.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum HeadDropEdge {
    /// Draw turned off: drop the 3D world, or only its overlay meshes when
    /// the client still wants the world resident.
    DrawOff,
    /// Backend or memory mode flipped (`draw` stays on): overlay meshes stay
    /// on the sim, but loc models died with the head — re-arm share-light and
    /// dirty `minimap_level` so the new pixmap is composed.
    BackendFlip,
}

/// Re-arm sim flags after dropping a `Renderer`.
///
/// Draw-off: drop the 3D world (the slot keeps simulating from the shared
/// region; the next head hydrates it again). A client that still wants its
/// world resident keeps it, minus overlay meshes, with overlay + share-light
/// re-armed. Backend flip (`draw` stays on): overlay meshes stay on the
/// world, but loc models died with the head — re-arm share-light and dirty
/// `minimap_level` so the new pixmap is composed.
pub(crate) fn rearm_after_head_drop(client: &mut Client, edge: Option<HeadDropEdge>) {
    match edge {
        Some(HeadDropEdge::DrawOff) => {
            if !client.render_world_wanted() {
                client.set_render_world_wanted(false);
            } else if let Some(world) = client.world_mut() {
                world.dematerialize_overlay();
            }
        }
        Some(HeadDropEdge::BackendFlip) => {
            if let Some(world) = client.world_mut() {
                world.share_light_pending = true;
            }
            client.minimap_level = -1;
        }
        None => {}
    }
}

/// How far past a timed wait's deadline the thread resumed (zero when
/// there was no timed wait). The capacity measure where the OS has neither
/// a run-queue nor a thread CPU clock.
pub(crate) fn wake_overshoot(deadline: Option<Instant>, now: Instant) -> Duration {
    deadline.map_or(Duration::ZERO, |deadline| {
        now.saturating_duration_since(deadline)
    })
}

/// Why a park returned.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ParkWake {
    /// The client socket became readable (data, EOF, or a socket error).
    Socket,
    /// A control kick landed (focus/draw/stop/spawn).
    Control,
    /// The park timeout (game-tick bound, or the stall bound) elapsed.
    Timeout,
}

/// A `poll`/`WSAPoll` readiness result: a pending result means at least one
/// buffered byte.
pub(crate) fn stream_ready(ready: std::io::Result<i32>) -> bool {
    ready.map_or(true, |bytes| bytes != 0)
}

/// Readiness includes WS leftovers and TLS/tungstenite buffers, not just
/// kernel bytes. `available` is nonblocking; an error wakes the ordinary
/// client transport-loss path. A stalled partial packet remains suppressed.
pub(crate) fn buffered_socket_ready(client: &mut Client, poll_socket: bool) -> bool {
    poll_socket
        && client
            .stream
            .as_mut()
            .is_some_and(|stream| stream_ready(stream.available()))
}

/// The two stack poll entries a park waits on: the control wake (index 0
/// when present) and, when the socket is polled, the client stream.
#[cfg(unix)]
pub(crate) struct PollSetup {
    fds: [libc::pollfd; 2],
    n: usize,
    socket: Option<usize>,
}

/// Fill the stack `pollfd` array. The control wake is registered first so
/// `fired(0)` always names it; the socket entry, when polled, takes the next
/// slot and its index is returned.
#[cfg(unix)]
pub(crate) fn build_poll_fds(
    client: &mut Client,
    ctl: Option<&SlotPark>,
    poll_socket: bool,
) -> PollSetup {
    let mut fds = [libc::pollfd {
        fd: -1,
        events: 0,
        revents: 0,
    }; 2];
    let mut n = 0usize;
    if let Some(ctl) = ctl {
        fds[n] = libc::pollfd {
            fd: ctl.fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        n += 1;
    }
    let mut socket = None;
    if poll_socket {
        if let Some(stream) = client.stream.as_ref() {
            fds[n] = libc::pollfd {
                fd: stream.fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            socket = Some(n);
            n += 1;
        }
    }
    PollSetup { fds, n, socket }
}

/// Resolve one `poll` result: socket first, then the control kick, else the
/// timeout. An undrained control fd stays readable and would re-fire every
/// park (busy loop), so a fired control entry is drained here.
#[cfg(unix)]
pub(crate) fn poll_wake(
    rc: i32,
    fds: &[libc::pollfd],
    ctl: Option<&SlotPark>,
    socket: Option<usize>,
) -> ParkWake {
    if rc <= 0 {
        return ParkWake::Timeout;
    }
    let fired = |i: usize| {
        fds[i].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0
    };
    let control_fired = match ctl {
        Some(ctl) if fired(0) => {
            ctl.drain();
            true
        }
        _ => false,
    };
    if let Some(i) = socket {
        if fired(i) {
            return ParkWake::Socket;
        }
    }
    if control_fired {
        return ParkWake::Control;
    }
    ParkWake::Timeout
}

/// Block until the client socket is readable, a control wake lands, or
/// `timeout` elapses. The socket is polled only when `poll_socket` — a
/// previous no-consumption wake (EOF or a packet still mid-flight) leaves
/// the socket permanently readable, so re-polling it would busy-spin.
/// No socket and no control channel falls back to sleeping the timeout.
///
/// Unix production body is stack `[pollfd; 2]` + inline `libc::poll` (no
/// heap). Windows counterpart uses fixed `[WSAPOLLFD; 2]` + `WSAPoll`.
#[cfg(unix)]
pub(crate) fn park(
    client: &mut Client,
    ctl: Option<&SlotPark>,
    poll_socket: bool,
    timeout: Duration,
) -> ParkWake {
    if buffered_socket_ready(client, poll_socket) {
        if let Some(ctl) = ctl {
            ctl.drain();
        }
        return ParkWake::Socket;
    }
    let PollSetup { mut fds, n, socket } = build_poll_fds(client, ctl, poll_socket);
    if n == 0 {
        thread::sleep(timeout);
        return ParkWake::Timeout;
    }
    let ms = i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX);
    // SAFETY: `fds` is a live stack array of at least `n` initialized `pollfd`
    // entries (`n <= 2`), and `poll` only writes `revents` within that range.
    let rc = unsafe { libc::poll(fds.as_mut_ptr(), n as libc::nfds_t, ms) };
    poll_wake(rc, &fds, ctl, socket)
}

/// The two stack `WSAPollFD` entries a park waits on.
#[cfg(windows)]
pub(crate) struct PollSetup {
    fds: [windows_sys::Win32::Networking::WinSock::WSAPOLLFD; 2],
    n: usize,
    socket: Option<usize>,
}

/// Fill the stack `WSAPOLLFD` array (control wake first, socket next).
#[cfg(windows)]
pub(crate) fn build_poll_fds(
    client: &mut Client,
    ctl: Option<&SlotPark>,
    poll_socket: bool,
) -> PollSetup {
    use windows_sys::Win32::Networking::WinSock::{POLLIN, SOCKET, WSAPOLLFD};
    let mut fds = [WSAPOLLFD {
        fd: SOCKET::MAX,
        events: 0,
        revents: 0,
    }; 2];
    let mut n = 0usize;
    if let Some(ctl) = ctl {
        fds[n] = WSAPOLLFD {
            fd: ctl.raw_socket() as SOCKET,
            events: POLLIN,
            revents: 0,
        };
        n += 1;
    }
    let mut socket = None;
    if poll_socket {
        if let Some(stream) = client.stream.as_ref() {
            fds[n] = WSAPOLLFD {
                fd: stream.raw_socket() as SOCKET,
                events: POLLIN,
                revents: 0,
            };
            socket = Some(n);
            n += 1;
        }
    }
    PollSetup { fds, n, socket }
}

/// Resolve one `WSAPoll` result: socket first, then the control kick, else
/// the timeout. A fired control entry is drained here (busy-loop guard).
#[cfg(windows)]
pub(crate) fn poll_wake(
    rc: i32,
    fds: &[windows_sys::Win32::Networking::WinSock::WSAPOLLFD],
    ctl: Option<&SlotPark>,
    socket: Option<usize>,
) -> ParkWake {
    use windows_sys::Win32::Networking::WinSock::{POLLERR, POLLHUP, POLLIN, POLLNVAL};
    if rc <= 0 {
        return ParkWake::Timeout;
    }
    let fired = |i: usize| fds[i].revents & (POLLIN | POLLHUP | POLLERR | POLLNVAL) != 0;
    let control_fired = match ctl {
        Some(ctl) if fired(0) => {
            ctl.drain();
            true
        }
        _ => false,
    };
    if let Some(i) = socket {
        if fired(i) {
            return ParkWake::Socket;
        }
    }
    if control_fired {
        return ParkWake::Control;
    }
    ParkWake::Timeout
}

/// Block until the client socket is readable, a control wake lands, or
/// `timeout` elapses (Windows body: fixed-size stack `WSAPoll` arrays, max 2
/// handles, same control-drain / socket-priority / timeout semantics).
#[cfg(windows)]
pub(crate) fn park(
    client: &mut Client,
    ctl: Option<&SlotPark>,
    poll_socket: bool,
    timeout: Duration,
) -> ParkWake {
    if buffered_socket_ready(client, poll_socket) {
        if let Some(ctl) = ctl {
            ctl.drain();
        }
        return ParkWake::Socket;
    }
    use windows_sys::Win32::Networking::WinSock::WSAPoll;
    let PollSetup { mut fds, n, socket } = build_poll_fds(client, ctl, poll_socket);
    if n == 0 {
        thread::sleep(timeout);
        return ParkWake::Timeout;
    }
    let ms = i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX);
    // SAFETY: `fds` is a live stack array of at least `n` initialized `WSAPOLLFD`
    // entries (`n <= 2`), and `WSAPoll` only writes `revents` within that range.
    let rc = unsafe { WSAPoll(fds.as_mut_ptr(), n as u32, ms) };
    poll_wake(rc, &fds, ctl, socket)
}

/// Which paint-cadence gate a slot frame reads.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RasterEdge {
    /// In-game view: capture (zap / full-rate) paints every tick.
    InGame,
    /// Captured or full-rate title: the 37 ms flame deadline plus visible-state
    /// dirtiness.
    Capture,
    /// Logged-out title: the in-game → title edge repaints once.
    Title,
    /// Draw-off logout edge: dirtiness passes the draw gate but must not
    /// construct a renderer.
    Idle,
}

/// Fast logged-out paint cadence for a captured/full-rate title. The first
/// visible title paints immediately; thereafter a paint is due only when the
/// flame clock reaches 37 ms or on the in-game → title edge (`dirty`). An
/// edge paint does not postpone the next flame deadline.
pub(crate) fn title_raster_this_tick(
    draw: bool,
    now: Instant,
    last_flame: &mut Option<Instant>,
    was_on: &mut bool,
    edge: RasterEdge,
) -> bool {
    if !draw {
        *was_on = false;
        return false;
    }
    let rising = !*was_on;
    *was_on = true;
    let dirty = edge == RasterEdge::Title;
    let flame_due =
        rising || last_flame.is_none_or(|last| now.duration_since(last) >= TITLE_FLAME_FRAME_TIME);
    if flame_due {
        *last_flame = Some(now);
    }
    flame_due || dirty
}

/// rs2b0t rail: watch-only paints on a 1 s **wall-clock** cadence — the
/// slot is parked, so ticks are not a clock; elapsed time since the last
/// paint decides, not a tick count. The first tick after draw rises paints
/// immediately so checking the box is not a cold hitch. Capture (input /
/// TV static / full-rate) paints every tick. Draw off never paints.
pub(crate) fn raster_this_tick(
    draw: bool,
    now: Instant,
    last_paint: &mut Option<Instant>,
    was_on: &mut bool,
    demand: RasterEdge,
) -> bool {
    if !draw {
        *was_on = false;
        return false;
    }
    if demand == RasterEdge::Capture {
        *last_paint = Some(now);
        *was_on = true;
        return true;
    }
    let rising = !*was_on;
    *was_on = true;
    let due = match *last_paint {
        Some(last) => rising || now.duration_since(last) >= WATCH_PAINT_MS,
        None => true,
    };
    if due {
        *last_paint = Some(now);
    }
    due
}

/// A GPU nav overlay is retained outside the ordinary scene. Clearing its
/// input needs one normal head paint so the clean scene replaces the old
/// composite; CPU rendering keeps its existing cadence. `refresh_owed` is
/// true when the GPU nav debug paint was removed this frame with draw on and
/// no backend flip.
pub(crate) fn nav_overlay_refresh_due(
    refresh_owed: bool,
    backend_kind: Option<BackendKind>,
) -> bool {
    refresh_owed && backend_kind == Some(BackendKind::Gpu)
}
