//! The effect stamping the notes-carrying hunt runtimes share, and the
//! walk-wait settled query every stepper polls.
//!
//! The `macro_rules!` below are the single source of the `emit`,
//! `yield_value` and `aborted` methods the runtimes repeat, and of the
//! `freeze_paused` and `freeze_hold` transitions the runtime maps share.
//! Each runtime or map expands the ones its state carries. They are
//! declared without visibility and reached through `#[macro_use] mod
//! effect;` in [`super`], so the bodies resolve `Phase`, `json!`, the
//! runtime fields and the runtime map at the expansion site.

use crate::hunt::scene;
use serde_json::json;

/// The notes-stamped `emit`: the token, then the drained notes ahead of the
/// effect. Runtimes with a `token` and `notes` field expand this.
macro_rules! notes_effect_emit {
    () => {
        pub(super) fn emit(&mut self, mut v: Value) -> Value {
            v["token"] = json!(self.token);
            if !self.notes.is_empty() {
                v["notes"] = Value::Array(std::mem::take(&mut self.notes));
            }
            v
        }
    };
}

/// The standard `yield_value`: the run ends with its value and the deadline
/// drops. Runtimes whose `Phase` has `Done`, plus `yielded` and `clock`,
/// expand this.
macro_rules! notes_effect_yield {
    () => {
        pub(super) fn yield_value(&mut self, value: bool) -> Value {
            self.phase = Phase::Done;
            self.yielded = Some(value);
            self.clock.deadline = None;
            self.emit(json!({ "kind": "yield", "value": value }))
        }
    };
}

/// The standard `aborted`: the run ends with a reason and the deadline
/// drops. Runtimes whose `Phase` has `Aborted`, plus `clock` and `emit`,
/// expand this.
macro_rules! notes_effect_abort {
    () => {
        pub(super) fn aborted(&mut self, reason: &str) -> Value {
            self.phase = Phase::Aborted;
            self.clock.deadline = None;
            self.emit(json!({ "kind": "aborted", "reason": reason }))
        }
    };
}

/// The pause transition a hunt runtime map's `on_pause` and `on_resume`
/// share: set the paused flag to `$paused`, keep the held flag. The map's
/// runtimes each carry a `clock: InstantTaskClock`.
macro_rules! freeze_paused {
    ($runtimes:ident, $paused:expr) => {
        $runtimes.with(|map| {
            for rt in map.borrow_mut().values_mut() {
                let held = rt.clock.held;
                rt.clock.set_freeze(crate::hunt::Freeze {
                    paused: $paused,
                    held,
                });
            }
        });
    };
}

/// The hold transition a hunt runtime map's `on_hold` uses: set the held
/// flag to `$held`, keep the paused flag. The map's runtimes each carry a
/// `clock: InstantTaskClock`.
macro_rules! freeze_hold {
    ($runtimes:ident, $held:expr) => {
        $runtimes.with(|map| {
            for rt in map.borrow_mut().values_mut() {
                let paused = rt.clock.paused;
                rt.clock.set_freeze(crate::hunt::Freeze {
                    paused,
                    held: $held,
                });
            }
        });
    };
}

/// The `dispatch` arm every hunt runtime map's op table shares: `begin`
/// allocates and inserts a runtime, `next` drives the effect, `end` removes.
macro_rules! hunt_dispatch {
    ($runtimes:ident, $runtime:ty, $with:ident) => {
        pub fn dispatch(input: &Value) -> Value {
            match input.get("op").and_then(Value::as_str).unwrap_or("") {
                "begin" => {
                    let token = alloc_token();
                    $runtimes.with(|map| {
                        map.borrow_mut().insert(token, <$runtime>::new(token));
                    });
                    json!({ "kind": "started", "token": token })
                }
                "next" => {
                    let token = token_of(input);
                    let proj = parse_proj(input);
                    let reply = input.get("reply");
                    match $with(token, |rt| next_effect(rt, &proj, reply)) {
                        Some(value) => value,
                        None => {
                            json!({ "kind": "aborted", "reason": "unknown token", "token": token })
                        }
                    }
                }
                "end" => {
                    let token = token_of(input);
                    let _ = $runtimes.with(|map| map.borrow_mut().remove(&token));
                    json!({ "kind": "ok", "token": token })
                }
                _ => json!({ "kind": "notImpl", "reason": "unknown op" }),
            }
        }
    };
}

/// Whether the scene's walk wait for `token` has settled.
pub(super) fn walk_wait_settled(token: u64) -> bool {
    scene::walk_wait(&json!({ "op": "settled", "token": token }))
        .as_bool()
        .unwrap_or(false)
}
