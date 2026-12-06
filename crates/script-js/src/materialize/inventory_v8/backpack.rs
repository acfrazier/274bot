//! The backpack, equipment and capacity reads: the posted snapshot rows and
//! the snapshot-array shape the backpack exports read.

use super::*;

pub(super) fn backpack_snapshot_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: &[ItemRow],
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let array = v8::Array::new(scope, rows.len() as i32);
    for (index, row) in rows.iter().enumerate() {
        let snapshot = backpack_snapshot(scope, row)?;
        create_index(scope, array, index as u32, snapshot)?;
    }
    Ok(array.into())
}

fn backpack_snapshot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: &ItemRow,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let slot = row
        .slot
        .ok_or_else(|| cb::not_impl(scope, "backpackSnapshots"))?;
    let com_id = row
        .component_id
        .ok_or_else(|| cb::not_impl(scope, "backpackSnapshots"))?;
    let slot = cb::num(scope, f64::from(slot));
    let id = cb::num(scope, f64::from(row.id));
    let name = match row.name.as_deref() {
        Some(name) => cb::string(scope, name),
        None => v8::null(scope).into(),
    };
    let count = cb::num(scope, f64::from(row.count));
    let noted = v8::Boolean::new(scope, row.noted).into();
    let ops = op_names(scope, row)?;
    let com_id = cb::num(scope, f64::from(com_id));
    cb::object(
        scope,
        &[
            ("slot", slot),
            ("id", id),
            ("name", name),
            ("count", count),
            ("noted", noted),
            ("ops", ops.into()),
            ("comId", com_id),
        ],
    )
}

fn op_names<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: &ItemRow,
) -> cb::JsResult<'s, v8::Local<'s, v8::Array>> {
    let ops = v8::Array::new(scope, row.ops.len() as i32);
    for (op_index, op) in row.ops.iter().enumerate() {
        let op = cb::string(scope, op.as_ref());
        create_index(scope, ops, op_index as u32, op)?;
    }
    Ok(ops)
}

pub(super) fn backpack_rows<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    observed::with(|scene| backpack_rows_in(scope, scene))
}

fn backpack_rows_in<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    scene: &observed::Scene,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let view = scene.since_login();
    let bank_open = view
        .bank_open()
        .ok_or_else(|| cb::not_impl(scope, "backpackSnapshots"))?;
    if bank_open {
        let rows = view
            .bank_side()
            .ok_or_else(|| cb::not_impl(scope, "backpackSnapshots"))?;
        let side_root = view.side_modal_id().unwrap_or(-1);
        let side = side_observation(true, side_root, rows)
            .ok_or_else(|| cb::not_impl(scope, "backpackSnapshots"))?;
        backpack_snapshot_array(scope, side)
    } else {
        let rows = view
            .inv()
            .ok_or_else(|| cb::not_impl(scope, "backpackSnapshots"))?;
        backpack_snapshot_array(scope, rows)
    }
}

pub(super) fn posted_snapshot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let global = scope.get_current_context().global(scope);
    let host = cb::get(scope, global.into(), "__rs2b0t_host")?;
    let host = if cb::truthy(scope, host) {
        host
    } else {
        v8::Object::new(scope).into()
    };
    let snapshot = cb::get(scope, host, "snapshot")?;
    Ok(if cb::truthy(scope, snapshot) {
        snapshot
    } else {
        v8::Object::new(scope).into()
    })
}

pub(super) fn posted_rows<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    field: &str,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let snapshot = posted_snapshot(scope)?;
    let rows = cb::get(scope, snapshot, field)?;
    Ok(if cb::truthy(scope, rows) {
        rows
    } else {
        v8::Array::new(scope, 0).into()
    })
}

pub(super) fn inventory_rows<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    posted_rows(scope, "inv")
}

pub(super) fn equipment_rows<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    posted_rows(scope, "equipment")
}

pub(super) fn backpack_capacity<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let bank_open = observed::with(|scene| scene.since_login().bank_open())
        .ok_or_else(|| cb::not_impl(scope, "backpackCapacity"))?;
    if bank_open {
        return Ok(cb::num(scope, 28.0));
    }
    let host_size = cb::get(scope, host, "invSize")?;
    if host_size.is_number() {
        return Ok(host_size);
    }
    observed::with(|scene| {
        let size = scene.since_login().inv_size().unwrap_or_default();
        Ok(cb::num(scope, f64::from(size)))
    })
}

pub(super) fn inventory_capacity<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host: v8::Local<'s, v8::Value>,
) -> cb::JsResult<'s, v8::Local<'s, v8::Value>> {
    let host_size = cb::get(scope, host, "invSize")?;
    if host_size.is_number() {
        return cb::get(scope, host, "invSize");
    }
    let snapshot = posted_snapshot(scope)?;
    let size = cb::get(scope, snapshot, "inv_size")?;
    if size.is_number() {
        let snapshot = posted_snapshot(scope)?;
        cb::get(scope, snapshot, "inv_size")
    } else {
        Ok(cb::num(scope, 0.0))
    }
}
