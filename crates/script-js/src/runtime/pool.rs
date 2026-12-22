//! One JS engine hosting many scripts, each in a context of its own.

pub use super::engine::HeapUsage;
use super::engine::{Engine, InterruptHandle};
use super::isolate::{wire_card, CardWireFailure, IsolateLoad, LoadIsolateError};
use super::module_loader::ModuleSource;
use super::v8_runtime::{JsError, Runtime};
use crate::machine::PooledMachines;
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

impl From<JsError> for CardWireFailure {
    fn from(error: JsError) -> Self {
        Self {
            heap_exhausted: error == JsError::HeapExhausted,
            message: error.to_string(),
        }
    }
}

/// One slot of a pool, by the order the pool opened it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ContextId(u64);

#[derive(Default)]
struct Fenced {
    calling: Option<ContextId>,
    armed: bool,
}

struct Fence {
    interrupt: InterruptHandle,
    state: Mutex<Fenced>,
}

impl Fence {
    fn call(&self, slot: ContextId) -> Call<'_> {
        self.state.lock().calling = Some(slot);
        Call(self)
    }
}

struct Call<'a>(&'a Fence);

impl Drop for Call<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state.lock();
        state.calling = None;
        if std::mem::take(&mut state.armed) {
            self.0.interrupt.cancel_terminate_execution();
        }
    }
}

/// Cuts a runaway call of one slot of a pool, from any thread.
#[derive(Clone)]
pub struct Interrupt(Arc<Fence>);

impl Interrupt {
    /// Terminate the JavaScript of the call `slot` is inside.
    pub fn terminate(&self, slot: ContextId) -> bool {
        let mut state = self.0.state.lock();
        if state.calling != Some(slot) {
            return false;
        }
        state.armed = true;
        self.0.interrupt.terminate_execution();
        true
    }
}

/// One JS engine and the fence between the slots it hosts.
pub struct SharedV8Pool {
    engine: Rc<Engine>,
    fence: Arc<Fence>,
    opened: Cell<u64>,
}

impl SharedV8Pool {
    /// Create the pool's engine on this thread. `heap_limit` caps the JS heap
    /// all slots share, in bytes; `None` leaves the heap uncapped.
    pub fn new(heap_limit: Option<usize>) -> Result<Self, LoadIsolateError> {
        super::platform::require_v8_platform()?;
        let engine = Engine::new(heap_limit).map_err(LoadIsolateError::Supervisor)?;
        let fence = Arc::new(Fence {
            interrupt: engine.interrupt_handle(),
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
        let mut runtime = Runtime::open(Rc::clone(&self.engine)).map_err(|err| {
            if self.engine.heap().exhausted() {
                SlotError::HeapExhausted
            } else {
                SlotError::Script(err)
            }
        })?;
        let machines = Rc::new(PooledMachines::new());
        runtime.set_slot(Rc::clone(&machines));
        Ok(V8ContextSlot {
            id,
            fence: Arc::clone(&self.fence),
            machines,
            runtime,
        })
    }

    /// The handle that cuts a runaway call of one slot, from any thread.
    pub fn interrupt(&self) -> Interrupt {
        Interrupt(Arc::clone(&self.fence))
    }

    /// Account of the pool's memory now.
    pub fn heap(&self) -> HeapUsage {
        self.engine.heap_usage()
    }

    /// Run a full garbage collection now and answer what is left.
    pub fn collect(&self) -> HeapUsage {
        self.engine.collect_garbage()
    }
}

/// One script of a pool: a context with its own globals, modules and
/// microtask queue.
pub struct V8ContextSlot {
    id: ContextId,
    fence: Arc<Fence>,
    machines: Rc<PooledMachines>,
    runtime: Runtime,
}

impl V8ContextSlot {
    /// This slot among those of its pool, for [`Interrupt::terminate`].
    pub fn id(&self) -> ContextId {
        self.id
    }

    fn enter<R, E: From<JsError>>(
        &mut self,
        call: impl FnOnce(&mut Runtime) -> Result<R, E>,
    ) -> Result<R, E> {
        let _call = self.fence.call(self.id);
        let _machines = Rc::clone(&self.machines).enter();
        let result = call(&mut self.runtime);
        if result.is_err() && !self.runtime.heap_exhausted() && !self.fence.state.lock().armed {
            if let Err(fatal @ (JsError::Terminated | JsError::HeapExhausted)) =
                lineage_v8::enter_root(&mut self.runtime, Runtime::checkpoint)
            {
                return Err(fatal.into());
            }
        }
        result
    }

    /// Evaluate `source` as a classic script in the slot's global scope and
    /// read its completion value. A promise is read through.
    pub fn eval(&mut self, source: &str) -> Result<serde_json::Value, SlotError> {
        self.enter(|runtime| Ok(lineage_v8::eval(runtime, source)?))
    }

    /// Load ES modules into the slot: each of `side` in order, then `main`.
    pub fn load_modules(
        &mut self,
        side: &[ModuleSource],
        main: &ModuleSource,
    ) -> Result<(), SlotError> {
        self.enter(|runtime| Ok(lineage_v8::load_modules(runtime, side, main)?))
    }

    /// Drain the slot's microtask queue and report what the last turn left uncaught.
    pub fn checkpoint(&mut self) -> Result<(), SlotError> {
        self.enter(|runtime| Ok(lineage_v8::enter_root(runtime, Runtime::checkpoint)?))
    }
}

impl V8ContextSlot {
    /// Load one run of a card into the slot.
    pub(super) fn wire_card(&mut self, load: IsolateLoad) -> Result<(), CardWireFailure> {
        self.enter(|runtime| wire_card(runtime, load))
    }
}

#[cfg(feature = "test-hooks")]
impl SharedV8Pool {
    /// Test seam: open a slot and load one run of a prepared card into it.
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
