use super::lease::CompatJournalLease;
use super::ACQUIRE_TIMEOUT_MS;
use crate::scene::observed;
use crate::scene::scene_query;
use api::identity::RequestId;
use script::hunt::InstantTaskClock;
use serde_json::{json, Value};
use std::cell::RefCell;

use crate::scene::observed::QuestTab;

thread_local! {
    pub(super) static RUNTIME: RefCell<JournalRuntime> = const { RefCell::new(JournalRuntime::new()) };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    /// No token: a refused call leaves this in place.
    Idle,
    /// Begin admitted the token; the machine has not emitted its click yet.
    Ready,
    /// The click was returned; the paired post has not acquired yet.
    AwaitingAcquire,
    /// The pair this token opened: root, texts and its sequence are stored.
    Acquired,
    /// One `close-modal` was returned; the closed pair has not landed yet.
    Closing,
}

pub(super) struct JournalRuntime {
    clock: InstantTaskClock,
    pub(super) token: u64,
    pub(super) phase: Phase,
    /// A–Z folded name of the live token (the wrapper's selection key).
    name: String,
    component_id: i32,
    pub(super) generation: u64,
    root: i32,
    texts: Vec<String>,
    sequence: u64,
    compat_lease: Option<std::sync::Arc<CompatJournalLease>>,
}

impl JournalRuntime {
    const fn new() -> Self {
        Self {
            clock: InstantTaskClock::new(),
            token: 0,
            phase: Phase::Idle,
            name: String::new(),
            component_id: 0,
            generation: 0,
            root: -1,
            texts: Vec::new(),
            sequence: 0,
            compat_lease: None,
        }
    }

    fn bind_compat(&mut self, lease: std::sync::Arc<CompatJournalLease>) {
        self.abort();
        self.compat_lease = Some(lease);
    }

    fn current_generation(&self, requested: u64) -> u64 {
        self.compat_lease
            .as_ref()
            .map_or(requested, |lease| lease.generation())
    }

    fn arm_compat(&self) {
        if let Some(lease) = &self.compat_lease {
            lease.acquire(self.token, self.generation, std::time::Instant::now());
        }
    }

    fn clear_compat(&self) {
        if let Some(lease) = &self.compat_lease {
            lease.clear(self.token, self.generation);
        }
    }

    fn revoke_compat(&self) {
        if let Some(lease) = &self.compat_lease {
            lease.revoke();
        }
    }

    /// The read's hold is live: its own bound has not passed.
    fn compat_hold_live(&self) -> bool {
        self.compat_lease.as_ref().is_none_or(|lease| {
            lease
                .wait(self.generation, std::time::Instant::now())
                .is_some()
        })
    }

    /// The click of a read in `Ready`. A frozen read sends no verb. Otherwise
    /// the hold takes a fresh bound from the click, so no click goes out
    /// without a live hold, also after a pause that outlasted the hold from
    /// the begin. The paint-hide cap does not move.
    pub(super) fn click(&mut self) -> Result<Option<i32>, Value> {
        if self.frozen() {
            return Ok(None);
        }
        let held = self.compat_lease.as_ref().is_none_or(|lease| {
            lease.renew_hold(self.token, self.generation, std::time::Instant::now())
        });
        if !held {
            return Err(self.aborted("modal-timeout"));
        }
        self.phase = Phase::AwaitingAcquire;
        self.clock.arm(ACQUIRE_TIMEOUT_MS);
        Ok(Some(self.component_id))
    }

    /// The machine row `owner` sends this read's click or close now: the
    /// host's drain finds that verb's queued row by this identity.
    pub(super) fn note_owner(&self, owner: Option<RequestId>) {
        if let Some(lease) = &self.compat_lease {
            lease.note_owner(self.token, self.generation, owner);
        }
    }

    fn frozen(&self) -> bool {
        self.clock.frozen()
    }

    pub(super) fn abort(&mut self) {
        self.clear_compat();
        self.token = self.token.wrapping_add(1);
        self.phase = Phase::Idle;
        self.name.clear();
        self.component_id = 0;
        self.generation = 0;
        self.root = -1;
        self.texts.clear();
        self.sequence = 0;
        self.clock.deadline = None;
    }

    fn aborted(&mut self, reason: &str) -> Value {
        self.abort();
        json!({ "kind": "aborted", "token": self.token, "reason": reason })
    }

    /// A lookup refusal. Does not bump the token or drop a live journal.
    fn refuse(&self, reason: &str) -> Value {
        json!({ "kind": "aborted", "token": self.token, "reason": reason })
    }

    /// A missing or internally inconsistent pair while an observation is in
    /// flight is not a terminal. Acquisition and closing each arm their own
    /// frozen window, so a permanently unusable page eventually releases the
    /// token as `modal-timeout`.
    fn observation_unavailable(&mut self) -> Value {
        if self.frozen() || !self.clock.bound_reached() {
            json!({ "kind": "wait", "token": self.token })
        } else {
            self.aborted("modal-timeout")
        }
    }

    /// The stored acquired pair is still the live pair, tags and order
    /// included. A generation bump is checked before this.
    fn still_owned(&self, root: i32, texts: &[String]) -> bool {
        root == self.root && texts == self.texts.as_slice()
    }

    fn begin(&mut self, input: &Value) -> Value {
        let name = input.get("name").and_then(Value::as_str).unwrap_or("");
        let Some(requested_generation) = input.get("generation").and_then(Value::as_u64) else {
            // The wrapper refuses a missing generation; a direct call still
            // has to be a refusal, never a click on a guessed target.
            return self.refuse("snapshot-unavailable");
        };
        let folded = scene_query::fold_ascii(scene_query::js_trim(name));
        let (component_id, root, texts, sequence) = match Self::begin_lookup(&folded) {
            Ok(hit) => hit,
            Err(reason) => return self.refuse(reason),
        };
        // One token. The same name is busy and is not cancelled: a second
        // click is the steal the owned-root contract forbids. Another name
        // cancels the live token and emits no verb for it.
        if let Some(busy) = self.supersede(&folded) {
            return busy;
        }
        // Only the explicit closed pair is a free modal.
        if let Some(reason) = self.begin_refusal(root, &texts) {
            return self.aborted(reason);
        }
        let generation = self.current_generation(requested_generation);
        self.admit(folded, component_id, generation, sequence);
        json!({ "kind": "token", "token": self.token })
    }

    /// The quest row `folded` names, with its paired modal and the sequence
    /// it was posted under. `Err` is the refusal reason.
    fn begin_lookup(folded: &str) -> Result<(i32, i32, Vec<String>, u64), &'static str> {
        observed::with(|scene| {
            let Some(tab) = scene.latest().quest_statuses() else {
                return Err("snapshot-unavailable");
            };
            match tab {
                QuestTab::Unbound => Err("quest-tab-unbound"),
                QuestTab::Bound(rows) => {
                    let Some(pair) = scene.latest().main_modal_texts() else {
                        return Err("snapshot-unavailable");
                    };
                    let Some(sequence) = scene.tick() else {
                        return Err("snapshot-unavailable");
                    };
                    let Some(row) = scene_query::first_quest_row(rows, folded) else {
                        return Err("unknown-quest");
                    };
                    let Some(component_id) = row.component_id else {
                        return Err("snapshot-unavailable");
                    };
                    Ok((component_id, pair.root, pair.texts.clone(), sequence))
                }
            }
        })
    }

    /// A begin while a token is live: the same name is `busy` and keeps it,
    /// and another name cancels it. `None` when the begin goes on.
    fn supersede(&mut self, folded: &str) -> Option<Value> {
        if self.phase == Phase::Idle {
            return None;
        }
        if self.name == folded {
            return Some(json!({
                "kind": "aborted",
                "token": self.token,
                "reason": "busy",
            }));
        }
        self.abort();
        None
    }

    /// Why a begin cannot admit a token; `None` when it can.
    fn begin_refusal(&self, root: i32, texts: &[String]) -> Option<&'static str> {
        if root != -1 {
            return Some("main-modal-occupied");
        }
        if !texts.is_empty() {
            return Some("snapshot-unavailable");
        }
        // A frozen begin does not admit a token or arm the window.
        self.frozen().then_some("frozen")
    }

    fn admit(&mut self, folded: String, component_id: i32, generation: u64, sequence: u64) {
        self.token = self.token.wrapping_add(1);
        self.phase = Phase::Ready;
        self.name = folded;
        self.component_id = component_id;
        self.generation = generation;
        self.root = -1;
        self.texts.clear();
        self.sequence = sequence;
        self.clock.deadline = None;
        self.arm_compat();
    }

    /// The guard `next` and `close` share: a stale token, generation or hold
    /// answers here; `None` when the call goes on.
    fn check_call(&mut self, token: u64, generation: u64) -> Option<Value> {
        if token != self.token || self.phase == Phase::Idle {
            return Some(self.aborted("stale"));
        }
        if generation != self.generation {
            return Some(self.aborted("stale"));
        }
        if !self.compat_hold_live() {
            return Some(self.aborted("modal-timeout"));
        }
        None
    }

    /// The paired walk a call reads. A pair that is not readable is a refusal,
    /// or `observation-unavailable` while `waiting` is the phase.
    fn read_pair(&mut self, waiting: Phase) -> Result<(i32, Vec<String>), Value> {
        match posted_pair() {
            Some((root, texts)) if root != -1 || texts.is_empty() => Ok((root, texts)),
            _ if self.phase == waiting => Err(self.observation_unavailable()),
            _ => Err(self.refuse("snapshot-unavailable")),
        }
    }

    fn wait_answer(&self) -> Value {
        json!({ "kind": "wait", "token": self.token })
    }

    pub(super) fn next(&mut self, token: u64, generation: u64) -> Value {
        if let Some(answer) = self.check_call(token, generation) {
            return answer;
        }
        let (root, texts) = match self.read_pair(Phase::AwaitingAcquire) {
            Ok(pair) => pair,
            Err(answer) => return answer,
        };
        if self.frozen() {
            // Frozen: no verb and no burn. `bound_reached` reads the frozen
            // instant, so the window does not advance.
            return self.wait_answer();
        }
        let sequence = posted_sequence().unwrap_or(0);
        self.next_at(root, texts, sequence)
    }

    fn next_at(&mut self, root: i32, texts: Vec<String>, sequence: u64) -> Value {
        match self.phase {
            Phase::Ready => self.wait_answer(),
            Phase::Idle => self.aborted("stale"),
            Phase::AwaitingAcquire => self.acquire_at(root, texts, sequence),
            Phase::Acquired | Phase::Closing => {
                if self.still_owned(root, &texts) {
                    // The live pair was just re-checked at this tick, so the
                    // answer is as of this observation: the acquired texts,
                    // the acquired root, and the page tick that carried them.
                    json!({
                        "kind": "done",
                        "token": self.token,
                        "lines": self.texts,
                        "root": self.root,
                        "as_of_sequence": sequence,
                    })
                } else {
                    // A replacement root, or the same root with different
                    // texts, is not this token's journal.
                    self.aborted("stale")
                }
            }
        }
    }

    fn acquire_at(&mut self, root: i32, texts: Vec<String>, sequence: u64) -> Value {
        if root != -1 {
            // The first later pair whose root is not -1 is this token's
            // journal. Empty lines on a positive root are a real walk, not a
            // reason to keep waiting.
            self.root = root;
            self.texts = texts;
            self.sequence = sequence;
            self.phase = Phase::Acquired;
            self.clock.deadline = None;
            return json!({
                "kind": "done",
                "token": self.token,
                "lines": self.texts,
                "root": self.root,
                "as_of_sequence": sequence,
            });
        }
        if self.clock.bound_reached() {
            return self.aborted("modal-timeout");
        }
        // A still-closed pair is wait, never empty lines.
        self.wait_answer()
    }

    pub(super) fn close(&mut self, token: u64, generation: u64) -> Value {
        if let Some(answer) = self.check_call(token, generation) {
            return answer;
        }
        let (root, texts) = match self.read_pair(Phase::Closing) {
            Ok(pair) => pair,
            Err(answer) => return answer,
        };
        if self.frozen() {
            return self.wait_answer();
        }
        let sequence = posted_sequence().unwrap_or(0);
        self.close_at(root, &texts, sequence)
    }

    fn close_at(&mut self, root: i32, texts: &[String], sequence: u64) -> Value {
        match self.phase {
            // Close before a positive root is acquired emits nothing and is
            // not a close of `main_modal_id`.
            Phase::Ready | Phase::Idle | Phase::AwaitingAcquire => self.aborted("stale"),
            Phase::Acquired => self.request_close(root, texts),
            Phase::Closing => self.finish_close(root, texts, sequence),
        }
    }

    fn request_close(&mut self, root: i32, texts: &[String]) -> Value {
        if !self.still_owned(root, texts) {
            return self.aborted("stale");
        }
        // One close-modal, only while the latest pair is still the acquired
        // root and the acquired texts.
        self.phase = Phase::Closing;
        self.clock.arm(ACQUIRE_TIMEOUT_MS);
        json!({ "kind": "close-modal", "token": self.token })
    }

    fn finish_close(&mut self, root: i32, texts: &[String], sequence: u64) -> Value {
        if root == -1 && texts.is_empty() {
            // Preserve both observations: the lines/root page the caller asked
            // for and the later page that proved closed.
            let token = self.token;
            let lines = self.texts.clone();
            let root = self.root;
            let as_of_sequence = self.sequence;
            self.abort();
            return json!({
                "kind": "done",
                "token": token,
                "lines": lines,
                "root": root,
                "as_of_sequence": as_of_sequence,
                "closed_as_of_sequence": sequence,
            });
        }
        if self.still_owned(root, texts) {
            // Still open. A second close does not emit another verb, but a
            // permanently open modal cannot retain the token.
            return self.observation_unavailable();
        }
        self.aborted("stale")
    }
}

/// The paired main-modal walk this call reads from the isolate scene.
fn posted_pair() -> Option<(i32, Vec<String>)> {
    observed::with(modal_pair)
}

/// The main modal's root and texts in one scene.
fn modal_pair(scene: &observed::Scene) -> Option<(i32, Vec<String>)> {
    scene
        .latest()
        .main_modal_texts()
        .map(|pair| (pair.root, pair.texts.clone()))
}

/// The sequence stamped on the answer: the last posted tick once the scene
/// holds a pair (the pair itself may have been carried by an earlier post).
fn posted_sequence() -> Option<u64> {
    observed::with(|scene| scene.latest().main_modal_texts().and(scene.tick()))
}

pub fn on_pause() {
    RUNTIME.with(|rt| {
        let held = rt.borrow().clock.held;
        rt.borrow_mut()
            .clock
            .set_freeze(script::hunt::Freeze { paused: true, held });
    });
}

pub fn on_resume() {
    RUNTIME.with(|rt| {
        let held = rt.borrow().clock.held;
        rt.borrow_mut().clock.set_freeze(script::hunt::Freeze {
            paused: false,
            held,
        });
    });
}

pub fn on_hold(held: bool) {
    RUNTIME.with(|rt| {
        let paused = rt.borrow().clock.paused;
        rt.borrow_mut()
            .clock
            .set_freeze(script::hunt::Freeze { paused, held });
    });
}

pub fn bind_compat_runtime(lease: std::sync::Arc<CompatJournalLease>) {
    RUNTIME.with(|rt| rt.borrow_mut().bind_compat(lease));
}

pub fn on_stop() {
    RUNTIME.with(|rt| {
        let mut rt = rt.borrow_mut();
        rt.abort();
        rt.revoke_compat();
    });
}

pub fn on_reset() {
    RUNTIME.with(|rt| {
        let mut rt = rt.borrow_mut();
        rt.abort();
        rt.revoke_compat();
    });
}

pub fn dispatch(input: &Value) -> Value {
    match input.get("op").and_then(Value::as_str).unwrap_or("") {
        "begin" => RUNTIME.with(|rt| rt.borrow_mut().begin(input)),
        _ => json!({ "kind": "notImpl", "reason": "unknown quest journal op" }),
    }
}
