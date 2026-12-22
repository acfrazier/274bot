//! The backpack, equipment and capacity reads: the posted snapshot rows and
//! the snapshot-array shape the backpack exports read.

use super::*;

pub(super) fn backpack_snapshot_array<'js>(
    scope: &Scope<'js>,
    rows: &[ItemRow],
) -> cb::JsResult<'js, Val<'js>> {
    let array = scope.new_array()?;
    for (index, row) in rows.iter().enumerate() {
        let snapshot = backpack_snapshot(scope, row)?;
        array.set(scope, index, snapshot)?;
    }
    Ok(array.into_val())
}

fn backpack_snapshot<'js>(scope: &Scope<'js>, row: &ItemRow) -> cb::JsResult<'js, Val<'js>> {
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
        None => scope.null(),
    };
    let count = cb::num(scope, f64::from(row.count));
    let noted = scope.bool(row.noted);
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
            ("ops", ops),
            ("comId", com_id),
        ],
    )
}

fn op_names<'js>(scope: &Scope<'js>, row: &ItemRow) -> cb::JsResult<'js, Val<'js>> {
    let ops = scope.new_array()?;
    for (op_index, op) in row.ops.iter().enumerate() {
        ops.set(scope, op_index, cb::string(scope, op.as_ref()))?;
    }
    Ok(ops.into_val())
}

pub(super) fn backpack_rows<'js>(scope: &Scope<'js>) -> cb::JsResult<'js, Val<'js>> {
    observed::with(|scene| backpack_rows_in(scope, scene))
}

fn backpack_rows_in<'js>(
    scope: &Scope<'js>,
    scene: &observed::Scene,
) -> cb::JsResult<'js, Val<'js>> {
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

pub(super) fn posted_snapshot<'js>(scope: &Scope<'js>) -> cb::JsResult<'js, Val<'js>> {
    let host = scope.global().get(scope, "__rs2b0t_host")?;
    let host = if cb::truthy(&host) {
        host
    } else {
        scope.new_object()?.into_val()
    };
    let snapshot = cb::get(scope, &host, "snapshot")?;
    Ok(if cb::truthy(&snapshot) {
        snapshot
    } else {
        scope.new_object()?.into_val()
    })
}

pub(super) fn posted_rows<'js>(scope: &Scope<'js>, field: &str) -> cb::JsResult<'js, Val<'js>> {
    let snapshot = posted_snapshot(scope)?;
    let rows = cb::get(scope, &snapshot, field)?;
    Ok(if cb::truthy(&rows) {
        rows
    } else {
        scope.new_array()?.into_val()
    })
}

pub(super) fn inventory_rows<'js>(scope: &Scope<'js>) -> cb::JsResult<'js, Val<'js>> {
    posted_rows(scope, "inv")
}

pub(super) fn equipment_rows<'js>(scope: &Scope<'js>) -> cb::JsResult<'js, Val<'js>> {
    posted_rows(scope, "equipment")
}

pub(super) fn backpack_capacity<'js>(
    scope: &Scope<'js>,
    host: Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let bank_open = observed::with(|scene| scene.since_login().bank_open())
        .ok_or_else(|| cb::not_impl(scope, "backpackCapacity"))?;
    if bank_open {
        return Ok(cb::num(scope, 28.0));
    }
    let host_size = cb::get(scope, &host, "invSize")?;
    if host_size.is_number() {
        return Ok(host_size);
    }
    let size = observed::with(|scene| scene.since_login().inv_size().unwrap_or_default());
    Ok(cb::num(scope, f64::from(size)))
}

pub(super) fn inventory_capacity<'js>(
    scope: &Scope<'js>,
    host: &Val<'js>,
) -> cb::JsResult<'js, Val<'js>> {
    let host_size = cb::get(scope, host, "invSize")?;
    if host_size.is_number() {
        return cb::get(scope, host, "invSize");
    }
    let snapshot = posted_snapshot(scope)?;
    let size = cb::get(scope, &snapshot, "inv_size")?;
    if size.is_number() {
        let snapshot = posted_snapshot(scope)?;
        cb::get(scope, &snapshot, "inv_size")
    } else {
        Ok(cb::num(scope, 0.0))
    }
}
