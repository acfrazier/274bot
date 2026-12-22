//! QuickJS-ng (`rquickjs`) backend for [`crate::js_engine`].
//!
//! This is the only module in `script-js` permitted to import `rquickjs`.

mod alloc;
mod handles;
mod hooks;
mod modules;
mod roots;
mod scope_ops;
mod serde_bridge;
mod serde_read;
mod serde_read_access;
mod serde_write;
mod serde_write_access;
mod values;

pub(crate) use handles::{Arr, FnVal, MapVal, Obj, PromiseVal, ResolverVal};
pub(crate) use modules::EsModuleLoader;
pub(crate) use roots::{CallArgs, RootFn, RootObj, RootPromise, RootVal};
pub(crate) use serde_bridge::{from_js, to_js, SerdeError};
pub(crate) use values::{JsResult, PromiseState, Throw, TypedArrayFill, Val};

use hooks::{install_cped_hook, install_rejection_tracker, matches_promise, CpedContext};
use rquickjs::{Context, Ctx, Error as QjsError, Persistent, Promise, Runtime, Value};
use std::any::{Any, TypeId};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

/// Snapshot of memory usage reported by the underlying JS engine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeapUsage {
    pub used_bytes: usize,
    pub total_bytes: usize,
    pub limit_bytes: usize,
    pub native_contexts: usize,
}

/// Latch tripped when a JS engine hits its memory ceiling.
#[derive(Clone, Default)]
pub(crate) struct HeapLatch(Arc<AtomicBool>);

impl HeapLatch {
    pub(crate) fn new() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }

    pub(crate) fn is_exhausted(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    pub(crate) fn trip(&self) {
        self.0.store(true, Ordering::Release);
    }
}

/// Cross-thread interrupt handle that terminates a running JS entry cleanly.
#[derive(Clone, Default)]
pub(crate) struct Interrupt(Arc<AtomicBool>);

impl Interrupt {
    pub(crate) fn new() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }

    pub(crate) fn arm(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub(crate) fn clear(&self) {
        self.0.store(false, Ordering::Release);
    }

    pub(crate) fn is_armed(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Per-context typed native state slots (1:1 replacement for V8 context slots).
#[derive(Default)]
pub(super) struct ContextSlotTable {
    by_ctx: HashMap<usize, HashMap<TypeId, Rc<dyn Any>>>,
}

impl ContextSlotTable {
    fn set<T: 'static>(&mut self, ctx_key: usize, value: Rc<T>) -> bool {
        self.by_ctx
            .entry(ctx_key)
            .or_default()
            .insert(TypeId::of::<T>(), value)
            .is_none()
    }

    fn get<T: 'static>(&self, ctx_key: usize) -> Option<Rc<T>> {
        let entry = self.by_ctx.get(&ctx_key)?.get(&TypeId::of::<T>())?;
        Rc::clone(entry).downcast::<T>().ok()
    }

    fn remove_context(&mut self, ctx_key: usize) {
        self.by_ctx.remove(&ctx_key);
    }
}

type RejectionEntry = (Persistent<Promise<'static>>, Persistent<Value<'static>>);

/// Shared metadata stored per QuickJS `Runtime` for per-context lookup.
#[derive(Clone)]
pub(in crate::js_engine::qjs) struct RuntimeMeta {
    pub(in crate::js_engine::qjs) heap: HeapLatch,
    pub(in crate::js_engine::qjs) interrupt: Interrupt,
    pub(in crate::js_engine::qjs) slots: Rc<RefCell<ContextSlotTable>>,
    pub(in crate::js_engine::qjs) rejections: Rc<RefCell<HashMap<usize, Vec<RejectionEntry>>>>,
    pub(in crate::js_engine::qjs) cped: Rc<RefCell<HashMap<usize, CpedContext>>>,
}

impl RuntimeMeta {
    fn new(heap: HeapLatch, interrupt: Interrupt) -> Self {
        Self {
            heap,
            interrupt,
            slots: Rc::new(RefCell::new(ContextSlotTable::default())),
            rejections: Rc::new(RefCell::new(HashMap::new())),
            cped: Rc::new(RefCell::new(HashMap::new())),
        }
    }
}

/// One QuickJS-ng `Runtime` with its memory cap, interrupt flag, and shared
/// module loader. May host one [`JsContext`] (gameplay) or many (pool).
pub(crate) struct Engine {
    rt: Runtime,
    meta: RuntimeMeta,
    used_bytes: Arc<AtomicUsize>,
    live_contexts: Arc<AtomicUsize>,
    limit_bytes: usize,
    loader: EsModuleLoader,
}

impl Engine {
    /// Create a new QuickJS-ng engine with an optional hard memory ceiling
    /// (`0` means unlimited) and a safe default C stack limit.
    pub(crate) fn new(limit_bytes: usize) -> Result<Self, String> {
        let heap = HeapLatch::new();
        let interrupt = Interrupt::new();
        let used_bytes = Arc::new(AtomicUsize::new(0));
        let live_contexts = Arc::new(AtomicUsize::new(0));
        let allocator =
            alloc::CappedAllocator::new(limit_bytes, Arc::clone(&used_bytes), heap.clone());
        let rt = Runtime::new_with_alloc(allocator).map_err(|e| format!("quickjs runtime: {e}"))?;
        rt.set_max_stack_size(2 * 1024 * 1024);

        let meta = RuntimeMeta::new(heap, interrupt.clone());

        let irq_flag = interrupt;
        rt.set_interrupt_handler(Some(Box::new(move || irq_flag.is_armed())));

        install_rejection_tracker(&rt, &meta);
        install_cped_hook(&rt, &meta);

        let loader = EsModuleLoader::new();
        rt.set_loader(loader.resolver(), loader.loader());

        Ok(Self {
            rt,
            meta,
            used_bytes,
            live_contexts,
            limit_bytes,
            loader,
        })
    }

    pub(crate) fn heap(&self) -> &HeapLatch {
        &self.meta.heap
    }

    pub(crate) fn interrupt(&self) -> &Interrupt {
        &self.meta.interrupt
    }

    pub(crate) fn heap_usage(&self) -> HeapUsage {
        let used = self.used_bytes.load(Ordering::Relaxed);
        HeapUsage {
            used_bytes: used,
            total_bytes: used,
            limit_bytes: self.limit_bytes,
            native_contexts: self.live_contexts.load(Ordering::Relaxed),
        }
    }

    pub(crate) fn collect_garbage(&self) {
        self.rt.run_gc();
    }

    pub(crate) fn open_context(&self) -> Result<JsContext, String> {
        let ctx = Context::full(&self.rt).map_err(|e| format!("quickjs context: {e}"))?;
        let ctx_key = ctx.with(|c| {
            let key = c.as_raw().as_ptr() as usize;
            if let Some(cped) = CpedContext::init(&c) {
                self.meta.cped.borrow_mut().insert(key, cped);
            }
            key
        });
        self.live_contexts.fetch_add(1, Ordering::Relaxed);
        Ok(JsContext {
            ctx,
            ctx_key,
            meta: self.meta.clone(),
            loader: self.loader.clone(),
            live_contexts: Arc::clone(&self.live_contexts),
        })
    }
}

/// One script's isolated JS realm (global object, microtask queue, module
/// registry, and typed native slots) living on an [`Engine`].
pub(crate) struct JsContext {
    ctx: Context,
    ctx_key: usize,
    meta: RuntimeMeta,
    loader: EsModuleLoader,
    live_contexts: Arc<AtomicUsize>,
}

impl JsContext {
    pub(crate) fn set_slot<T: 'static>(&self, value: Rc<T>) -> bool {
        self.meta.slots.borrow_mut().set(self.ctx_key, value)
    }

    pub(crate) fn slot<T: 'static>(&self) -> Option<Rc<T>> {
        self.meta.slots.borrow().get::<T>(self.ctx_key)
    }

    pub(crate) fn clear_slots(&self) {
        self.meta.slots.borrow_mut().remove_context(self.ctx_key);
        self.meta.rejections.borrow_mut().remove(&self.ctx_key);
        self.meta.cped.borrow_mut().remove(&self.ctx_key);
        self.loader.clear_context(self.ctx_key);
    }

    /// Enter this JS context and run `f` with a [`Scope`].
    pub(crate) fn with_scope<R>(&self, f: impl FnOnce(&mut Scope<'_>) -> R) -> R {
        self.ctx.with(|c| {
            let mut scope = Scope::new(c, self.ctx_key, self.meta.clone(), self.loader.clone());
            f(&mut scope)
        })
    }
}

impl Drop for JsContext {
    fn drop(&mut self) {
        self.clear_slots();
        self.live_contexts.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Active execution scope inside a [`JsContext`] (engine-agnostic replacement
/// for `&mut v8::PinScope<'s, '_>`).
pub struct Scope<'js> {
    pub(in crate::js_engine::qjs) ctx: Ctx<'js>,
    pub(in crate::js_engine::qjs) ctx_key: usize,
    pub(in crate::js_engine::qjs) meta: RuntimeMeta,
    pub(in crate::js_engine::qjs) loader: EsModuleLoader,
}

impl<'js> Scope<'js> {
    pub(in crate::js_engine::qjs) fn new(
        ctx: Ctx<'js>,
        ctx_key: usize,
        meta: RuntimeMeta,
        loader: EsModuleLoader,
    ) -> Self {
        Self {
            ctx,
            ctx_key,
            meta,
            loader,
        }
    }

    pub(crate) fn slot<T: 'static>(&self) -> Option<Rc<T>> {
        self.meta.slots.borrow().get::<T>(self.ctx_key)
    }

    pub(crate) fn set_slot<T: 'static>(&self, value: Rc<T>) -> bool {
        self.meta.slots.borrow_mut().set(self.ctx_key, value)
    }

    /// Read the active Continuation-Preserved Embedder Data for this context
    /// (propagated automatically across `Promise`/`await`/`.then` via QuickJS-ng's
    /// `PromiseHook`). Returns `undefined` when none is set.
    pub(crate) fn continuation_data(&self) -> Val<'js> {
        let saved = self
            .meta
            .cped
            .borrow()
            .get(&self.ctx_key)
            .and_then(|c| c.current.clone());
        saved
            .and_then(|p| p.restore(&self.ctx).ok())
            .map(Val::from_raw)
            .unwrap_or_else(|| self.undefined())
    }

    /// Set the active Continuation-Preserved Embedder Data for this context.
    /// Passing `undefined` clears it.
    pub(crate) fn set_continuation_data(&self, val: Val<'js>) {
        let saved = (!val.is_undefined()).then(|| Persistent::save(&self.ctx, val.0));
        if let Some(c) = self.meta.cped.borrow_mut().get_mut(&self.ctx_key) {
            c.current = saved;
        }
    }

    pub(crate) fn is_interrupted(&self) -> bool {
        self.meta.interrupt.is_armed()
    }

    pub(crate) fn is_heap_exhausted(&self) -> bool {
        self.meta.heap.is_exhausted()
    }

    pub(crate) fn global(&self) -> Obj<'js> {
        Obj::from_raw(self.ctx.globals())
    }

    /// Evaluate a classic JS script string in this context.
    pub(crate) fn eval(&mut self, source: &str) -> JsResult<'js, Val<'js>> {
        match self.ctx.eval::<Value<'js>, _>(source) {
            Ok(v) => Ok(Val::from_raw(v)),
            Err(err) => Err(self.error_to_throw(err)),
        }
    }

    /// Evaluate a classic JS script with an explicit script filename for stack traces.
    pub(crate) fn drain_microtasks(&mut self) -> JsResult<'js, ()> {
        match self.ctx.drain_jobs() {
            Ok(()) => Ok(()),
            Err(job_err) => {
                if self.is_interrupted() || self.is_heap_exhausted() {
                    return Err(Throw::Terminated);
                }
                let val = match job_err.into_value(&self.ctx) {
                    Ok(v) => v,
                    Err(e) => return Err(self.error_to_throw(e)),
                };
                if val
                    .as_exception()
                    .and_then(|e| e.message())
                    .is_some_and(|m| m.contains("out of memory"))
                {
                    self.meta.heap.trip();
                    return Err(Throw::Terminated);
                }
                Err(Throw::Value(Val::from_raw(val)))
            }
        }
    }

    /// Register an ES module source under `url` for this context.
    pub(crate) fn admit_module(&self, url: String, source: std::borrow::Cow<'static, str>) {
        self.loader.admit(self.ctx_key, url, source);
    }

    /// Set the `import.meta.main` URL for this context.
    pub(crate) fn set_main_module(&self, url: String) {
        self.loader.set_main(self.ctx_key, url);
    }

    /// Compile and evaluate an ES module, returning its evaluation Promise.
    pub(crate) fn eval_module(
        &mut self,
        url: &str,
        source: &str,
    ) -> JsResult<'js, PromiseVal<'js>> {
        let is_main = self.loader.is_main(self.ctx_key, url);
        let declared = rquickjs::Module::declare(self.ctx.clone(), url, source)
            .map_err(|e| self.error_to_throw(e))?;
        if let Ok(meta) = declared.meta() {
            let _ = meta.set("url", url);
            let _ = meta.set("main", is_main);
        }
        let (_evaluated, promise) = declared.eval().map_err(|e| self.error_to_throw(e))?;
        Ok(PromiseVal::from_raw(promise))
    }

    /// Withdraw `promise` from the unhandled rejection tracker (the host is
    /// observing it directly).
    pub(crate) fn withdraw_rejection(&self, promise: &PromiseVal<'js>) {
        let mut map = self.meta.rejections.borrow_mut();
        if let Some(list) = map.get_mut(&self.ctx_key) {
            let ctx = &self.ctx;
            let target = promise.as_raw_value();
            list.retain(|(p, _)| !matches_promise(ctx, p, &target));
        }
    }

    /// Take all unhandled promise rejection reasons accumulated for this context.
    pub(crate) fn take_unhandled_rejection_values(&self) -> Vec<Val<'js>> {
        let entries = self
            .meta
            .rejections
            .borrow_mut()
            .remove(&self.ctx_key)
            .unwrap_or_default();
        entries
            .into_iter()
            .filter_map(|(_, reason)| reason.restore(&self.ctx).ok().map(Val::from_raw))
            .collect()
    }

    pub(super) fn error_to_throw(&self, err: QjsError) -> Throw<'js> {
        if self.is_interrupted() || self.is_heap_exhausted() {
            let _ = self.ctx.catch();
            return Throw::Terminated;
        }
        if matches!(err, QjsError::Exception) {
            let caught = self.ctx.catch();
            let msg = caught.as_exception().and_then(|e| e.message());
            if msg.as_deref().is_some_and(|m| m.contains("out of memory")) {
                self.meta.heap.trip();
                return Throw::Terminated;
            }
            if caught.is_uncatchable_error()
                || msg.as_deref().is_some_and(|m| m.contains("interrupted"))
            {
                return Throw::Terminated;
            }
            return Throw::Value(Val::from_raw(caught));
        }
        if let QjsError::Allocation = err {
            self.meta.heap.trip();
            return Throw::Terminated;
        }
        self.error_val(&err.to_string())
    }
}
