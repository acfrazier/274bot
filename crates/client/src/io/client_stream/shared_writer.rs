use std::io::Write;
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::thread;
use std::time::Duration;

use super::{lock, poll_socket, Readiness, WriterState};

const WRITE_CHUNK: usize = 1024;
const DRAIN_TIMEOUT: Duration = Duration::from_millis(5);
const WRITER_STACK_BYTES: usize = 256 * 1024;

pub(super) struct SharedWriteEntry {
    pub(super) shared: Arc<Mutex<WriterState>>,
    sock: Mutex<Option<TcpStream>>,
    closed: AtomicBool,
    registered: AtomicBool,
    timeout_armed: AtomicBool,
}

impl SharedWriteEntry {
    pub(super) fn new(shared: Arc<Mutex<WriterState>>, sock: TcpStream) -> Arc<Self> {
        Arc::new(Self {
            shared,
            sock: Mutex::new(Some(sock)),
            closed: AtomicBool::new(false),
            registered: AtomicBool::new(false),
            timeout_armed: AtomicBool::new(false),
        })
    }

    #[cfg(test)]
    pub(super) fn is_registered(&self) -> bool {
        self.registered.load(Ordering::Acquire)
    }

    fn has_pending(&self) -> bool {
        if self.closed.load(Ordering::Acquire) {
            return false;
        }
        let st = lock(&self.shared);
        !st.dummy && st.writer && !st.buf.is_empty()
    }

    fn close_sync(&self) {
        self.closed.store(true, Ordering::Release);
        {
            let mut st = lock(&self.shared);
            st.dummy = true;
            st.writer = false;
            st.buf.clear();
        }
        let _ = lock(&self.sock).take();
    }
}

struct SharedTcpWriter {
    entries: Mutex<Vec<Arc<SharedWriteEntry>>>,
    wake: Condvar,
}

static SHARED_WRITER: LazyLock<Arc<SharedTcpWriter>> = LazyLock::new(|| {
    let hub = Arc::new(SharedTcpWriter {
        entries: Mutex::new(Vec::new()),
        wake: Condvar::new(),
    });
    let worker = Arc::clone(&hub);
    let _ = thread::Builder::new()
        .name("client-stream-writer".into())
        .stack_size(WRITER_STACK_BYTES)
        .spawn(move || writer_main(worker));
    hub
});

pub(super) fn notify_writer(entry: &Arc<SharedWriteEntry>) {
    let hub = &*SHARED_WRITER;
    if !entry.registered.swap(true, Ordering::AcqRel) {
        lock(&hub.entries).push(Arc::clone(entry));
    }
    hub.wake.notify_one();
}

pub(super) fn close_writer(entry: &Arc<SharedWriteEntry>) {
    entry.close_sync();
    if entry.registered.load(Ordering::Acquire) {
        SHARED_WRITER.wake.notify_one();
    }
}

fn writer_main(hub: Arc<SharedTcpWriter>) {
    loop {
        let pending = wait_pending(&hub);
        drain_pending(&pending);
    }
}

fn wait_pending(hub: &SharedTcpWriter) -> Vec<Arc<SharedWriteEntry>> {
    let mut entries = lock(&hub.entries);
    loop {
        entries.retain(|entry| !entry.closed.load(Ordering::Acquire));
        let pending: Vec<Arc<SharedWriteEntry>> = entries
            .iter()
            .filter(|entry| entry.has_pending())
            .cloned()
            .collect();
        if !pending.is_empty() {
            return pending;
        }
        entries = hub
            .wake
            .wait(entries)
            .expect("shared client stream writer lock poisoned");
    }
}

fn drain_pending(pending: &[Arc<SharedWriteEntry>]) {
    let mut any_progress = false;
    for entry in pending {
        if drain_one(entry) {
            any_progress = true;
        }
    }
    if !any_progress {
        thread::sleep(Duration::from_millis(1));
    }
}

fn drain_one(entry: &SharedWriteEntry) -> bool {
    let mut sock_guard = lock(&entry.sock);
    let Some(sock) = sock_guard.as_mut() else {
        return false;
    };
    if !is_writable(sock) {
        return false;
    }
    if !entry.timeout_armed.swap(true, Ordering::AcqRel) {
        let _ = sock.set_write_timeout(Some(DRAIN_TIMEOUT));
    }
    let mut chunk = [0u8; WRITE_CHUNK];
    let n = copy_chunk(&entry.shared, &mut chunk);
    if n == 0 {
        return false;
    }
    let result = sock.write(&chunk[..n]);
    apply_write_result(&entry.shared, result)
}

#[cfg(unix)]
fn is_writable(sock: &TcpStream) -> bool {
    use std::os::fd::AsRawFd;
    poll_socket(sock.as_raw_fd(), Readiness::Write, Duration::ZERO)
}

#[cfg(windows)]
fn is_writable(sock: &TcpStream) -> bool {
    use std::os::windows::io::AsRawSocket;
    poll_socket(sock.as_raw_socket(), Readiness::Write, Duration::ZERO)
}

fn copy_chunk(shared: &Mutex<WriterState>, dst: &mut [u8]) -> usize {
    let st = lock(shared);
    if st.dummy || !st.writer {
        return 0;
    }
    let count = st.buf.len().min(dst.len());
    for (slot, byte) in dst.iter_mut().zip(st.buf.iter().copied()).take(count) {
        *slot = byte;
    }
    count
}

fn apply_write_result(shared: &Mutex<WriterState>, result: std::io::Result<usize>) -> bool {
    let mut st = lock(shared);
    match result {
        Ok(0) => {
            st.ioerror = true;
            st.buf.clear();
            true
        }
        Ok(wrote) => {
            let drain = wrote.min(st.buf.len());
            st.buf.drain(..drain);
            true
        }
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::Interrupted
                    | std::io::ErrorKind::WouldBlock
                    | std::io::ErrorKind::TimedOut
            ) =>
        {
            false
        }
        Err(_) => {
            st.ioerror = true;
            st.buf.clear();
            true
        }
    }
}
