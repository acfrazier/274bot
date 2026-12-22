//! Chrome state and the JS-side paint stores. The singleton store is one JS
//! `Map`; every other owner's store lives in a `WeakMap`. The `stateNew`,
//! `stateGet` and `stateSet` ops read and write them.

use super::js::{js_property, js_string, js_string_arg};
use super::{CHATBOX_H, DEFAULT_CHAR_W, LINE, PAD};
use crate::js_engine::{CallArgs, FnVal, Obj, RootFn, RootObj, Scope, Val};
use crate::runtime::v8_runtime::Runtime;
use std::cell::RefCell;
use std::rc::Rc;

thread_local! {
    pub(super) static STATE: RefCell<ChromeState> = RefCell::new(ChromeState::default());
}

pub(super) struct PaintChromeShapes {
    pub(super) state_store_weak_map_ctor: RootFn,
    pub(super) state_store_get: RootFn,
    pub(super) state_store_set: RootFn,
    pub(super) map_get: RootFn,
    pub(super) map_set: RootFn,
    pub(super) state_stores: RefCell<RootObj>,
    /// The singleton paint store: one JS `Map` that holds every chrome key and
    /// backs the exported `paintState`. Created with the context, replaced on
    /// reset.
    pub(super) chrome_store: RefCell<RootObj>,
    /// The exported `paintState` owner, recorded when the shim calls `stateNew`.
    pub(super) singleton_owner: RefCell<Option<RootObj>>,
}

#[derive(Default)]
pub(super) struct ChromeState {
    pub(super) pending_store: Vec<(String, String)>,
    pub(super) reset_instance_stores: bool,
    pub(super) dock_h: i32,
    pub(super) consumed: i32,
    pub(super) panel: PanelRect,
    pub(super) body_x: f64,
    pub(super) char_w: f64,
    pub(super) collapsed: bool,
}

#[derive(Clone, Copy)]
pub(super) struct PanelRect {
    pub(super) y: f64,
    pub(super) w: f64,
    pub(super) h: f64,
}

impl Default for PanelRect {
    fn default() -> Self {
        Self {
            y: 345.0,
            w: 506.0,
            h: CHATBOX_H as f64,
        }
    }
}

impl ChromeState {
    pub(super) fn reset_store(&mut self) {
        self.pending_store.clear();
        self.reset_instance_stores = true;
        self.consumed = 0;
        self.dock_h = CHATBOX_H;
        self.panel = PanelRect::default();
        self.body_x = PAD;
        self.char_w = DEFAULT_CHAR_W;
        self.collapsed = false;
    }

    pub(super) fn begin(
        &mut self,
        scope: &Scope<'_>,
        panel: PanelRect,
        char_w: f64,
    ) -> Result<(), String> {
        self.panel = panel;
        self.dock_h = panel.h.trunc().clamp(0.0, f64::from(i32::MAX)) as i32;
        self.consumed = 0;
        self.body_x = PAD;
        self.char_w = char_w;
        self.collapsed = chrome_get(scope, "paint:collapsed")?.is_some_and(|value| value == "1");
        Ok(())
    }

    pub(super) fn rows_left(&self) -> i32 {
        let remain = self.dock_h.saturating_sub(self.consumed);
        (remain / LINE).max(0)
    }

    pub(super) fn consume(&mut self, px: i32) {
        self.consumed = self.consumed.saturating_add(px.max(0));
    }

    /// Batched body rows: one crossing spends `count` recorded lines.
    pub(super) fn consume_lines(&mut self, count: i64) {
        let px = count.max(0).saturating_mul(i64::from(LINE));
        self.consume(px.clamp(0, i64::from(i32::MAX)) as i32);
    }

    pub(super) fn cols(&self) -> i32 {
        if self.char_w <= 0.0 {
            return 0;
        }
        ((self.panel.w - self.body_x + PAD - PAD * 2.0) / self.char_w)
            .floor()
            .max(0.0) as i32
    }

    pub(super) fn resolve(
        &self,
        scope: &Scope<'_>,
        key: &str,
        names: &[String],
    ) -> Result<String, String> {
        if let Some(stored) = chrome_get(scope, key)? {
            if names.iter().any(|name| name == &stored) {
                return Ok(stored);
            }
        }
        Ok(names.first().cloned().unwrap_or_default())
    }

    pub(super) fn resolve_rail(
        &self,
        scope: &Scope<'_>,
        key: &str,
        names: &[String],
    ) -> Result<String, String> {
        if names.is_empty() {
            return Ok(chrome_get(scope, key)?.unwrap_or_default());
        }
        self.resolve(scope, key, names)
    }
}

/// The context-slot shape cache built by `build_shapes`.
pub(super) fn shape_cache(scope: &Scope<'_>) -> Result<Rc<PaintChromeShapes>, String> {
    crate::runtime::v8_runtime::slot::<PaintChromeShapes>(scope)
        .ok_or_else(|| "paint chrome object shape cache is not installed".to_string())
}

fn open_obj<'js>(scope: &Scope<'js>, root: &RootObj, what: &str) -> Result<Obj<'js>, String> {
    root.open(scope)
        .ok_or_else(|| format!("paint chrome {what} is gone"))
}

fn open_fn<'js>(scope: &Scope<'js>, root: &RootFn, what: &str) -> Result<FnVal<'js>, String> {
    root.open(scope)
        .ok_or_else(|| format!("paint chrome {what} is gone"))
}

fn new_store<'js>(scope: &Scope<'js>) -> Result<Obj<'js>, String> {
    scope
        .new_map()
        .map_err(|_| "paint state map allocation failed".to_string())?
        .into_val()
        .as_obj()
        .ok_or_else(|| "paint state map allocation failed".to_string())
}

/// `Map.prototype.get` on `store`, from the methods captured at install.
fn map_get<'js>(
    scope: &Scope<'js>,
    shapes: &PaintChromeShapes,
    store: &Obj<'js>,
    key: Val<'js>,
) -> Result<Val<'js>, String> {
    open_fn(scope, &shapes.map_get, "map get")?
        .call(scope, store.as_val(), &[key])
        .map_err(|_| "paint state map get failed".to_string())
}

/// `Map.prototype.set` on `store`, from the methods captured at install.
fn map_set<'js>(
    scope: &Scope<'js>,
    shapes: &PaintChromeShapes,
    store: &Obj<'js>,
    key: Val<'js>,
    value: Val<'js>,
) -> Result<(), String> {
    open_fn(scope, &shapes.map_set, "map set")?
        .call(scope, store.as_val(), &[key, value])
        .map(|_| ())
        .map_err(|_| "paint state map set failed".to_string())
}

/// The exported singleton's owner, recorded at `stateNew`.
fn singleton_owner<'js>(
    scope: &Scope<'js>,
    shapes: &PaintChromeShapes,
) -> Result<Option<Obj<'js>>, String> {
    shapes
        .singleton_owner
        .borrow()
        .as_ref()
        .map(|owner| open_obj(scope, owner, "singleton owner"))
        .transpose()
}

/// The singleton paint store. Every chrome key lives here, and the exported
/// `paintState` reads and writes the same map, so the heap cap bounds it.
fn chrome_store<'js>(scope: &Scope<'js>, shapes: &PaintChromeShapes) -> Result<Obj<'js>, String> {
    open_obj(scope, &shapes.chrome_store.borrow(), "store")
}

/// The store for one owner: the chrome store for the recorded singleton,
/// otherwise the owner's own map in the WeakMap.
fn owner_store<'js>(
    scope: &Scope<'js>,
    owner: &Val<'js>,
    create: bool,
) -> Result<Option<Obj<'js>>, String> {
    let shapes = shape_cache(scope)?;
    if let Some(singleton) = singleton_owner(scope, &shapes)? {
        if owner.strict_equals(&singleton.as_val()) {
            return Ok(Some(chrome_store(scope, &shapes)?));
        }
    }
    paint_state_store(scope, &shapes, owner, create)
}

/// Read one singleton key. The store is the JS `Map` that `paintState.get` and
/// `paintState.set` use, so the heap cap bounds it.
pub(super) fn chrome_get(scope: &Scope<'_>, key: &str) -> Result<Option<String>, String> {
    let shapes = shape_cache(scope)?;
    let store = chrome_store(scope, &shapes)?;
    let key = js_string(scope, key)?;
    let value = map_get(scope, &shapes, &store, key)?;
    if value.is_undefined() {
        Ok(None)
    } else {
        Ok(Some(js_string_arg(scope, &value)))
    }
}

pub(super) fn chrome_set(scope: &Scope<'_>, key: &str, value: &str) -> Result<(), String> {
    let shapes = shape_cache(scope)?;
    let store = chrome_store(scope, &shapes)?;
    let key = js_string(scope, key)?;
    let value = js_string(scope, value)?;
    map_set(scope, &shapes, &store, key, value)
}

/// Host paint selections wait for a scope; apply them before the call that
/// reads the store.
pub(super) fn apply_pending_store_selections(scope: &Scope<'_>) -> Result<(), String> {
    let pending = STATE.with(|s| std::mem::take(&mut s.borrow_mut().pending_store));
    for (key, name) in pending {
        chrome_set(scope, &key, &name)?;
    }
    Ok(())
}

/// Builds the shape cache installed into the context slot.
pub(super) fn build_shapes(runtime: &mut Runtime) -> Result<Rc<PaintChromeShapes>, String> {
    runtime.with_scope(|scope| {
        let global = scope.global().into_val();
        let WeakMapFns {
            ctor: weak_map_ctor,
            get: state_store_get,
            set: state_store_set,
        } = weak_map_functions(scope, &global)?;
        let state_stores = new_state_store_weak_map(scope, &weak_map_ctor)?;
        let (map_get, map_set) = map_functions(scope, &global)?;
        let chrome_store = new_store(scope)?;
        Ok(Rc::new(PaintChromeShapes {
            state_store_weak_map_ctor: RootFn::new(scope, weak_map_ctor),
            state_store_get: RootFn::new(scope, state_store_get),
            state_store_set: RootFn::new(scope, state_store_set),
            map_get: RootFn::new(scope, map_get),
            map_set: RootFn::new(scope, map_set),
            state_stores: RefCell::new(RootObj::new(scope, state_stores)),
            chrome_store: RefCell::new(RootObj::new(scope, chrome_store)),
            singleton_owner: RefCell::new(None),
        }))
    })
}

/// The `WeakMap` constructor and its `get` and `set` methods.
struct WeakMapFns<'js> {
    ctor: FnVal<'js>,
    get: FnVal<'js>,
    set: FnVal<'js>,
}

/// A method of `global[ctor_name].prototype`.
fn prototype_method<'js>(
    scope: &Scope<'js>,
    global: &Val<'js>,
    ctor_name: &str,
    method: &str,
) -> Result<FnVal<'js>, String> {
    let ctor = js_property(scope, global, ctor_name)?;
    let prototype = js_property(scope, &ctor, "prototype")?;
    js_property(scope, &prototype, method)?
        .as_fn()
        .ok_or_else(|| format!("paint state {ctor_name} {method} method"))
}

fn weak_map_functions<'js>(
    scope: &Scope<'js>,
    global: &Val<'js>,
) -> Result<WeakMapFns<'js>, String> {
    let ctor = js_property(scope, global, "WeakMap")?
        .as_fn()
        .ok_or_else(|| "paint state weak map constructor".to_string())?;
    Ok(WeakMapFns {
        ctor,
        get: prototype_method(scope, global, "WeakMap", "get")?,
        set: prototype_method(scope, global, "WeakMap", "set")?,
    })
}

/// `Map.prototype.get` and `Map.prototype.set`.
fn map_functions<'js>(
    scope: &Scope<'js>,
    global: &Val<'js>,
) -> Result<(FnVal<'js>, FnVal<'js>), String> {
    Ok((
        prototype_method(scope, global, "Map", "get")?,
        prototype_method(scope, global, "Map", "set")?,
    ))
}

fn new_state_store_weak_map<'js>(
    scope: &Scope<'js>,
    constructor: &FnVal<'js>,
) -> Result<Obj<'js>, String> {
    constructor
        .construct(scope, &[])
        .ok()
        .and_then(|instance| instance.as_obj())
        .ok_or_else(|| "paint state weak map allocation failed".to_string())
}

pub(super) fn apply_pending_state_store_reset(scope: &Scope<'_>) -> Result<(), String> {
    let pending = STATE.with(|s| std::mem::take(&mut s.borrow_mut().reset_instance_stores));
    if !pending {
        return Ok(());
    }
    let shapes = shape_cache(scope)?;
    let constructor = open_fn(
        scope,
        &shapes.state_store_weak_map_ctor,
        "weak map constructor",
    )?;
    let state_stores = new_state_store_weak_map(scope, &constructor)?;
    *shapes.state_stores.borrow_mut() = RootObj::new(scope, state_stores);
    let store = new_store(scope)?;
    *shapes.chrome_store.borrow_mut() = RootObj::new(scope, store);
    Ok(())
}

fn paint_state_store<'js>(
    scope: &Scope<'js>,
    shapes: &PaintChromeShapes,
    owner: &Val<'js>,
    create: bool,
) -> Result<Option<Obj<'js>>, String> {
    let owner = owner
        .as_obj()
        .ok_or_else(|| "paint state owner is not an object".to_string())?;
    let weak_map = open_obj(scope, &shapes.state_stores.borrow(), "state stores")?;
    let get = open_fn(scope, &shapes.state_store_get, "weak map get")?;
    let store = get
        .call(scope, weak_map.as_val(), &[owner.as_val()])
        .map_err(|_| "paint state weak map get failed".to_string())?;
    if store.is_undefined() {
        if !create {
            return Ok(None);
        }
        let store = new_store(scope)?;
        let set = open_fn(scope, &shapes.state_store_set, "weak map set")?;
        set.call(scope, weak_map.as_val(), &[owner.as_val(), store.as_val()])
            .map_err(|_| "paint state weak map set failed".to_string())?;
        return Ok(Some(store));
    }
    store
        .as_obj()
        .map(Some)
        .ok_or_else(|| "paint state owner has an invalid store".to_string())
}

/// The `paintState` ops: `stateNew`, `stateGet` and `stateSet`.
pub(super) fn state_op<'js>(
    scope: &Scope<'js>,
    op: &str,
    args: &CallArgs<'js>,
) -> Result<Val<'js>, String> {
    match op {
        "stateNew" => state_new(scope, args),
        "stateGet" => state_get(scope, args),
        "stateSet" => state_set(scope, args),
        other => Err(format!("unknown paint state op {other}")),
    }
}

fn state_new<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> Result<Val<'js>, String> {
    let owner = args
        .get(scope, 1)
        .as_obj()
        .ok_or_else(|| "paint state owner is not an object".to_string())?;
    let shapes = shape_cache(scope)?;
    if args.get(scope, 2).is_truthy() {
        *shapes.singleton_owner.borrow_mut() = Some(RootObj::new(scope, owner));
    } else {
        let weak_map = open_obj(scope, &shapes.state_stores.borrow(), "state stores")?;
        let set = open_fn(scope, &shapes.state_store_set, "weak map set")?;
        let store = new_store(scope)?;
        set.call(scope, weak_map.as_val(), &[owner.as_val(), store.as_val()])
            .map_err(|_| "paint state weak map set failed".to_string())?;
    }
    Ok(scope.undefined())
}

fn state_get<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> Result<Val<'js>, String> {
    let key_text = js_string_arg(scope, &args.get(scope, 2));
    let Some(store) = owner_store(scope, &args.get(scope, 1), false)? else {
        return Ok(args.get(scope, 3));
    };
    let shapes = shape_cache(scope)?;
    let key = js_string(scope, &key_text)?;
    let value = map_get(scope, &shapes, &store, key)?;
    if value.is_undefined() {
        Ok(args.get(scope, 3))
    } else {
        Ok(value)
    }
}

fn state_set<'js>(scope: &Scope<'js>, args: &CallArgs<'js>) -> Result<Val<'js>, String> {
    let key_text = js_string_arg(scope, &args.get(scope, 2));
    let value_text = js_string_arg(scope, &args.get(scope, 3));
    let store = owner_store(scope, &args.get(scope, 1), true)?
        .ok_or_else(|| "paint state store was not created".to_string())?;
    let shapes = shape_cache(scope)?;
    let key = js_string(scope, &key_text)?;
    let value = js_string(scope, &value_text)?;
    map_set(scope, &shapes, &store, key, value)?;
    Ok(scope.undefined())
}
