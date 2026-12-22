//! Object facts: the selected object records, their resolution by name and the
//! catalog the object exports read.

use super::*;
use crate::js_engine::{Arr, MapVal};

pub(super) struct SelectedFactsObjectCache {
    /// The rebuilt row array and the row count it was built with, so a cache
    /// check needs no pass over the selected items.
    pub(super) obj_records: RefCell<Option<(RootVal, u32)>>,
}

/// The `ObjRecord` row of one item: its own keys in the frozen order.
pub(super) fn obj_record_row<'js>(
    scope: &Scope<'js>,
    item: &api::game_data::GameItem,
    name: &str,
) -> JsResult<'js, Obj<'js>> {
    let row = scope.new_object()?;
    set_i32(scope, &row, "id", item.id)?;
    set_key(scope, &row, "name", scope.string(name)?)?;
    set_i32(scope, &row, "cost", item.cost)?;
    set_bool(scope, &row, "stackable", item.stackable)?;
    set_bool(scope, &row, "members", item.members)?;
    set_bool(
        scope,
        &row,
        "equippable",
        crate::compat::market_catalog::equippable(item),
    )?;
    set_i32(scope, &row, "certlink", item.certificate_link)?;
    set_i32(scope, &row, "certtemplate", item.certificate_template)?;
    set_bool(scope, &row, "stackVariant", item.stack_variant)?;
    Ok(row)
}

/// Resolve against the selected revision and return the caller catalog's rows
/// so object identity matches the JavaScript catalog contract.
pub(super) fn obj_resolve_by_name<'js>(
    scope: &Scope<'js>,
    catalog: &Val<'js>,
    query: &Val<'js>,
    exact_only: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let Some(data) = selected_data::selected_data() else {
        return Ok(scope.new_array()?.into_val());
    };
    let query = js_to_string(scope, query)?;
    let index = crate::compat::market_catalog::market_index(&data);
    let ids = crate::compat::market_catalog::resolve_by_name(&index, &query, exact_only.is_true());
    let by_id = catalog_by_id(scope, catalog)?;
    rows_by_id(scope, &by_id, &ids)
}

/// The catalog's `byId` map.
fn catalog_by_id<'js>(scope: &Scope<'js>, catalog: &Val<'js>) -> JsResult<'js, Val<'js>> {
    if catalog.is_null_or_undefined() {
        return Err(fail(scope, "selected facts catalog object"));
    }
    let by_id = scope.to_object(catalog)?.get(scope, "byId")?;
    if by_id.is_object() {
        Ok(by_id)
    } else {
        Err(fail(scope, "selected facts catalog byId map"))
    }
}

/// `by_id.get(id)` of the catalog's `byId` map.
fn catalog_row<'js>(scope: &Scope<'js>, by_id: &Val<'js>, id: i32) -> JsResult<'js, Val<'js>> {
    cb::call_method(scope, by_id, "get", &[scope.int(id)], "byId.get")
}

/// The rows of `ids`, in order, from the catalog's `byId` map.
fn rows_by_id<'js>(scope: &Scope<'js>, by_id: &Val<'js>, ids: &[i32]) -> JsResult<'js, Val<'js>> {
    let result = scope.new_array()?;
    for (index, id) in ids.iter().enumerate() {
        result.set(scope, index, catalog_row(scope, by_id, *id)?)?;
    }
    Ok(result.into_val())
}

/// Frozen adapter `reader.objCatalog()`: every named object, or a fresh empty array before data.
pub(super) fn obj_records<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    Ok(obj_record_rows(scope)?.into_val())
}

/// The row array that `obj-records` hands to scripts and `obj-catalog` reads.
/// A script can reorder or empty the array it receives, so the catalog keys
/// each entry by the row's own id and a length change rebuilds the array.
pub(super) fn obj_record_rows<'js>(scope: &Scope<'js>) -> JsResult<'js, Arr<'js>> {
    let cache = crate::runtime::v8_runtime::slot::<SelectedFactsObjectCache>(scope)
        .ok_or_else(|| fail(scope, "selected facts object shape cache is not installed"))?;
    let Some(data) = selected_data::selected_data() else {
        return scope.new_array();
    };
    if let Some((rows, count)) = cache.obj_records.borrow().as_ref() {
        if let Some(rows) = rows.open(scope).as_arr() {
            if rows.len() == *count as usize {
                return Ok(rows);
            }
        }
    }
    let mut rows = Vec::new();
    for (item, name) in crate::compat::market_catalog::records(data.items()) {
        rows.push(obj_record_row(scope, item, name)?.into_val());
    }
    let count = u32::try_from(rows.len()).unwrap_or(u32::MAX);
    let rows = scope.new_array_from(&rows)?;
    if count > 0 {
        *cache.obj_records.borrow_mut() =
            Some((RootVal::new(scope, rows.clone().into_val()), count));
    }
    Ok(rows)
}

/// The row's own `id`, the key the frozen `buildCatalog` uses.
pub(super) fn obj_row_id<'js>(scope: &Scope<'js>, row: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let row = row
        .as_obj()
        .ok_or_else(|| fail(scope, "selected facts obj-record row is not an object"))?;
    row.get(scope, "id")
}

/// Frozen `buildCatalog` minus the cert maps: `byId` holds every named obj
/// as an `ObjRecord`, `items` the listed subset (the same record objects) and
/// `aliases` the derived same-name labels. Empty without selected data.
pub(super) fn obj_catalog<'js>(scope: &Scope<'js>) -> JsResult<'js, Val<'js>> {
    let catalog = scope.new_object()?;
    let by_id = scope.new_map()?;
    let aliases = scope.new_map()?;
    let items = match selected_data::selected_data() {
        Some(data) => fill_catalog(scope, &data, &by_id, &aliases)?,
        None => scope.new_array()?,
    };
    set_key(scope, &catalog, "byId", by_id.into_val())?;
    set_key(scope, &catalog, "items", items.into_val())?;
    set_key(scope, &catalog, "aliases", aliases.into_val())?;
    Ok(catalog.into_val())
}

/// The catalog's `byId` rows, the listed `items` and the `aliases`, from the selected data.
fn fill_catalog<'js>(
    scope: &Scope<'js>,
    data: &Arc<api::game_data::SelectedGameData>,
    by_id: &MapVal<'js>,
    aliases: &MapVal<'js>,
) -> JsResult<'js, Arr<'js>> {
    let market = crate::compat::market_catalog::market_index(data);
    index_rows(scope, by_id)?;
    let items = listed_items(scope, &market, &by_id.clone().into_val())?;
    alias_rows(scope, &market, aliases)?;
    Ok(items)
}

fn index_rows<'js>(scope: &Scope<'js>, by_id: &MapVal<'js>) -> JsResult<'js, ()> {
    let rows = obj_record_rows(scope)?;
    for index in 0..rows.len() {
        let row = rows.get(scope, index)?;
        let id = obj_row_id(scope, &row)?;
        by_id.set(scope, id, row)?;
    }
    Ok(())
}

fn listed_items<'js>(
    scope: &Scope<'js>,
    market: &crate::compat::market_catalog::MarketIndex,
    by_id: &Val<'js>,
) -> JsResult<'js, Arr<'js>> {
    let items = scope.new_array()?;
    for (index, id) in market.ordered_listed_ids().enumerate() {
        let row = catalog_row(scope, by_id, id)?;
        if row.is_undefined() {
            return Err(fail(scope, "selected facts catalog item is not a row"));
        }
        items.set(scope, index, row)?;
    }
    Ok(items)
}

fn alias_rows<'js>(
    scope: &Scope<'js>,
    market: &crate::compat::market_catalog::MarketIndex,
    aliases: &MapVal<'js>,
) -> JsResult<'js, ()> {
    for (id, alias) in market.aliases.iter() {
        let row = scope.new_object()?;
        set_key(scope, &row, "words", string_array(scope, &alias.words)?)?;
        set_key(scope, &row, "label", scope.string(&alias.label)?)?;
        aliases.set(scope, scope.int(*id), row.into_val())?;
    }
    Ok(())
}
