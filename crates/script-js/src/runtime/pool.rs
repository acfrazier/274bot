//! One V8 isolate hosting many scripts, each in a context of its own.
//!
//! A [`SharedV8Pool`] owns one isolate on the thread that created it. Each
//! [`V8ContextSlot`] it opens is one script: a context with its own global
//! object, module registry, microtask queue, uncaught report and native
//! state (`v8_runtime.rs`). A slot is the same runtime a gameplay isolate
//! runs, so everything that works on one works on the other; only the
//! isolate underneath is shared.
//!
//! # What slots share
//!
//! - The heap budget. The collector, the compiled code of identical sources
//!   and V8's fixed per-isolate cost exist once, which is the saving.
//! - The thread. Slots run one at a time on the pool's thread; neither the
//!   pool nor a slot is `Send`. A call that does not return (a native
//!   callback that blocks) holds every slot of the pool. Isolates created on
//!   one thread are disposed in reverse order of creation, so a pool takes a
//!   thread of its own, as a gameplay isolate does.
//!
//! # Fault boundary
//!
//! - A throw, a rejection or a failed load is the slot's own
//!   ([`SlotError::Script`]); the other slots run on.
//! - A runaway call is cut through [`Interrupt`], aimed at one slot. V8's
//!   request is per isolate, so the pool's fence issues and cancels it under
//!   one mutex: the call it was issued for consumes it, or the fence cancels
//!   it as that call returns, and it never reaches another slot's call
//!   ([`SlotError::Terminated`]).
//! - The heap is the pool's. Reaching its limit latches the pool: every slot
//!   refuses entry ([`SlotError::HeapExhausted`]) and the owner retires the
//!   pool with all of its slots.
//! - V8's own queued tasks (collection steps, `FinalizationRegistry`
//!   cleanup) are the isolate's. The checkpoint of any slot runs them, so a
//!   slot's finalizer can run inside another slot's call; what it leaves
//!   uncaught is still reported to the slot that owns it.
//! - A fault V8 treats as fatal ends the process, as it does for an isolate
//!   of its own.
//!
//! # Teardown
//!
//! Dropping a slot releases its handles and native state; its context is
//! garbage from then on and the next full collection reclaims it
//! ([`SharedV8Pool::collect`] asks for one). The other slots are untouched.
//! The isolate is disposed when the pool and its last slot are gone.
//!
//! # What a slot does not partition
//!
//! State a bot keeps on its isolate thread instead of in its context (the
//! observed scene, machine rows, wait clocks, event listeners) is still one
//! per thread. A gameplay bot therefore keeps its own isolate thread
//! (`isolate.rs`); a pool hosts scripts that do not depend on that state, or
//! one script at a time with that state reset between them, as catalog
//! validation does (`isolate/validation_shard.rs`).

use super::engine::Engine;
pub use super::engine::HeapUsage;
use super::isolate::{wire_card, CardWireFailure, IsolateLoad, LoadIsolateError};
use super::module_loader::ModuleSource;
use super::v8_runtime::{JsError, Runtime};
use crate::materialize::lineage_v8;
use parking_lot::Mutex;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

/// Why a call into a slot failed, by how far the failure reaches.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SlotError {
    /// The slot's script threw, rejected or could not load. Only this slot
    /// is affected.
    #[error("{0}")]
    Script(String),
    /// The call was cut through [`Interrupt`]. Only this call is affected.
    #[error("execution terminated")]
    Terminated,
    /// The pool reached its heap limit. Every slot of the pool refuses entry.
    #[error("pool heap exhausted")]
    HeapExhausted,
}

impl From<JsError> for SlotError {
    fn from(error: JsError) -> Self {
        match error {
            JsError::Terminated => Self::Terminated,
            JsError::HeapExhausted => Self::HeapExhausted,
            other => Self::Script(other.to_string()),
        }
    }
}

/// One slot of a pool, by the order the pool opened it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ContextId(u64);

/// What the pool's termination requests are aimed at.
#[derive(Default)]
struct Fenced {
    /// The slot whose call owns the isolate now.
    calling: Option<ContextId>,
    /// A termination was requested for that call and not cancelled yet.
    armed: bool,
}

/// Aims `TerminateExecution` at one slot: the request is issued and
/// cancelled under this one mutex.
struct Fence {
    isolate: v8::IsolateHandle,
    state: Mutex<Fenced>,
}

impl Fence {
    /// Open `slot`'s call: until the guard drops, a termination aimed at
    /// `slot` cuts the JavaScript the call runs.
    fn call(&self, slot: ContextId) -> Call<'_> {
        self.state.lock().calling = Some(slot);
        Call(self)
    }
}

/// One slot's call into JavaScript. Dropping it cancels a termination the
/// call did not consume.
struct Call<'a>(&'a Fence);

impl Drop for Call<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state.lock();
        state.calling = None;
        if std::mem::take(&mut state.armed) {
            self.0.isolate.cancel_terminate_execution();
        }
    }
}

/// Cuts a runaway call of one slot of a pool, from any thread.
#[derive(Clone)]
pub struct Interrupt(Arc<Fence>);

impl Interrupt {
    /// Terminate the JavaScript of the call `slot` is inside. `false` when
    /// that slot is not inside a call: it has no JavaScript to stop, and the
    /// slot that is running is left alone.
    pub fn terminate(&self, slot: ContextId) -> bool {
        let mut state = self.0.state.lock();
        if state.calling != Some(slot) {
            return false;
        }
        state.armed = true;
        self.0.isolate.terminate_execution();
        true
    }
}

/// One V8 isolate and the fence between the slots it hosts.
pub struct SharedV8Pool {
    engine: Rc<Engine>,
    fence: Arc<Fence>,
    opened: Cell<u64>,
}

impl SharedV8Pool {
    /// Create the pool's isolate on this thread. `heap_limit` caps the V8
    /// heap all slots share, in bytes; `None` keeps V8's own cap.
    pub fn new(heap_limit: Option<usize>) -> Result<Self, LoadIsolateError> {
        super::platform::require_v8_platform()?;
        let engine = Engine::new(heap_limit);
        let fence = Arc::new(Fence {
            isolate: engine.isolate().thread_safe_handle(),
            state: Mutex::default(),
        });
        Ok(Self {
            engine,
            fence,
            opened: Cell::new(0),
        })
    }

    /// Open a slot: a fresh context with the host globals installed.
    pub fn open(&self) -> Result<V8ContextSlot, SlotError> {
        if self.engine.heap().exhausted() {
            return Err(SlotError::HeapExhausted);
        }
        let id = ContextId(self.opened.get() + 1);
        self.opened.set(id.0);
        let _call = self.fence.call(id);
        let runtime = Runtime::open(Rc::clone(&self.engine)).map_err(|err| {
            if self.engine.heap().exhausted() {
                SlotError::HeapExhausted
            } else {
                SlotError::Script(err)
            }
        })?;
        Ok(V8ContextSlot {
            id,
            fence: Arc::clone(&self.fence),
            runtime,
        })
    }

    /// The handle that cuts a runaway call of one slot, from any thread.
    pub fn interrupt(&self) -> Interrupt {
        Interrupt(Arc::clone(&self.fence))
    }

    /// V8's account of the pool's memory now.
    pub fn heap(&self) -> HeapUsage {
        HeapUsage::read(&mut self.engine.isolate())
    }

    /// Run a full collection now and answer what is left. Reclaims the
    /// contexts of dropped slots. V8 also drops the compiled code no slot ran
    /// since, so the next slot of a script compiles its sources again.
    pub fn collect(&self) -> HeapUsage {
        let mut isolate = self.engine.isolate();
        isolate.low_memory_notification();
        HeapUsage::read(&mut isolate)
    }
}

/// One script of a pool: a context with its own globals, modules and
/// microtask queue.
pub struct V8ContextSlot {
    id: ContextId,
    fence: Arc<Fence>,
    runtime: Runtime,
}

impl V8ContextSlot {
    /// This slot among those of its pool, for [`Interrupt::terminate`].
    pub fn id(&self) -> ContextId {
        self.id
    }

    /// Evaluate `source` as a classic script in the slot's global scope and
    /// read its completion value. A promise is read through.
    pub fn eval(&mut self, source: &str) -> Result<serde_json::Value, SlotError> {
        let _call = self.fence.call(self.id);
        Ok(lineage_v8::eval(&mut self.runtime, source)?)
    }

    /// Load ES modules into the slot: each of `side` in order, then `main`.
    /// The modules resolve each other and the embedded shim modules.
    pub fn load_modules(
        &mut self,
        side: &[ModuleSource],
        main: &ModuleSource,
    ) -> Result<(), SlotError> {
        let _call = self.fence.call(self.id);
        Ok(lineage_v8::load_modules(&mut self.runtime, side, main)?)
    }

    /// Run V8's queued tasks and the slot's microtask queue, then report
    /// what the slot's last turn left uncaught.
    pub fn checkpoint(&mut self) -> Result<(), SlotError> {
        let _call = self.fence.call(self.id);
        Ok(lineage_v8::enter_root(
            &mut self.runtime,
            Runtime::checkpoint,
        )?)
    }
}

impl V8ContextSlot {
    /// Load one run of a card into the slot, wired as an isolate thread wires
    /// its own (`isolate/thread.rs`: the carrier, the host surface, the card's
    /// modules, the startup evals). The wiring configures this thread's bot
    /// state, which every slot wired on the thread then shares; the caller
    /// resets it between cards.
    pub(super) fn wire_card(&mut self, load: IsolateLoad) -> Result<(), CardWireFailure> {
        let _call = self.fence.call(self.id);
        wire_card(&mut self.runtime, load)
    }
}

#[cfg(feature = "test-hooks")]
impl SharedV8Pool {
    /// Test seam: open a slot and load one run of a prepared card into it
    /// (`LoadIsolate::spawn_test_card` without the thread).
    #[doc(hidden)]
    pub fn load_test_card(&self, card: &crate::TestCard) -> Result<V8ContextSlot, SlotError> {
        let mut slot = self.open()?;
        slot.wire_card(card.load()).map_err(|failure| {
            if failure.heap_exhausted {
                SlotError::HeapExhausted
            } else {
                SlotError::Script(failure.message)
            }
        })?;
        Ok(slot)
    }
}
