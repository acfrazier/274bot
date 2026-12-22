//! QuickJS-ng promise rejection tracker and CPED (`PromiseHook`) installation.

use super::{RejectionEntry, RuntimeMeta};
use rquickjs::promise::PromiseHookType;
use rquickjs::{Ctx, Function, Object, Persistent, Promise, Runtime, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

pub(super) type CpedMap = Rc<RefCell<HashMap<usize, CpedContext>>>;

/// Per-context Continuation-Preserved Embedder Data (CPED) state backed by
/// QuickJS-ng's `PromiseHook`, a script-invisible `WeakMap`, and the pristine
/// intrinsics captured before guest code ran.
pub(super) struct CpedContext {
    weak_map: Persistent<Object<'static>>,
    wm_get: Persistent<Function<'static>>,
    wm_set: Persistent<Function<'static>>,
    /// Pristine data binder used by `Scope::new_fn_with_data`.
    pub(super) bind_data: Persistent<Function<'static>>,
    pub(super) current: Option<Persistent<Value<'static>>>,
    stack: Vec<Option<Persistent<Value<'static>>>>,
}

impl CpedContext {
    pub(super) fn init(
        ctx: &Ctx<'_>,
        bind_data: Persistent<Function<'static>>,
    ) -> Result<Self, String> {
        Self::capture_weak_map(ctx, bind_data)
            .ok_or_else(|| "quickjs WeakMap unavailable".to_owned())
    }

    fn capture_weak_map(ctx: &Ctx<'_>, bind_data: Persistent<Function<'static>>) -> Option<Self> {
        let ctor: Function<'_> = ctx.globals().get("WeakMap").ok()?;
        let map: Object<'_> = ctor.as_constructor()?.construct(()).ok()?;
        let proto = map.get_prototype()?;
        let wm_get: Function<'_> = proto.get("get").ok()?;
        let wm_set: Function<'_> = proto.get("set").ok()?;
        Some(Self {
            weak_map: Persistent::save(ctx, map),
            wm_get: Persistent::save(ctx, wm_get),
            wm_set: Persistent::save(ctx, wm_set),
            bind_data,
            current: None,
            stack: Vec::new(),
        })
    }

    fn wm_handles<'js>(
        &self,
        ctx: &Ctx<'js>,
    ) -> Option<(Object<'js>, Function<'js>, Function<'js>)> {
        Some((
            self.weak_map.clone().restore(ctx).ok()?,
            self.wm_get.clone().restore(ctx).ok()?,
            self.wm_set.clone().restore(ctx).ok()?,
        ))
    }
}

/// Current CPED value of context `key` (`undefined` when none).
pub(super) fn current_value<'js>(cped: &CpedMap, ctx: &Ctx<'js>, key: usize) -> Value<'js> {
    let saved = cped.borrow().get(&key).and_then(|c| c.current.clone());
    saved
        .and_then(|p| p.restore(ctx).ok())
        .unwrap_or_else(|| Value::new_undefined(ctx.clone()))
}

/// Replace the CPED value of context `key`; `undefined` clears it.
pub(super) fn set_current<'js>(cped: &CpedMap, ctx: &Ctx<'js>, key: usize, val: Value<'js>) {
    let saved = (!val.is_undefined()).then(|| Persistent::save(ctx, val));
    let previous = cped
        .borrow_mut()
        .get_mut(&key)
        .map(|c| std::mem::replace(&mut c.current, saved));
    drop(previous);
}

pub(super) fn install_rejection_tracker(rt: &Runtime, meta: &RuntimeMeta) {
    let rej_map = Rc::clone(&meta.rejections);
    let live = Rc::clone(&meta.live);
    rt.set_host_promise_rejection_tracker(Some(Box::new(
        move |ctx, promise, reason, is_handled| {
            handle_promise_rejection(&rej_map, &live, &ctx, promise, reason, is_handled);
        },
    )));
}

pub(super) fn install_cped_hook(rt: &Runtime, meta: &RuntimeMeta) {
    let cped_map = Rc::clone(&meta.cped);
    rt.set_promise_hook(Some(Box::new(move |ctx, kind, promise, _parent| {
        let key = ctx.as_raw().as_ptr() as usize;
        match kind {
            PromiseHookType::Init => cped_init(&cped_map, &ctx, key, promise),
            PromiseHookType::Before => cped_before(&cped_map, &ctx, key, promise),
            PromiseHookType::After => cped_after(&cped_map, key),
            PromiseHookType::Resolve => {}
        }
    })));
}

pub(super) fn matches_promise<'js>(
    ctx: &Ctx<'js>,
    entry: &Persistent<Promise<'static>>,
    target: &Value<'js>,
) -> bool {
    entry
        .clone()
        .restore(ctx)
        .map(|restored| restored.into_value() == *target)
        .unwrap_or(false)
}

fn handle_promise_rejection<'js>(
    rej_map: &Rc<RefCell<HashMap<usize, Vec<RejectionEntry>>>>,
    live: &Rc<RefCell<HashSet<usize>>>,
    ctx: &Ctx<'js>,
    promise: Value<'js>,
    reason: Value<'js>,
    is_handled: bool,
) {
    let key = ctx.as_raw().as_ptr() as usize;
    if !live.borrow().contains(&key) {
        return;
    }
    let mut map = rej_map.borrow_mut();
    if is_handled {
        if let Some(list) = map.get_mut(&key) {
            list.retain(|(p, _)| !matches_promise(ctx, p, &promise));
        }
    } else if let Some(p) = promise.into_promise() {
        map.entry(key)
            .or_default()
            .push((Persistent::save(ctx, p), Persistent::save(ctx, reason)));
    }
}

fn cped_init<'js>(
    cped_map: &Rc<RefCell<HashMap<usize, CpedContext>>>,
    ctx: &Ctx<'js>,
    key: usize,
    promise: Value<'js>,
) {
    let handles = {
        let guard = cped_map.borrow();
        guard.get(&key).and_then(|c| {
            let cur = c.current.clone()?;
            let (wm, _, wm_set) = c.wm_handles(ctx)?;
            Some((wm, wm_set, cur))
        })
    };
    if let Some((wm, wm_set, cur)) = handles {
        if let Ok(val) = cur.restore(ctx) {
            let _ = wm_set.call::<_, Value<'_>>((rquickjs::function::This(wm), promise, val));
        }
    }
}

fn cped_lookup<'js>(
    cped_map: &Rc<RefCell<HashMap<usize, CpedContext>>>,
    ctx: &Ctx<'js>,
    key: usize,
    promise: Value<'js>,
) -> Option<Persistent<Value<'static>>> {
    let (wm, wm_get) = {
        let guard = cped_map.borrow();
        let c = guard.get(&key)?;
        let (wm, wm_get, _) = c.wm_handles(ctx)?;
        (wm, wm_get)
    };
    let got: Value<'_> = wm_get.call((rquickjs::function::This(wm), promise)).ok()?;
    (!got.is_undefined()).then(|| Persistent::save(ctx, got))
}

fn cped_before<'js>(
    cped_map: &Rc<RefCell<HashMap<usize, CpedContext>>>,
    ctx: &Ctx<'js>,
    key: usize,
    promise: Value<'js>,
) {
    let restored = cped_lookup(cped_map, ctx, key, promise);
    let mut guard = cped_map.borrow_mut();
    if let Some(c) = guard.get_mut(&key) {
        let prev = c.current.take();
        c.stack.push(prev);
        c.current = restored;
    }
}

fn cped_after(cped_map: &Rc<RefCell<HashMap<usize, CpedContext>>>, key: usize) {
    let mut guard = cped_map.borrow_mut();
    if let Some(c) = guard.get_mut(&key) {
        c.current = c.stack.pop().flatten();
    }
}
