//! The warm V8 isolate that the validation coordinator checks cards on.
//!
//! A refresh checks its cards back to back. Each check used to start an
//! isolate thread, wire it, and retire it again. A [`Shard`] is one worker
//! thread that owns one [`SharedV8Pool`]: a card is a context on that isolate,
//! opened for the check and dropped after it, so the compiled shim modules
//! exist once instead of once per card.
//!
//! # A card's verdict depends on that card alone
//!
//! - V8 state is per context (`pool.rs`): globals, builtins, modules,
//!   microtasks and the native state in context slots.
//! - Native bot state that lives in thread-locals is reset after every check
//!   ([`reset_thread_state`]), whether the card loaded or not. A check runs the
//!   wiring and the startup evals only, never a tick, so what it can leave is
//!   what the wiring and a module's top level can reach.
//!
//! # Fault boundary
//!
//! | what the card does | what the check reports | the shard |
//! |---|---|---|
//! | throws, rejects, fails to link | the error, as an isolate reported it | kept |
//! | runs past [`VALIDATION_TIMEOUT`] | `isolate init: timed out waiting on channel` | replaced |
//! | reaches the heap limit | `load: Heap exhausted` | replaced |
//! | panics the worker | `isolate init: channel is empty and sending half is closed` | replaced |
//! | blocks the worker past the join grace | the timeout above | abandoned; checks are refused until its thread ends |
//!
//! The heap limit is the isolate's, not the context's, so a card that trips it
//! ends the isolate. A runaway card is cut through the pool's fence
//! ([`Interrupt`]) and the isolate is replaced too: nothing keeps a cut
//! isolate warm.
//!
//! A shard that holds no card rests after [`WARM_IDLE`]: its isolate is
//! disposed and no V8 memory stays resident between refreshes.

use super::{
    IsolateLoad, LoadIsolateError, ISOLATE_STACK, JOIN_TIMEOUT, MAX_HEAP, VALIDATION_TIMEOUT,
};
use crate::runtime::pool::{ContextId, Interrupt, SharedV8Pool};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How long a shard with no card to check keeps its isolate.
pub(super) const WARM_IDLE: Duration = Duration::from_secs(3);
/// Live-and-garbage heap above which the shard collects after a check. A
/// finished card's context is garbage of about 0.8 MiB until a collection
/// runs, and V8 runs one only near its limit: waiting for it would leave a
/// validation pass with a heap of tens of MiB resident. A collection also
/// drops the compiled shim code, so it runs once per few cards, not after each.
/// 2 MiB keeps the pass's peak resident set level with an isolate per card; 4 MiB
/// ran 8% faster and held 3 MiB more.
const COLLECT_ABOVE: usize = 2 * 1024 * 1024;
/// Heap still in use after that collection above which the shard is replaced:
/// something outlived its card.
const REPLACE_ABOVE: usize = 8 * 1024 * 1024;
/// How often a cut that has not landed yet is issued again.
const CUT_RETRY: Duration = Duration::from_millis(20);
/// The refusal while an abandoned shard's thread still runs.
pub(super) const STILL_RETIRING: &str = "validation isolate is still retiring";

enum Reply {
    /// The card's context exists: the call a cut is aimed at.
    Opened(ContextId),
    Done(Verdict),
}

struct Verdict {
    result: Result<(), String>,
    /// The isolate cannot take another card.
    replace: bool,
}

struct Shard {
    requests: Sender<IsolateLoad>,
    replies: Receiver<Reply>,
    interrupt: Interrupt,
    thread: JoinHandle<()>,
}

/// What a check leaves of its shard.
enum Fate {
    Keep(Shard),
    Replace,
    /// The worker did not answer within the grace: its thread is still running.
    Abandon(JoinHandle<()>),
}

/// The coordinator's checking seat: at most one warm shard, and the thread of
/// at most one abandoned one.
#[derive(Default)]
pub(super) struct Seat {
    warm: Option<Shard>,
    abandoned: Option<JoinHandle<()>>,
}

impl Seat {
    pub(super) fn is_warm(&self) -> bool {
        self.warm.is_some()
    }

    /// Dispose the warm isolate. The worker leaves its loop when the request
    /// channel closes.
    pub(super) fn rest(&mut self) {
        self.warm = None;
    }

    /// Whether an abandoned worker is still running.
    fn retiring(&mut self) -> bool {
        match &self.abandoned {
            Some(thread) if !thread.is_finished() => true,
            Some(_) => {
                self.abandoned = None;
                false
            }
            None => false,
        }
    }

    /// Check one card. The verdict is the error text a failed check reports.
    pub(super) fn check(&mut self, load: IsolateLoad) -> Result<(), String> {
        if self.retiring() {
            return Err(STILL_RETIRING.into());
        }
        let shard = match self.warm.take() {
            Some(shard) => shard,
            None => Shard::start()?,
        };
        let (fate, result) = shard.check(load);
        match fate {
            Fate::Keep(shard) => self.warm = Some(shard),
            Fate::Replace => {}
            Fate::Abandon(thread) => self.abandoned = Some(thread),
        }
        result
    }
}

impl Shard {
    fn start() -> Result<Self, String> {
        let (requests, request_rx) = mpsc::channel();
        let (reply_tx, replies) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("js-validation-isolate".into())
            .stack_size(ISOLATE_STACK)
            .spawn(move || serve(&request_rx, &reply_tx, &ready_tx))
            .map_err(|error| LoadIsolateError::ThreadSpawn(error).to_string())?;
        match ready_rx.recv_timeout(JOIN_TIMEOUT) {
            Ok(Ok(interrupt)) => Ok(Self {
                requests,
                replies,
                interrupt,
                thread,
            }),
            Ok(Err(error)) => Err(format!("js engine init: {error}")),
            Err(error) => Err(format!("isolate init: {error}")),
        }
    }

    fn check(self, load: IsolateLoad) -> (Fate, Result<(), String>) {
        let started = Instant::now();
        if self.requests.send(load).is_err() {
            return (Fate::Replace, Err(worker_lost()));
        }
        let deadline = started + VALIDATION_TIMEOUT;
        let mut opened = None;
        loop {
            match self
                .replies
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(Reply::Opened(id)) => opened = Some(id),
                Ok(Reply::Done(verdict)) => {
                    let fate = if verdict.replace {
                        Fate::Replace
                    } else {
                        Fate::Keep(self)
                    };
                    return (fate, verdict.result);
                }
                Err(RecvTimeoutError::Timeout) => return self.cut(opened),
                Err(RecvTimeoutError::Disconnected) => {
                    return (Fate::Replace, Err(worker_lost()));
                }
            }
        }
    }

    /// The deadline passed with the card still running: cut it, and give the
    /// worker the join grace to answer before its thread is given up.
    fn cut(self, mut opened: Option<ContextId>) -> (Fate, Result<(), String>) {
        let timed_out = Err(format!("isolate init: {}", RecvTimeoutError::Timeout));
        let grace = Instant::now() + JOIN_TIMEOUT + Duration::from_millis(250);
        loop {
            if let Some(id) = opened {
                self.interrupt.terminate(id);
            }
            let wait = grace
                .saturating_duration_since(Instant::now())
                .min(CUT_RETRY);
            match self.replies.recv_timeout(wait) {
                Ok(Reply::Opened(id)) => opened = Some(id),
                Ok(Reply::Done(_)) | Err(RecvTimeoutError::Disconnected) => {
                    return (Fate::Replace, timed_out);
                }
                Err(RecvTimeoutError::Timeout) if Instant::now() < grace => {}
                Err(RecvTimeoutError::Timeout) => {
                    return (Fate::Abandon(self.thread), timed_out);
                }
            }
        }
    }
}

fn worker_lost() -> String {
    format!("isolate init: {}", RecvTimeoutError::Disconnected)
}

/// The worker thread: one pool, one card at a time.
fn serve(
    requests: &Receiver<IsolateLoad>,
    replies: &Sender<Reply>,
    ready: &Sender<Result<Interrupt, String>>,
) {
    let pool = match SharedV8Pool::new(Some(MAX_HEAP)) {
        Ok(pool) => pool,
        Err(error) => {
            let _ = ready.send(Err(error.to_string()));
            return;
        }
    };
    if ready.send(Ok(pool.interrupt())).is_err() {
        return;
    }
    for load in requests {
        let verdict = check_card(&pool, load, replies);
        let replace = verdict.replace;
        if replies.send(Reply::Done(verdict)).is_err() || replace {
            break;
        }
    }
    reset_thread_state();
}

/// One card on its own context of the pool.
fn check_card(pool: &SharedV8Pool, load: IsolateLoad, replies: &Sender<Reply>) -> Verdict {
    let mut slot = match pool.open() {
        Ok(slot) => slot,
        Err(error) => {
            return Verdict {
                result: Err(format!("js engine init: {error}")),
                replace: true,
            };
        }
    };
    let _ = replies.send(Reply::Opened(slot.id()));
    let wired = slot.wire_card(load);
    reset_thread_state();
    drop(slot);
    let heap_exhausted = wired.as_ref().is_err_and(|failure| failure.heap_exhausted);
    let result = wired.map_err(|failure| failure.message);
    Verdict {
        result,
        replace: heap_exhausted || !settle_heap(pool),
    }
}

/// Reclaim the finished card's heap when it is large. `false` when the pool
/// still holds more than [`REPLACE_ABOVE`] afterwards.
fn settle_heap(pool: &SharedV8Pool) -> bool {
    let mut used = pool.heap().used_heap_size;
    if used > COLLECT_ABOVE {
        used = pool.collect().used_heap_size;
    }
    used <= REPLACE_ABOVE
}

/// Resets the native bot state the wiring and a module's top level can leave
/// on this thread, so the next card starts as on a fresh thread. The same
/// state a script stop and a session reset clear (`thread/loop_run.rs`,
/// `MachinesStop`), without the parts that belong to a context: those go with
/// the dropped slot.
fn reset_thread_state() {
    crate::runtime::bindings::event_callbacks::clear_all();
    crate::compat::quest_journal::on_stop();
    crate::compat::quest_journal::on_reset();
    crate::machine::on_stop();
    crate::machine::on_reset();
    script::hunt::on_stop();
    script::hunt::fight::on_reset();
    script::hunt::lair::on_reset();
    script::hunt::leave::on_reset();
    script::hunt::key::on_reset();
    script::hunt::cell::on_reset();
    script::hunt::bank::on_reset();
    script::clue::on_reset();
    script::economy::duel::on_reset();
    crate::compat::cake_stall::on_reset();
    crate::compat::death_recovery::on_reset();
    crate::scene::observed::on_reset();
    crate::scene::walk_wait::on_reset();
    crate::scene::inspect_wait::on_reset();
    crate::scene::event_signal::clear();
    crate::scene::attack_clock::reset();
    crate::materialize::reach_query::on_reset();
    crate::materialize::paint_chrome::reset();
    crate::materialize::paint_jive::reset();
}
