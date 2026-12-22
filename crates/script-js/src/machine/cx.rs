//! What a family sees while it begins or steps.

use crate::hunt::InstantTaskClock;
use crate::materialize::callback_v8::HeldCallback;
use api::identity::RequestId;
use script::interact::InteractReq;
use script::native;
use serde_json::Value;
use std::rc::Rc;

use super::family::{Handle, Reply, Thrown};
use super::host::TERMINATED;
use super::seat_start::StartContext;
use super::walking::user_move_intent_seq;

/// What a family sees while it begins or steps.
pub(crate) struct Cx<'a> {
    pub(super) ops: &'a mut Vec<InteractReq>,
    pub(super) clock: &'a mut InstantTaskClock,
    pub(super) reply: Option<Reply>,
    pub(super) hooks: &'a [Rc<Hook>],
    pub(super) handle: Handle,
    pub(super) context: StartContext,
    /// The script side while a row steps; `None` in begin.
    pub(super) js: Option<&'a mut (dyn Js + 'a)>,
    /// The outer operation's user-movement intent baseline.
    pub(super) intent_baseline: u64,
    /// Asks this step made, and how the first failing one ended the row.
    pub(super) asks: usize,
    pub(super) ending: Option<Ending>,
    pub(super) callback_path: Option<native::abi::HookPath>,
}
impl Cx<'_> {
    /// Append one game op to this tick's InteractReq batch.
    pub(crate) fn emit(&mut self, op: InteractReq) {
        self.ops.push(op);
    }

    /// This row's isolate request identity, when it has a wire-safe handle.
    pub(crate) fn request_id(&self) -> Option<RequestId> {
        RequestId::isolate(self.handle).ok()
    }

    /// The raw seat token shared with this row's machine handle.
    pub(crate) fn seat_token(&self) -> Option<u64> {
        self.request_id().map(RequestId::get)
    }

    /// This row's pause/hold-aware deadline clock.
    pub(crate) fn clock(&mut self) -> &mut InstantTaskClock {
        self.clock
    }

    /// This row's deadline clock, read only.
    pub(crate) fn clock_ref(&self) -> &InstantTaskClock {
        self.clock
    }

    /// The settlement of the callback the previous step asked for; `None`
    /// on any other step.
    pub(crate) fn reply(&mut self) -> Option<Reply> {
        self.reply.take()
    }
    /// The outer operation's user-movement baseline, inherited by nested rows.
    pub(crate) fn user_move_intent_baseline(&self) -> u64 {
        self.intent_baseline
    }

    /// Whether a user movement intent has taken over this operation.
    pub(crate) fn user_move_intent_interrupted(&self) -> bool {
        user_move_intent_seq() > self.intent_baseline
    }

    /// Whether `hooks[CALLBACKS[hook]]` was present (not `undefined` or
    /// `null`) when the machine started.
    pub(crate) fn has(&self, hook: usize) -> bool {
        self.hooks.get(hook).is_some_and(|hook| hook.present)
    }

    /// The script's native `GameMessages.mark()` now; begin sees 0.
    pub(crate) fn game_messages_mark(&mut self) -> f64 {
        self.js
            .as_deref_mut()
            .map_or(0.0, |js| js.game_messages_mark())
    }

    /// Invoke one bank prompt callback using its source-backed path.
    pub(crate) fn call_prompt(
        &mut self,
        hook: Option<usize>,
        args: &[Value],
        path: native::abi::HookPath,
    ) -> Result<Called, Ended> {
        match self.invoke_sync(hook, args)? {
            Called::Settled(Reply::Threw(thrown)) => {
                self.ending = Some(Ending::Failed(thrown));
                Err(Ended)
            }
            Called::Pending(_) if path == native::abi::HookPath::CallSync => {
                Ok(Called::Settled(Reply::Value(serde_json::json!({}))))
            }
            Called::Pending(_) if path == native::abi::HookPath::Ask => {
                self.ending = Some(Ending::Failed(Thrown::not_implemented(
                    "not impl: a synchronous machine callback returned a promise",
                )));
                Err(Ended)
            }
            Called::Terminated => unreachable!("termination returned above"),
            called => Ok(called),
        }
    }

    /// Run `hook` for this step, unless the step already ended, the script is claimed or the
    /// step's synchronous callback budget is spent; each of those ends the step.
    fn invoke_sync(&mut self, hook: Option<usize>, args: &[Value]) -> Result<Called, Ended> {
        if self.ending.is_some() {
            return Err(Ended);
        }
        let Some(js) = self.js.as_deref_mut() else {
            return Err(Ended);
        };
        if js.claimed() {
            self.ending = Some(Ending::Stopped);
            return Err(Ended);
        }
        self.asks += 1;
        if self.asks > ASKS_PER_STEP {
            self.ending = Some(Ending::Failed(Thrown::not_implemented(format!(
                "not impl: more than {ASKS_PER_STEP} synchronous callbacks in one step"
            ))));
            return Err(Ended);
        }
        let callback = hook
            .and_then(|hook| self.hooks.get(hook))
            .map(|hook| &hook.callback);
        let called = js.call_for(self.handle, callback, args);
        if matches!(called, Called::Terminated) {
            TERMINATED.with(|flag| flag.set(true));
        }
        if matches!(called, Called::Terminated) || js.claimed() {
            self.ending = Some(Ending::Stopped);
            return Err(Ended);
        }
        Ok(called)
    }

    /// Call `hooks[CALLBACKS[hook]](...args)` now, inside this step.
    /// Promises are never awaited here.
    pub(crate) fn ask(&mut self, hook: usize, args: &[Value]) -> Result<Value, Ended> {
        match self.call_prompt(Some(hook), args, native::abi::HookPath::Ask)? {
            Called::Settled(Reply::Value(value)) => Ok(value),
            Called::Settled(Reply::Threw(_)) => Err(Ended),
            Called::Pending(_) | Called::Terminated => unreachable!("ask path is synchronous"),
        }
    }
}

/// An [`Cx::ask`] that ended its row; the family returns at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Ended;

/// Synchronous callbacks one step may make ([`Cx::ask`]).
pub(crate) const ASKS_PER_STEP: usize = 512;

/// How an ask ended its row.
pub(super) enum Ending {
    /// Join claimed the tick or terminated the call: the row is aborted
    /// `terminated`; the family has already seen a missing answer.
    Stopped,
    /// The row fails with this value.
    Failed(Thrown),
}

/// One declared script callback, held from start.
pub(crate) struct Hook {
    pub(crate) callback: HeldCallback,
    /// Not `undefined`/`null` when read at start.
    pub(crate) present: bool,
}

/// The isolate side of a step: script callbacks and the JS queue.
pub(crate) trait Js {
    /// `__rs2b0t_host.interact.length` now.
    fn queue_len(&mut self) -> usize;
    /// Call `hook` (`None`: undeclared); a tick step drains microtasks, while a kick polls instead.
    fn call(&mut self, hook: Option<&HeldCallback>, args: &[Value]) -> Called;
    /// Call a row-owned hook. Implementations that need row attribution
    /// override this method; test hosts can keep the context-free default.
    fn call_for(&mut self, _handle: Handle, hook: Option<&HeldCallback>, args: &[Value]) -> Called {
        self.call(hook, args)
    }
    /// Poll a promise a callback returned; `None` while pending.
    fn poll(&mut self, pending: &Pending) -> Option<Reply>;
    /// Join claimed Stop or the watchdog armed a terminate: no more script may run.
    fn claimed(&mut self) -> bool;
    /// Native `GameMessages` history mark now (`load/chatbox_v8.rs`), distinct from the host chat
    /// `seq`; a host without that history has mark 0.
    fn game_messages_mark(&mut self) -> f64 {
        0.0
    }
}

/// A promise a script callback returned, held until it settles.
pub(crate) type Pending = crate::js_engine::RootPromise;

pub(crate) enum Called {
    Settled(Reply),
    Pending(Pending),
    /// Execution was terminated inside the callback; nothing else may run.
    Terminated,
}
