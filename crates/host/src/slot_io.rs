mod frame;
mod frame_probe;
mod input;
#[cfg(feature = "journal-paint-proof")]
mod journal;
#[cfg(feature = "journal-paint-proof")]
mod journal_proof;
mod script_mouse;
mod wake;

use std::time::Duration;

pub use frame::{FrameBuf, FrameStamp, PresentedFrame};
pub use input::{map_image_to_applet, InputEv, KeyOwner, ManualMoveIntent, MouseOwner, SlotInput};
#[cfg(feature = "journal-paint-proof")]
pub use journal::{JournalPaintStamp, JournalProofFrame};
#[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
pub use wake::SlotWakeSnapshot;
pub use wake::{wake_channel, SlotPark, SlotWake};

pub(crate) use frame::FramePaintStatus;

/// OS socket handle used by the idle park (`poll` / `WSAPoll`).
#[cfg(unix)]
pub(crate) use std::os::unix::io::RawFd as WaitHandle;
#[cfg(windows)]
pub(crate) use std::os::windows::io::RawSocket as WaitHandle;

/// Maximum handles one wait/park may observe (control + client socket).
/// Fixed so wait/park stay stack-only — no heap per idle park.
pub(crate) const MAX_WAIT_HANDLES: usize = 2;

/// Wait until any of `handles` is readable (data, hangup, or error), or
/// `timeout` elapses. Only the first `handles.len()` entries of the returned
/// stack array are meaningful. Empty `handles` is a pure sleep (all false).
///
/// Stack-only: fixed `[pollfd|WSAPOLLFD; MAX_WAIT_HANDLES]` + `[bool; N]`.
/// Unix: `poll(2)`. Windows: `WSAPoll` on pointer-width `SOCKET` values —
/// never truncates to 32-bit fds and never busy-spins.
pub(crate) fn wait_readable(handles: &[WaitHandle], timeout: Duration) -> [bool; MAX_WAIT_HANDLES] {
    debug_assert!(
        handles.len() <= MAX_WAIT_HANDLES,
        "wait_readable supports at most {MAX_WAIT_HANDLES} handles"
    );
    let n = handles.len().min(MAX_WAIT_HANDLES);
    let mut out = [false; MAX_WAIT_HANDLES];
    if n == 0 {
        std::thread::sleep(timeout);
        return out;
    }
    let ms = i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX);
    #[cfg(unix)]
    poll_unix(handles, n, ms, &mut out);
    #[cfg(windows)]
    poll_windows(handles, n, ms, &mut out);
    out
}

#[cfg(unix)]
fn poll_unix(handles: &[WaitHandle], n: usize, ms: i32, out: &mut [bool; MAX_WAIT_HANDLES]) {
    let mut fds = [libc::pollfd {
        fd: -1,
        events: 0,
        revents: 0,
    }; MAX_WAIT_HANDLES];
    for i in 0..n {
        fds[i] = libc::pollfd {
            fd: handles[i],
            events: libc::POLLIN,
            revents: 0,
        };
    }
    #[expect(
        unused_doc_comments,
        reason = "SAFETY comment for kiss-ai compatibility"
    )]
    /// SAFETY: `fds` is a live stack array whose first `n` entries are
    /// initialized `pollfd`s (`n <= MAX_WAIT_HANDLES`); `poll` only writes
    /// `revents` within that range.
    let rc = unsafe { libc::poll(fds.as_mut_ptr(), n as libc::nfds_t, ms) };
    if rc > 0 {
        let mask = libc::POLLIN | libc::POLLHUP | libc::POLLERR | libc::POLLNVAL;
        for i in 0..n {
            out[i] = fds[i].revents & mask != 0;
        }
    }
}

#[cfg(windows)]
fn poll_windows(handles: &[WaitHandle], n: usize, ms: i32, out: &mut [bool; MAX_WAIT_HANDLES]) {
    use windows_sys::Win32::Networking::WinSock::{
        WSAPoll, POLLERR, POLLHUP, POLLIN, POLLNVAL, SOCKET, WSAPOLLFD,
    };
    let mut fds = [WSAPOLLFD {
        fd: SOCKET::MAX,
        events: 0,
        revents: 0,
    }; MAX_WAIT_HANDLES];
    for i in 0..n {
        fds[i] = WSAPOLLFD {
            fd: handles[i] as SOCKET,
            events: POLLIN,
            revents: 0,
        };
    }
    #[expect(
        unused_doc_comments,
        reason = "SAFETY comment for kiss-ai compatibility"
    )]
    /// SAFETY: `fds` is a live stack array whose first `n` entries are
    /// initialized `WSAPOLLFD`s (`n <= MAX_WAIT_HANDLES`); `WSAPoll` only
    /// writes `revents` within that range.
    let rc = unsafe { WSAPoll(fds.as_mut_ptr(), n as u32, ms) };
    if rc > 0 {
        let mask = POLLIN | POLLHUP | POLLERR | POLLNVAL;
        for i in 0..n {
            out[i] = fds[i].revents & mask != 0;
        }
    }
}
