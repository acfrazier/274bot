//! One V8 isolate and what belongs to it rather than to one script.
//!
//! An [`Engine`] owns the isolate, its heap budget and the latch that budget
//! trips. A script is a [`Runtime`](super::v8_runtime::Runtime): one context
//! on an engine, with its own globals, modules, microtask queue and native
//! state (context slots). A gameplay isolate is an engine with one runtime;
//! a pool (`pool.rs`) opens many runtimes on one engine.
//!
//! # What is per isolate, not per script
//!
//! - The heap and its limit. V8 accounts memory per isolate, so reaching the
//!   limit latches the engine and every runtime on it refuses entry.
//! - `TerminateExecution`. A request stops whichever context is running, so
//!   whoever owns the engine aims it: the teardown protocol of an isolate
//!   thread (`isolate/teardown.rs`), the fence of a pool (`pool.rs`).
//! - V8's own queued tasks (collection steps, `FinalizationRegistry`
//!   cleanup). The checkpoint of whichever runtime pumps them runs them.
//! - The thread. The isolate never leaves the thread that created it: an
//!   engine is reference counted without atomics, so neither it nor a
//!   runtime is `Send`. Only [`v8::IsolateHandle`] crosses threads.
//!
//! # Entries
//!
//! [`Engine::isolate`] lends the isolate to one user at a time. Entries into
//! JavaScript never nest: a second borrow while one is open is a bug in the
//! caller and panics instead of running two contexts at once.

use std::cell::{RefCell, RefMut};
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Shared with V8's near-heap-limit callback.
struct HeapGuard {
    terminate: v8::IsolateHandle,
    exhausted: AtomicBool,
}

/// The heap latch of an engine, for a holder that cannot borrow a runtime
/// (a scope borrows it, or a closure runs while it is lent). Also the
/// isolate slot [`heap_exhausted`] reads.
#[derive(Clone)]
pub(crate) struct HeapLatch(Arc<HeapGuard>);

impl HeapLatch {
    /// Whether the engine reached its heap limit.
    pub(crate) fn exhausted(&self) -> bool {
        self.0.exhausted.load(Ordering::Acquire)
    }
}

/// Whether `isolate` reached its heap limit. It then runs no JavaScript
/// again: an entry that holds only a scope asks here before it calls.
pub(crate) fn heap_exhausted(isolate: &v8::Isolate) -> bool {
    isolate
        .get_slot::<HeapLatch>()
        .is_some_and(HeapLatch::exhausted)
}

/// Terminate the running entry and latch the engine. The limit is raised
/// for the unwind only: V8 aborts the process if the termination itself
/// cannot allocate.
extern "C" fn near_heap_limit(data: *mut c_void, current: usize, _initial: usize) -> usize {
    // SAFETY: `data` points into the `Arc<HeapGuard>` allocation that
    // `Engine::heap` owns, which never moves. V8 holds the pointer only
    // while this callback is registered: `Engine::new` registers it on the
    // assembled `Engine`, and `Engine::drop` removes it before any field is
    // released. So `Engine::heap` keeps the guard alive for every call.
    // `HeapGuard` is `Sync`, so the shared borrow is sound on any thread V8
    // reports from.
    let guard = unsafe { &*data.cast::<HeapGuard>() };
    guard.exhausted.store(true, Ordering::Release);
    guard.terminate.terminate_execution();
    current.saturating_mul(5)
}

/// One V8 isolate with its heap budget.
pub(crate) struct Engine {
    heap: HeapLatch,
    /// The process platform, which queues V8's own tasks for this isolate.
    platform: v8::SharedRef<v8::Platform>,
    isolate: RefCell<v8::OwnedIsolate>,
}

impl Engine {
    /// Create an isolate on this thread. `heap_limit` caps the V8 heap in
    /// bytes; `None` keeps V8's own cap. Reaching the cap latches the engine.
    pub(crate) fn new(heap_limit: Option<usize>) -> Rc<Self> {
        let mut isolate = new_isolate(heap_limit);
        let heap = HeapLatch(Arc::new(HeapGuard {
            terminate: isolate.thread_safe_handle(),
            exhausted: AtomicBool::new(false),
        }));
        isolate.set_slot(heap.clone());
        let engine = Rc::new(Self {
            heap,
            platform: v8::V8::get_current_platform(),
            isolate: RefCell::new(isolate),
        });
        engine.isolate().add_near_heap_limit_callback(
            near_heap_limit,
            Arc::as_ptr(&engine.heap.0).cast_mut().cast(),
        );
        engine
    }

    pub(super) fn heap(&self) -> &HeapLatch {
        &self.heap
    }

    pub(super) fn platform(&self) -> &v8::SharedRef<v8::Platform> {
        &self.platform
    }

    /// The isolate, for one entry into a context or one request outside any
    /// (its handle, statistics, a collection).
    pub(super) fn isolate(&self) -> RefMut<'_, v8::OwnedIsolate> {
        self.isolate.borrow_mut()
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.isolate
            .get_mut()
            .remove_near_heap_limit_callback(near_heap_limit, 0);
    }
}

/// A V8 isolate with its heap cap and the promise, dynamic-import, and
/// `import.meta` hooks installed. The hooks are per isolate; each finds the
/// state of the context it is called for.
fn new_isolate(heap_limit: Option<usize>) -> v8::OwnedIsolate {
    let mut params = v8::CreateParams::default();
    if let Some(limit) = heap_limit {
        params = params.heap_limits(0, limit);
    }
    let mut isolate = v8::Isolate::new(params);
    isolate.set_microtasks_policy(v8::MicrotasksPolicy::Auto);
    isolate.set_capture_stack_trace_for_uncaught_exceptions(true, 10);
    isolate.set_promise_reject_callback(super::v8_runtime::promise_rejected);
    isolate.set_host_import_module_dynamically_callback(super::module_loader::dynamic_import);
    isolate.set_host_initialize_import_meta_object_callback(
        super::module_loader::initialize_import_meta,
    );
    isolate
}

/// V8's own account of one isolate's memory, in bytes (`v8::HeapStatistics`),
/// and the contexts its heap holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeapUsage {
    /// Bytes of live and not yet collected JavaScript objects.
    pub used_heap_size: usize,
    /// Bytes V8 reserved for its heap spaces.
    pub total_heap_size: usize,
    /// Bytes of that reservation backed by committed memory.
    pub total_physical_size: usize,
    /// Bytes V8 allocated outside its heap for this isolate.
    pub malloced_memory: usize,
    /// Bytes of off-heap memory that heap objects keep alive.
    pub external_memory: usize,
    /// Contexts the heap holds: live ones and those not collected yet.
    pub native_contexts: usize,
}

impl HeapUsage {
    pub(crate) fn read(isolate: &mut v8::Isolate) -> Self {
        let heap = isolate.get_heap_statistics();
        Self {
            used_heap_size: heap.used_heap_size(),
            total_heap_size: heap.total_heap_size(),
            total_physical_size: heap.total_physical_size(),
            malloced_memory: heap.malloced_memory(),
            external_memory: heap.external_memory(),
            native_contexts: heap.number_of_native_contexts(),
        }
    }
}
