//! The native event batch: each event becomes `{type, payload}`, and the batch is queued for
//! the compat runner's per-tick flush.

use super::fields::*;
use crate::materialize::js_values::js_string;
use crate::runtime::v8_runtime::Runtime;

fn native_event_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ev: &crate::scene::events::NativeEvent,
) -> Result<v8::Local<'s, v8::Value>, String> {
    use crate::scene::events::NativeEvent;
    let wrapped = v8::Object::new(scope);
    let type_name = js_string(scope, ev.type_name())?;
    set(scope, wrapped, "type", type_name)?;
    let payload = v8::Object::new(scope);
    match ev {
        NativeEvent::ChatMessage {
            type_,
            username,
            text,
        } => chat_message_payload(scope, payload, *type_, username.as_deref(), text)?,
        NativeEvent::SkillXp {
            skill,
            name,
            xp,
            delta,
        } => skill_xp_payload(scope, payload, *skill, name, *xp, *delta)?,
        NativeEvent::SkillLevel {
            skill,
            name,
            level,
            previous,
        } => skill_level_payload(scope, payload, *skill, name, *level, *previous)?,
        NativeEvent::ScriptFinish { reason } => set_str(scope, payload, "reason", reason)?,
        NativeEvent::InventoryChanged {
            slot,
            id,
            name,
            count,
            previous_id,
            previous_count,
        } => {
            inventory_slot_payload(scope, payload, *slot, *id, name.as_deref())?;
            inventory_count_payload(scope, payload, *count, *previous_id, *previous_count)?;
        }
    }
    set(scope, wrapped, "payload", payload.into())?;
    Ok(wrapped.into())
}

/// A chat line: its type, its speaker (undefined when unnamed) and its text.
fn chat_message_payload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    payload: v8::Local<'s, v8::Object>,
    type_: i32,
    username: Option<&str>,
    text: &str,
) -> Result<(), String> {
    set_num(scope, payload, "type", type_ as f64)?;
    match username {
        Some(name) => set_str(scope, payload, "username", name)?,
        None => {
            let value = v8::undefined(scope).into();
            set(scope, payload, "username", value)?;
        }
    }
    set_str(scope, payload, "text", text)
}

/// A skill's experience gain.
fn skill_xp_payload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    payload: v8::Local<'s, v8::Object>,
    skill: i32,
    name: &str,
    xp: i32,
    delta: i32,
) -> Result<(), String> {
    set_num(scope, payload, "skill", skill as f64)?;
    set_str(scope, payload, "name", name)?;
    set_num(scope, payload, "xp", xp as f64)?;
    set_num(scope, payload, "delta", delta as f64)
}

/// A skill's level change.
fn skill_level_payload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    payload: v8::Local<'s, v8::Object>,
    skill: i32,
    name: &str,
    level: i32,
    previous: i32,
) -> Result<(), String> {
    set_num(scope, payload, "skill", skill as f64)?;
    set_str(scope, payload, "name", name)?;
    set_num(scope, payload, "level", level as f64)?;
    set_num(scope, payload, "previous", previous as f64)
}

/// An inventory slot's item: its slot, id and name (null when unnamed).
fn inventory_slot_payload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    payload: v8::Local<'s, v8::Object>,
    slot: i32,
    id: i32,
    name: Option<&str>,
) -> Result<(), String> {
    set_num(scope, payload, "slot", slot as f64)?;
    set_num(scope, payload, "id", id as f64)?;
    match name {
        Some(n) => set_str(scope, payload, "name", n)?,
        None => set_null(scope, payload, "name")?,
    }
    Ok(())
}

/// An inventory slot's count and the item it held before.
fn inventory_count_payload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    payload: v8::Local<'s, v8::Object>,
    count: i32,
    previous_id: i32,
    previous_count: i32,
) -> Result<(), String> {
    set_num(scope, payload, "count", count as f64)?;
    set_num(scope, payload, "previousId", previous_id as f64)?;
    set_num(scope, payload, "previousCount", previous_count as f64)
}

pub(in crate::runtime) fn dispatch_native_events(
    runtime: &mut Runtime,
    events: &[crate::scene::events::NativeEvent],
) -> Result<(), String> {
    if events.is_empty() {
        return Ok(());
    }
    {
        crate::runtime::v8_runtime::scope!(scope, runtime);
        let global = scope.get_current_context().global(scope);
        let arr = v8::Array::new(scope, events.len() as i32);
        for (i, ev) in events.iter().enumerate() {
            let obj = native_event_object(scope, ev)?;
            push_index(scope, arr, i, obj)?;
        }
        let key = js_string(scope, "__rs2b0t_native_event_batch")?;
        global
            .set(scope, key, arr.into())
            .ok_or_else(|| "v8 set batch failed".to_string())?;
    }
    // Append in a loop rather than with `q.push(...b)`: a large batch
    // must not become that many call arguments. The queue is capped at
    // 256 because its only drain is the compat runner's per-tick flush
    // — a flush that stalls must not grow the isolate heap without
    // bound. The oldest entries fall off first, matching the flush's
    // in-order drain.
    crate::materialize::lineage_v8::eval::<()>(
        runtime,
        "(() => {
    const b = globalThis.__rs2b0t_native_event_batch;
    globalThis.__rs2b0t_native_event_batch = null;
    const q = globalThis.__rs2b0t_pending_native_event_batch || (globalThis.__rs2b0t_pending_native_event_batch = []);
    for (let i = 0; i < b.length; i++) q.push(b[i]);
    if (q.length > 256) q.splice(0, q.length - 256);
})()",
    )
    .map_err(|e| format!("{e}"))
}
