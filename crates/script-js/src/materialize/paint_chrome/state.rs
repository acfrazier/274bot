//! Chrome state and the V8-side paint stores. The singleton store is one V8
//! `Map`; every other owner's store lives in a `WeakMap`. The `stateNew`,
//! `stateGet` and `stateSet` ops read and write them.

use super::js::{js_property, js_string, js_string_arg};
use super::{CHATBOX_H, DEFAULT_CHAR_W, LINE, PAD};
use crate::runtime::v8_runtime::Runtime;
use std::cell::RefCell;
use std::rc::Rc;

thread_local! {
    pub(super) static STATE: RefCell<ChromeState> = RefCell::new(ChromeState::default());
}

pub(super) struct PaintChromeShapes {
    pub(super) stepper_button: v8::Global<v8::ObjectTemplate>,
    pub(super) lowercase_method_key: v8::Global<v8::String>,
    pub(super) state_store_weak_map_ctor: v8::Global<v8::Function>,
    pub(super) state_store_get: v8::Global<v8::Function>,
    pub(super) state_store_set: v8::Global<v8::Function>,
    pub(super) state_stores: RefCell<v8::Global<v8::Object>>,
    /// The singleton paint store: one V8 `Map` that holds every chrome key and
    /// backs the exported `paintState`. Created with the isolate, replaced on
    /// reset.
    pub(super) chrome_store: RefCell<v8::Global<v8::Map>>,
    /// The exported `paintState` owner, recorded when the shim calls `stateNew`.
    pub(super) singleton_owner: RefCell<Option<v8::Global<v8::Object>>>,
}

#[derive(Default)]
pub(super) struct ChromeState {
    // Every paint store lives in the V8 heap: the singleton in `chrome_store`,
    // other owners in the `WeakMap`, so the isolate's heap cap bounds them.
    // Host paint selections wait here until the next chrome call can reach a
    // handle scope.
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
        scope: &mut v8::PinScope,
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
        scope: &mut v8::PinScope,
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
        scope: &mut v8::PinScope,
        key: &str,
        names: &[String],
    ) -> Result<String, String> {
        if names.is_empty() {
            return Ok(chrome_get(scope, key)?.unwrap_or_default());
        }
        self.resolve(scope, key, names)
    }
}

/// The isolate-slot shape cache built by `build_shapes`.
pub(super) fn shape_cache(scope: &mut v8::PinScope) -> Result<Rc<PaintChromeShapes>, String> {
    scope
        .get_slot::<Rc<PaintChromeShapes>>()
        .cloned()
        .ok_or_else(|| "paint chrome object shape cache is not installed".to_string())
}

/// The exported singleton's owner, recorded at `stateNew`.
fn singleton_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<Option<v8::Local<'s, v8::Object>>, String> {
    let shapes = shape_cache(scope)?;
    let owner = shapes
        .singleton_owner
        .borrow()
        .as_ref()
        .map(|owner| v8::Local::new(scope, owner));
    Ok(owner)
}

/// The singleton paint store. Every chrome key lives here, and the exported
/// `paintState` reads and writes the same map, so the V8 heap cap bounds it.
fn chrome_store<'s>(scope: &mut v8::PinScope<'s, '_>) -> Result<v8::Local<'s, v8::Map>, String> {
    let shapes = shape_cache(scope)?;
    let store = v8::Local::new(scope, &*shapes.chrome_store.borrow());
    Ok(store)
}

/// The store for one owner: the chrome store for the recorded singleton,
/// otherwise the owner's own map in the WeakMap.
fn owner_store<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Value>,
    create: bool,
) -> Result<Option<v8::Local<'s, v8::Map>>, String> {
    if let Some(singleton) = singleton_owner(scope)? {
        if owner.strict_equals(singleton.into()) {
            return Ok(Some(chrome_store(scope)?));
        }
    }
    paint_state_store(scope, owner, create)
}

/// Read one singleton key. The store is the V8 `Map` that `paintState.get` and
/// `paintState.set` use, so the heap cap bounds it.
pub(super) fn chrome_get(scope: &mut v8::PinScope, key: &str) -> Result<Option<String>, String> {
    let store = chrome_store(scope)?;
    let key = js_string(scope, key)?;
    let value = store
        .get(scope, key)
        .ok_or_else(|| "paint state map get failed".to_string())?;
    if value.is_undefined() {
        Ok(None)
    } else {
        Ok(Some(js_string_arg(scope, value)))
    }
}

pub(super) fn chrome_set(scope: &mut v8::PinScope, key: &str, value: &str) -> Result<(), String> {
    let store = chrome_store(scope)?;
    let key = js_string(scope, key)?;
    let value = js_string(scope, value)?;
    store
        .set(scope, key, value)
        .ok_or_else(|| "paint state map set failed".to_string())?;
    Ok(())
}

/// Host paint selections wait for a handle scope; apply them before the call
/// that reads the store.
pub(super) fn apply_pending_store_selections(scope: &mut v8::PinScope) -> Result<(), String> {
    let pending = STATE.with(|s| std::mem::take(&mut s.borrow_mut().pending_store));
    for (key, name) in pending {
        chrome_set(scope, &key, &name)?;
    }
    Ok(())
}

fn object_template(
    scope: &mut v8::PinScope,
    fields: &[&str],
) -> Result<v8::Global<v8::ObjectTemplate>, String> {
    let template = v8::ObjectTemplate::new(scope);
    let placeholder: v8::Local<v8::Data> = v8::undefined(scope).into();
    for field in fields {
        let key =
            v8::String::new_from_utf8(scope, field.as_bytes(), v8::NewStringType::Internalized)
                .ok_or_else(|| format!("paint chrome object shape key `{field}`"))?;
        template.set(key.into(), placeholder);
    }
    Ok(v8::Global::new(scope, template))
}

/// Builds the shape cache installed into the isolate slot.
pub(super) fn build_shapes(runtime: &mut Runtime) -> Result<Rc<PaintChromeShapes>, String> {
    crate::runtime::v8_runtime::scope!(scope, runtime);
    let global = scope.get_current_context().global(scope);
    let lowercase_method_key =
        v8::String::new_from_utf8(scope, b"toLowerCase", v8::NewStringType::Internalized)
            .ok_or_else(|| "paint stepper lowercase key".to_string())?;
    let WeakMapFns {
        ctor: weak_map_ctor,
        get: state_store_get,
        set: state_store_set,
    } = weak_map_functions(scope, global)?;
    let state_stores = new_state_store_weak_map(scope, weak_map_ctor)?;
    let chrome_store = v8::Map::new(scope);
    Ok(Rc::new(PaintChromeShapes {
        stepper_button: object_template(scope, &["id", "label"])?,
        lowercase_method_key: v8::Global::new(scope, lowercase_method_key),
        state_store_weak_map_ctor: v8::Global::new(scope, weak_map_ctor),
        state_store_get: v8::Global::new(scope, state_store_get),
        state_store_set: v8::Global::new(scope, state_store_set),
        state_stores: RefCell::new(v8::Global::new(scope, state_stores)),
        chrome_store: RefCell::new(v8::Global::new(scope, chrome_store)),
        singleton_owner: RefCell::new(None),
    }))
}

/// The `WeakMap` constructor and its `get`/`set` methods from the global.
/// The `WeakMap` constructor and its `get` and `set` methods.
struct WeakMapFns<'s> {
    ctor: v8::Local<'s, v8::Function>,
    get: v8::Local<'s, v8::Function>,
    set: v8::Local<'s, v8::Function>,
}

fn weak_map_functions<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
) -> Result<WeakMapFns<'s>, String> {
    let weak_map_ctor =
        v8::Local::<v8::Function>::try_from(js_property(scope, global.into(), "WeakMap")?)
            .map_err(|_| "paint state weak map constructor".to_string())?;
    let weak_map_prototype = js_property(scope, weak_map_ctor.into(), "prototype")?
        .to_object(scope)
        .ok_or_else(|| "paint state weak map prototype".to_string())?;
    let state_store_get =
        v8::Local::<v8::Function>::try_from(js_property(scope, weak_map_prototype.into(), "get")?)
            .map_err(|_| "paint state weak map get method".to_string())?;
    let state_store_set =
        v8::Local::<v8::Function>::try_from(js_property(scope, weak_map_prototype.into(), "set")?)
            .map_err(|_| "paint state weak map set method".to_string())?;
    Ok(WeakMapFns {
        ctor: weak_map_ctor,
        get: state_store_get,
        set: state_store_set,
    })
}

fn new_state_store_weak_map<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    constructor: v8::Local<'s, v8::Function>,
) -> Result<v8::Local<'s, v8::Object>, String> {
    constructor
        .new_instance(scope, &[])
        .ok_or_else(|| "paint state weak map allocation failed".to_string())
}

pub(super) fn apply_pending_state_store_reset(scope: &mut v8::PinScope) -> Result<(), String> {
    let pending = STATE.with(|s| std::mem::take(&mut s.borrow_mut().reset_instance_stores));
    if !pending {
        return Ok(());
    }
    let shapes = shape_cache(scope)?;
    let constructor = v8::Local::new(scope, &shapes.state_store_weak_map_ctor);
    let state_stores = new_state_store_weak_map(scope, constructor)?;
    *shapes.state_stores.borrow_mut() = v8::Global::new(scope, state_stores);
    let store = v8::Map::new(scope);
    *shapes.chrome_store.borrow_mut() = v8::Global::new(scope, store);
    Ok(())
}

fn paint_state_store<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Value>,
    create: bool,
) -> Result<Option<v8::Local<'s, v8::Map>>, String> {
    let owner = v8::Local::<v8::Object>::try_from(owner)
        .map_err(|_| "paint state owner is not an object".to_string())?;
    let shapes = shape_cache(scope)?;
    let weak_map = {
        let state_stores = shapes.state_stores.borrow();
        v8::Local::new(scope, &*state_stores)
    };
    let get = v8::Local::new(scope, &shapes.state_store_get);
    let store = get
        .call(scope, weak_map.into(), &[owner.into()])
        .ok_or_else(|| "paint state weak map get failed".to_string())?;
    if store.is_undefined() {
        if !create {
            return Ok(None);
        }
        let store = v8::Map::new(scope);
        let set = v8::Local::new(scope, &shapes.state_store_set);
        set.call(scope, weak_map.into(), &[owner.into(), store.into()])
            .ok_or_else(|| "paint state weak map set failed".to_string())?;
        return Ok(Some(store));
    }
    v8::Local::<v8::Map>::try_from(store)
        .map(Some)
        .map_err(|_| "paint state owner has an invalid store".to_string())
}

/// The `paintState` ops: `stateNew`, `stateGet` and `stateSet`.
pub(super) fn state_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    op: &str,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    match op {
        "stateNew" => state_new(scope, args),
        "stateGet" => state_get(scope, args),
        "stateSet" => state_set(scope, args),
        other => Err(format!("unknown paint state op {other}")),
    }
}

fn state_new<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let owner = v8::Local::<v8::Object>::try_from(args.get(1))
        .map_err(|_| "paint state owner is not an object".to_string())?;
    let shapes = shape_cache(scope)?;
    if args.get(2).boolean_value(scope) {
        *shapes.singleton_owner.borrow_mut() = Some(v8::Global::new(scope, owner));
    } else {
        let weak_map = v8::Local::new(scope, &*shapes.state_stores.borrow());
        let set = v8::Local::new(scope, &shapes.state_store_set);
        let store = v8::Map::new(scope);
        set.call(scope, weak_map.into(), &[owner.into(), store.into()])
            .ok_or_else(|| "paint state weak map set failed".to_string())?;
    }
    Ok(v8::undefined(scope).into())
}

fn state_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let key_text = js_string_arg(scope, args.get(2));
    let Some(store) = owner_store(scope, args.get(1), false)? else {
        return Ok(args.get(3));
    };
    let key = js_string(scope, &key_text)?;
    let value = store
        .get(scope, key)
        .ok_or_else(|| "paint state map get failed".to_string())?;
    if value.is_undefined() {
        Ok(args.get(3))
    } else {
        Ok(value)
    }
}

fn state_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let key_text = js_string_arg(scope, args.get(2));
    let value_text = js_string_arg(scope, args.get(3));
    let store = owner_store(scope, args.get(1), true)?
        .ok_or_else(|| "paint state store was not created".to_string())?;
    let key = js_string(scope, &key_text)?;
    let value = js_string(scope, &value_text)?;
    store
        .set(scope, key, value)
        .ok_or_else(|| "paint state map set failed".to_string())?;
    Ok(v8::undefined(scope).into())
}
