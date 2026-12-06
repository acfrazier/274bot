//! The bounded stderr queue: reservations, the detached writer thread, and the
//! drain, exit and abort surface built on them.
//!
//! Split from `hostlog` so the queue machinery stays apart from the routing
//! facade; the two formatting passes live in `hostlog_stderr_format`.

use super::hostlog_stderr_format::{format_entry, measure_entry};
use crate::hostlog::{Category, Level, LINE_BYTES};
use parking_lot::Mutex;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, LazyLock};
use std::thread;
use std::time::Duration;

/// Maximum number of stderr lines reserved, queued or being written.
pub const STDERR_QUEUE_LINES: usize = 256;
/// Maximum bytes in one stderr line, excluding its newline.
pub const STDERR_LINE_BYTES: usize = 1_024;
/// Most lines one log entry may become. A longer entry is refused whole and
/// counted, never cut.
pub const STDERR_ENTRY_LINES: usize = 16;
/// Largest queue storage in bytes: every reserved line is at most
/// [`STDERR_LINE_BYTES`] of text plus the newline that joins it to the next
/// line of its entry. Every byte of an entry is allocated only after its lines
/// are reserved, and the allocation never exceeds them, so this bound holds
/// for entries that are split, refused, or being formatted.
pub const STDERR_QUEUE_BYTES: usize = STDERR_QUEUE_LINES * (STDERR_LINE_BYTES + 1);
/// Width of the `[i/n] ` marker that numbers the lines of a split entry
/// (`[16/16] ` at most), and of the newline before the line.
pub(crate) const STDERR_MARKER_BYTES: usize = 8;
/// Bytes of an entry that one numbered line carries.
pub(crate) const STDERR_PIECE_BYTES: usize = STDERR_LINE_BYTES - STDERR_MARKER_BYTES;
/// How long process shutdown waits for the writer to drain accepted entries.
const STDERR_SHUTDOWN_WAIT: Duration = Duration::from_millis(250);
/// A numbered, packed log line (at most [`LINE_BYTES`]) plus its `[tag slot] `
/// head always fits one stderr line, so a packed line is never split.
const _: () = assert!(LINE_BYTES * 2 <= STDERR_LINE_BYTES);

/// One log entry ready for the writer: one stderr line, or up to
/// [`STDERR_ENTRY_LINES`] numbered lines joined by `\n`. The writer delivers
/// or drops it as a whole, so the lines of one entry stay together.
pub(crate) struct Entry {
    pub(crate) text: String,
    pub(crate) lines: usize,
}

/// What a text needs, from a pass that allocates nothing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Plan {
    /// Bytes of the text.
    pub(crate) len: usize,
    /// Lines the text becomes.
    pub(crate) lines: usize,
}

const LINES_BITS: u32 = 24;
const LINES_MASK: u64 = (1 << LINES_BITS) - 1;
const PENDING_ONE: u64 = 1 << LINES_BITS;
const PENDING_MASK: u64 = LINES_MASK;
/// Admission is closed: no entry may be reserved any more.
const CLOSED: u64 = 1 << 63;

/// Why a reservation was refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Refusal {
    /// Admission was closed by [`Counters::close_admission`].
    Closed,
    /// The queue cannot hold all the lines.
    Full,
}

/// The shared counters of one stderr queue.
///
/// Lines in use, entries pending and the closed flag live in one atomic word,
/// so each reservation, release and close is a single linearizable operation:
/// a snapshot of `pending` taken by [`Counters::close_admission`] is exactly the
/// set of entries reserved before the close, and every later reservation is
/// refused.
pub(crate) struct Counters {
    /// The line cap: [`STDERR_QUEUE_LINES`] in the product.
    cap: usize,
    /// Bits 0..24: lines reserved, queued or being written (never above the
    /// cap, so storage never exceeds [`STDERR_QUEUE_BYTES`]). Bits 24..48:
    /// entries reserved, queued or being written. Bit 63: admission closed.
    state: AtomicU64,
    /// Entries refused, failed, or given up at exit.
    pub(crate) dropped: AtomicU64,
}

impl Counters {
    fn new(cap: usize) -> Self {
        assert!(
            (cap as u64) <= LINES_MASK,
            "the line count must fit its field"
        );
        Self {
            cap,
            state: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
        }
    }

    /// Reserve `lines` for one new entry: all the lines and the entry, or
    /// nothing. Refused when admission is closed or the queue cannot hold them.
    fn reserve(&self, lines: usize) -> Result<(), Refusal> {
        let cap = self.cap as u64;
        let add = lines as u64 + PENDING_ONE;
        self.state
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |state| {
                if state & CLOSED != 0 || (state & LINES_MASK) + lines as u64 > cap {
                    None
                } else {
                    Some(state + add)
                }
            })
            .map(|_| ())
            .map_err(|state| {
                if state & CLOSED != 0 {
                    Refusal::Closed
                } else {
                    Refusal::Full
                }
            })
    }

    /// Release `lines` and the entry that held them.
    fn release(&self, lines: usize) {
        self.state
            .fetch_sub(lines as u64 + PENDING_ONE, Ordering::AcqRel);
    }

    /// Close admission and return the entries pending at that instant. Every
    /// reservation after this is refused.
    fn close_admission(&self) -> u64 {
        let before = self.state.fetch_or(CLOSED, Ordering::AcqRel);
        (before >> LINES_BITS) & PENDING_MASK
    }

    /// The writer is done with `entry`: count it when the write failed, free
    /// its buffer, and only then release its lines. A producer that reserves
    /// the released lines therefore never allocates while the old buffer is
    /// alive, and storage stays within [`STDERR_QUEUE_BYTES`].
    fn finish(&self, entry: Entry, write_failed: bool) {
        self.finish_then(entry, write_failed, || {});
    }

    /// [`Counters::finish`], then `after_release` runs: the point at which a
    /// producer on another thread may reserve the released lines. A test runs
    /// that producer here to check that the buffer is already freed.
    fn finish_then(&self, entry: Entry, write_failed: bool, after_release: impl FnOnce()) {
        if write_failed {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
        let lines = entry.lines;
        drop(entry);
        self.release(lines);
        after_release();
    }
}

/// The lines one producer holds for an entry. Dropping an uncommitted
/// reservation releases them.
struct Reservation<'a> {
    counters: &'a Counters,
    lines: usize,
    committed: bool,
}

impl Reservation<'_> {
    fn commit(mut self) {
        self.committed = true;
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        if !self.committed {
            self.counters.release(self.lines);
        }
    }
}

/// The detached writer thread, and the signal that it has ended.
struct Worker {
    handle: thread::JoinHandle<()>,
    /// Disconnects when the thread ends.
    ended: Receiver<()>,
}

/// Process-owned, bounded stderr output. Producers do not wait for queue
/// space, for the sender lock or for the sink; a refused entry is counted.
pub(crate) struct StderrOutput {
    tx: Mutex<Option<SyncSender<Entry>>>,
    pub(crate) counters: Arc<Counters>,
    worker: Mutex<Option<Worker>>,
}

impl StderrOutput {
    pub(crate) fn channel() -> (Self, Receiver<Entry>) {
        let (tx, rx) = mpsc::sync_channel(STDERR_QUEUE_LINES);
        (
            Self {
                tx: Mutex::new(Some(tx)),
                counters: Arc::new(Counters::new(STDERR_QUEUE_LINES)),
                worker: Mutex::new(None),
            },
            rx,
        )
    }

    fn start() -> Self {
        Self::start_with(|rx, counters| run_process_stderr_writer(rx, counters, no_wait))
    }

    /// An output whose detached writer thread runs `run`. A thread that
    /// cannot start leaves the queue closed, so every entry is counted.
    fn start_with(run: impl FnOnce(Receiver<Entry>, Arc<Counters>) + Send + 'static) -> Self {
        let (output, rx) = Self::channel();
        let counters = Arc::clone(&output.counters);
        let (ended_tx, ended) = mpsc::sync_channel::<()>(0);
        match thread::Builder::new()
            .name("host-log".into())
            .spawn(move || {
                run(rx, counters);
                drop(ended_tx);
            }) {
            Ok(handle) => {
                *output.worker.lock() = Some(Worker { handle, ended });
                output
            }
            Err(_) => {
                output.tx.lock().take();
                output
            }
        }
    }

    /// A sender for one entry, or `None` when the sender lock is busy or the
    /// queue is closed.
    fn sender(&self) -> Option<SyncSender<Entry>> {
        self.tx.try_lock().and_then(|tx| tx.as_ref().cloned())
    }

    /// Reserve `lines` for one entry, or `None` when admission is closed or
    /// the queue cannot hold them all. No allocation happens before this
    /// succeeds.
    fn reserve(&self, lines: usize) -> Option<Reservation<'_>> {
        self.counters.reserve(lines).ok()?;
        Some(Reservation {
            counters: &self.counters,
            lines,
            committed: false,
        })
    }

    pub(crate) fn enqueue(&self, line: fmt::Arguments<'_>) {
        let mut steps = Enqueue::new(self);
        while steps.step(line) {}
    }

    fn note_drop(&self) {
        self.counters.dropped.fetch_add(1, Ordering::Relaxed);
    }

    /// Count a refused entry and end its sequence.
    fn refused<'a>(&self) -> EnqueuePhase<'a> {
        self.note_drop();
        EnqueuePhase::Done
    }

    /// Close the queue: no new entry is accepted, and the writer ends once it
    /// has taken what was accepted.
    fn close(&self) {
        self.tx.lock().take();
    }

    /// Give up on the writer: close admission and count every entry pending at
    /// that instant as dropped. A producer that reserves later is refused and
    /// counts itself, so no entry is accepted and lost uncounted. Returns the
    /// entries given up.
    fn give_up(&self) -> u64 {
        let lost = self.counters.close_admission();
        self.counters.dropped.fetch_add(lost, Ordering::Relaxed);
        lost
    }

    /// Close the queue and wait up to `wait` for the writer to drain it.
    /// Returns the entries given up: with a stalled sink the writer cannot
    /// finish, so the wait ends and every entry still pending is counted as
    /// dropped. Never waits for the sink beyond `wait`.
    fn shutdown(&self, wait: Duration) -> u64 {
        self.close();
        let Some(worker) = self.worker.lock().take() else {
            return 0;
        };
        match worker.ended.recv_timeout(wait) {
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = worker.handle.join();
                0
            }
            Ok(()) | Err(mpsc::RecvTimeoutError::Timeout) => self.give_up(),
        }
    }

    pub(crate) fn dropped(&self) -> u64 {
        self.counters.dropped.load(Ordering::Relaxed)
    }
}

/// Where one entry is on its way into the queue. Each step is one atomic
/// operation of the producer or a pass without shared state.
enum EnqueuePhase<'a> {
    /// Nothing held.
    Start,
    /// A sender clone is held.
    Cloned(SyncSender<Entry>),
    /// The entry's size is known (no allocation, no shared state).
    Measured(SyncSender<Entry>, Plan),
    /// All the entry's lines are reserved in one atomic operation.
    Reserved(SyncSender<Entry>, Reservation<'a>, Plan),
    /// The entry is formatted into storage that its lines cover.
    Held(SyncSender<Entry>, Reservation<'a>, Entry),
    Done,
}

/// The producer side of the queue as explicit steps. [`StderrOutput::enqueue`]
/// runs them to the end. No step waits: a refusal drops the entry,
/// counts it, and ends the sequence.
struct Enqueue<'a> {
    output: &'a StderrOutput,
    phase: EnqueuePhase<'a>,
}

impl<'a> Enqueue<'a> {
    fn new(output: &'a StderrOutput) -> Self {
        Self {
            output,
            phase: EnqueuePhase::Start,
        }
    }

    /// Run one step; `line` is the entry, read by the `Cloned` and `Reserved`
    /// steps. Returns false once the entry is finished.
    fn step(&mut self, line: fmt::Arguments<'_>) -> bool {
        let output = self.output;
        self.phase = match std::mem::replace(&mut self.phase, EnqueuePhase::Done) {
            EnqueuePhase::Start => match output.sender() {
                Some(tx) => EnqueuePhase::Cloned(tx),
                None => output.refused(),
            },
            EnqueuePhase::Done => EnqueuePhase::Done,
            phase => step_from(phase, line, output),
        };
        !matches!(self.phase, EnqueuePhase::Done)
    }
}

static STDERR_OUTPUT: LazyLock<StderrOutput> = LazyLock::new(StderrOutput::start);

pub(crate) fn stderr_output() -> &'static StderrOutput {
    &STDERR_OUTPUT
}

/// Start the process-owned stderr writer before slot workers start.
///
/// The writer is also started lazily if a host logs before process bootstrap.
pub fn start_stderr_writer() {
    let _ = stderr_output();
}

/// Close the stderr queue at process exit and wait a short, fixed time for the
/// writer to write what it accepted. A sink that does not finish in that time
/// (a pipe nobody reads) is abandoned: the entries still pending are counted
/// in [`stderr_dropped`] and returned. A working sink returns 0.
pub fn shutdown_stderr_writer() -> u64 {
    LazyLock::get(&STDERR_OUTPUT).map_or(0, |output| output.shutdown(STDERR_SHUTDOWN_WAIT))
}

/// Starts the stderr writer now and drains it when dropped, so a binary
/// cannot forget to: hold it for the whole of `main` (`let _drain =
/// api::hostlog::stderr_drain();`). Every return path of `main`, and a panic
/// that unwinds, runs the drop; `std::process::exit` does not, so drop the
/// guard before calling it. The wait is the bounded one of
/// [`shutdown_stderr_writer`]; entries given up are counted in
/// [`stderr_dropped`] and noted in the structured log.
#[must_use = "the stderr writer drains when this guard is dropped; bind it to a variable"]
pub struct StderrDrain(());

/// Start the stderr writer and return the guard that drains it on drop.
pub fn stderr_drain() -> StderrDrain {
    start_stderr_writer();
    StderrDrain(())
}

impl Drop for StderrDrain {
    fn drop(&mut self) {
        drain_stderr();
    }
}

/// The bounded drain of [`StderrDrain`]; idempotent.
pub(crate) fn drain_stderr() {
    let lost = shutdown_stderr_writer();
    if lost > 0 {
        crate::host_log!(
            Category::Lifecycle,
            Level::Warn,
            "stderr: {lost} log entries were still pending at exit and are counted as dropped"
        );
    }
}

/// Number of log entries dropped because the sender lock was busy, the queue
/// was full or closed, the entry was longer than [`STDERR_ENTRY_LINES`] lines,
/// the writer could not start, a stderr write failed, or the process exited
/// before the writer finished. An entry that needs several lines counts once.
pub fn stderr_dropped() -> u64 {
    LazyLock::get(&STDERR_OUTPUT).map_or(0, StderrOutput::dropped)
}

fn run_stderr_writer(
    rx: Receiver<Entry>,
    counters: Arc<Counters>,
    mut on_wait: impl FnMut(),
    mut write: impl FnMut(&str) -> std::io::Result<()>,
) {
    loop {
        on_wait();
        let Ok(entry) = rx.recv() else {
            break;
        };
        write_entry(entry, &counters, &mut write);
    }
}

/// Write one entry, then free it and release its lines (in that order).
fn write_entry(
    entry: Entry,
    counters: &Counters,
    write: &mut impl FnMut(&str) -> std::io::Result<()>,
) {
    let failed = write(&entry.text).is_err();
    counters.finish(entry, failed);
}

fn run_process_stderr_writer(rx: Receiver<Entry>, counters: Arc<Counters>, on_wait: impl FnMut()) {
    let stderr = std::io::stderr();
    run_stderr_writer(rx, counters, on_wait, |text| {
        let mut stderr = stderr.lock();
        write_line(&mut stderr, text)
    });
}

/// Enqueue one bounded stderr line. Only the worker performs I/O.
pub(crate) fn write_stderr(line: fmt::Arguments<'_>) {
    stderr_output().enqueue(line);
}

fn write_line(out: &mut impl std::io::Write, line: &str) -> std::io::Result<()> {
    writeln!(out, "{line}")
}

/// The steps after the sender is held: measure, reserve, format, then hand
/// the entry to the queue or count it as dropped.
fn step_from<'a>(
    phase: EnqueuePhase<'a>,
    line: fmt::Arguments<'_>,
    output: &'a StderrOutput,
) -> EnqueuePhase<'a> {
    match phase {
        EnqueuePhase::Cloned(tx) => step_measured(tx, line, output),
        EnqueuePhase::Measured(tx, plan) => step_reserved(tx, plan, output),
        EnqueuePhase::Reserved(tx, reservation, plan) => {
            step_held(tx, reservation, plan, line, output)
        }
        EnqueuePhase::Held(tx, reservation, entry) => step_sent(tx, reservation, entry, output),
        EnqueuePhase::Start | EnqueuePhase::Done => EnqueuePhase::Done,
    }
}

/// The counting pass: an entry that needs too many lines is refused.
fn step_measured<'a>(
    tx: SyncSender<Entry>,
    line: fmt::Arguments<'_>,
    output: &StderrOutput,
) -> EnqueuePhase<'a> {
    match measure_entry(line) {
        Some(plan) => EnqueuePhase::Measured(tx, plan),
        None => output.refused(),
    }
}

/// The atomic reservation of the entry's lines.
fn step_reserved<'a>(
    tx: SyncSender<Entry>,
    plan: Plan,
    output: &'a StderrOutput,
) -> EnqueuePhase<'a> {
    match output.reserve(plan.lines) {
        Some(reservation) => EnqueuePhase::Reserved(tx, reservation, plan),
        None => output.refused(),
    }
}

/// The writing pass into storage the reservation covers.
fn step_held<'a>(
    tx: SyncSender<Entry>,
    reservation: Reservation<'a>,
    plan: Plan,
    line: fmt::Arguments<'_>,
    output: &StderrOutput,
) -> EnqueuePhase<'a> {
    match format_entry(line, plan) {
        Some(entry) => EnqueuePhase::Held(tx, reservation, entry),
        None => output.refused(),
    }
}

/// Hand the entry to the queue, or count it as dropped when the queue is
/// full or closed.
fn step_sent<'a>(
    tx: SyncSender<Entry>,
    reservation: Reservation<'a>,
    entry: Entry,
    output: &StderrOutput,
) -> EnqueuePhase<'a> {
    if tx.try_send(entry).is_ok() {
        reservation.commit();
    } else {
        output.note_drop();
    }
    EnqueuePhase::Done
}

/// The process writer's default no-op wait callback.
fn no_wait() {}
