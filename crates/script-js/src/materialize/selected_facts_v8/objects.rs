//! Object facts: the selected object records, their resolution by name and the
//! catalog the object exports read.

use super::*;

pub(super) struct SelectedFactsObjectShapes {
    pub(super) catalog: v8::Global<v8::ObjectTemplate>,
    pub(super) record: v8::Global<v8::ObjectTemplate>,
    pub(super) alias: v8::Global<v8::ObjectTemplate>,
    /// The rebuilt row array and the row count it was built with, so a cache
    /// check needs no pass over the selected items.
    pub(super) obj_records: RefCell<Option<(v8::Global<v8::Array>, u32)>>,
}

pub(super) enum SelectedFactsObjectShape {
    Catalog,
    Record,
    Alias,
}

pub(super) fn object_template(
    scope: &mut v8::PinScope,
    fields: &[&str],
) -> Result<v8::Global<v8::ObjectTemplate>, String> {
    let template = v8::ObjectTemplate::new(scope);
    let placeholder: v8::Local<v8::Data> = v8::undefined(scope).into();
    for field in fields {
        let key =
            v8::String::new_from_utf8(scope, field.as_bytes(), v8::NewStringType::Internalized)
                .ok_or_else(|| format!("selected facts object shape key `{field}`"))?;
        template.set(key.into(), placeholder);
    }
    Ok(v8::Global::new(scope, template))
}

pub(super) fn selected_facts_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    shape: SelectedFactsObjectShape,
) -> Result<v8::Local<'s, v8::Object>, String> {
    let shapes = scope
        .get_slot::<Rc<SelectedFactsObjectShapes>>()
        .cloned()
        .ok_or_else(|| "selected facts object shape cache is not installed".to_string())?;
    let template = match shape {
        SelectedFactsObjectShape::Catalog => &shapes.catalog,
        SelectedFactsObjectShape::Record => &shapes.record,
        SelectedFactsObjectShape::Alias => &shapes.alias,
    };
    v8::Local::new(scope, template)
        .new_instance(scope)
        .ok_or_else(|| "selected facts object allocation failed".to_string())
}

pub(super) fn obj_record_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    item: &api::game_data::GameItem,
    name: &str,
) -> Result<v8::Local<'s, v8::Object>, String> {
    let row = selected_facts_object(scope, SelectedFactsObjectShape::Record)?;
    set_i32(scope, row, "id", item.id);
    let name = v8_str(scope, name)?;
    set_key(scope, row, "name", name);
    set_i32(scope, row, "cost", item.cost);
    set_bool(scope, row, "stackable", item.stackable);
    set_bool(scope, row, "members", item.members);
    set_bool(
        scope,
        row,
        "equippable",
        crate::compat::market_catalog::equippable(item),
    );
    set_i32(scope, row, "certlink", item.certificate_link);
    set_i32(scope, row, "certtemplate", item.certificate_template);
    set_bool(scope, row, "stackVariant", item.stack_variant);
    Ok(row)
}

/// Resolve against the selected revision and return the caller catalog's rows
/// so object identity matches the JavaScript catalog contract.
pub(super) fn obj_resolve_by_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    catalog: v8::Local<'s, v8::Value>,
    query: v8::Local<'s, v8::Value>,
    exact_only: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let Some(data) = selected_data::selected_data() else {
        return Ok(v8::Array::new(scope, 0).into());
    };
    let query = js_to_string(scope, query)?;
    let index = crate::compat::market_catalog::market_index(&data);
    let ids = crate::compat::market_catalog::resolve_by_name(&index, &query, exact_only.is_true());
    let by_id = catalog_by_id(scope, catalog)?;
    Ok(rows_by_id(scope, by_id, &ids)?.into())
}

/// The catalog's `byId` map.
fn catalog_by_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    catalog: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Map>, String> {
    let catalog = catalog
        .to_object(scope)
        .ok_or_else(|| "selected facts catalog object".to_string())?;
    let key = v8_str(scope, "byId")?;
    let by_id = catalog
        .get(scope, key)
        .ok_or_else(|| "selected facts catalog byId".to_string())?;
    by_id
        .to_object(scope)
        .and_then(|value| v8::Local::<v8::Map>::try_from(value).ok())
        .ok_or_else(|| "selected facts catalog byId map".to_string())
}

/// The rows of `ids`, in order, from the catalog's `byId` map.
fn rows_by_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    by_id: v8::Local<'s, v8::Map>,
    ids: &[i32],
) -> Result<v8::Local<'s, v8::Array>, String> {
    let result = v8::Array::new(scope, i32::try_from(ids.len()).unwrap_or(i32::MAX));
    for (index, id) in ids.iter().enumerate() {
        let id = v8::Integer::new(scope, *id);
        let row = by_id
            .get(scope, id.into())
            .ok_or_else(|| "selected facts catalog item".to_string())?;
        result
            .set_index(scope, index as u32, row)
            .ok_or_else(|| "selected facts catalog result".to_string())?;
    }
    Ok(result)
}

/// Frozen adapter `reader.objCatalog()`: every named object, or a fresh empty array before data.
pub(super) fn obj_records<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    Ok(obj_record_rows(scope)?.into())
}

/// The row array that `obj-records` hands to scripts and `obj-catalog` reads.
/// A script can reorder or empty the array it receives, so the catalog keys
/// each entry by the row's own id and a length change rebuilds the array.
pub(super) fn obj_record_rows<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<v8::Local<'s, v8::Array>, String> {
    let shapes = scope
        .get_slot::<Rc<SelectedFactsObjectShapes>>()
        .cloned()
        .ok_or_else(|| "selected facts object shape cache is not installed".to_string())?;
    let Some(data) = selected_data::selected_data() else {
        return Ok(v8::Array::new(scope, 0));
    };
    {
        let cached = shapes.obj_records.borrow();
        if let Some((rows, count)) = cached.as_ref() {
            let rows = v8::Local::new(scope, rows);
            if rows.length() == *count {
                return Ok(rows);
            }
        }
    }
    // `new_with_elements` writes own elements, so a setter that a script put on
    // `Array.prototype` cannot drop a row from the rebuild.
    let rows = crate::compat::market_catalog::records(data.items())
        .map(|(item, name)| obj_record_row(scope, item, name).map(Into::into))
        .collect::<Result<Vec<v8::Local<'s, v8::Value>>, String>>()?;
    let count = u32::try_from(rows.len()).unwrap_or(u32::MAX);
    let rows = v8::Array::new_with_elements(scope, &rows);
    if count > 0 {
        *shapes.obj_records.borrow_mut() = Some((v8::Global::new(scope, rows), count));
    }
    Ok(rows)
}

/// The row's own `id`, the key the frozen `buildCatalog` uses.
pub(super) fn obj_row_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let row = row
        .to_object(scope)
        .ok_or_else(|| "selected facts obj-record row is not an object".to_string())?;
    let key = v8_str(scope, "id")?;
    row.get(scope, key)
        .ok_or_else(|| "selected facts obj-record id".to_string())
}

/// Frozen `buildCatalog` minus the cert maps: `byId` holds every named obj
/// as an `ObjRecord`, `items` the listed subset (the same record objects) and
/// `aliases` the derived same-name labels. Empty without selected data.
pub(super) fn obj_catalog<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let catalog = selected_facts_object(scope, SelectedFactsObjectShape::Catalog)?;
    let by_id = v8::Map::new(scope);
    let aliases = v8::Map::new(scope);
    let items = match selected_data::selected_data() {
        Some(data) => fill_catalog(scope, &data, by_id, aliases)?,
        None => v8::Array::new(scope, 0),
    };
    set_key(scope, catalog, "byId", by_id.into());
    set_key(scope, catalog, "items", items.into());
    set_key(scope, catalog, "aliases", aliases.into());
    Ok(catalog.into())
}

/// The catalog's `byId` rows, the listed `items` and the `aliases`, from the selected data.
fn fill_catalog<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: &Arc<api::game_data::SelectedGameData>,
    by_id: v8::Local<'s, v8::Map>,
    aliases: v8::Local<'s, v8::Map>,
) -> Result<v8::Local<'s, v8::Array>, String> {
    let market = crate::compat::market_catalog::market_index(data);
    index_rows(scope, by_id)?;
    let items = listed_items(scope, &market, by_id)?;
    alias_rows(scope, &market, aliases)?;
    Ok(items)
}

fn index_rows<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    by_id: v8::Local<'s, v8::Map>,
) -> Result<(), String> {
    let rows = obj_record_rows(scope)?;
    for index in 0..rows.length() {
        let row = rows
            .get_index(scope, index)
            .ok_or_else(|| "selected facts obj-records item".to_string())?;
        let id = obj_row_id(scope, row)?;
        by_id
            .set(scope, id, row)
            .ok_or_else(|| "selected facts catalog byId".to_string())?;
    }
    Ok(())
}

fn listed_items<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    market: &crate::compat::market_catalog::MarketIndex,
    by_id: v8::Local<'s, v8::Map>,
) -> Result<v8::Local<'s, v8::Array>, String> {
    let items = v8::Array::new(
        scope,
        i32::try_from(market.listed_len()).unwrap_or(i32::MAX),
    );
    for (index, id) in market.ordered_listed_ids().enumerate() {
        let id = v8::Integer::new(scope, id);
        let row = by_id
            .get(scope, id.into())
            .ok_or_else(|| "selected facts catalog item".to_string())?;
        // `Map::get` gives `undefined` for a missing key: a script rewrote the
        // `id` of a listed row, so fail here instead of in a later catalog walk.
        if row.is_undefined() {
            return Err("selected facts catalog item is not a row".to_string());
        }
        items
            .set_index(scope, index as u32, row)
            .ok_or_else(|| "selected facts catalog items".to_string())?;
    }
    Ok(items)
}

fn alias_rows<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    market: &crate::compat::market_catalog::MarketIndex,
    aliases: v8::Local<'s, v8::Map>,
) -> Result<(), String> {
    for (id, alias) in market.aliases.iter() {
        let row = selected_facts_object(scope, SelectedFactsObjectShape::Alias)?;
        let words = string_array(scope, &alias.words)?;
        set_key(scope, row, "words", words);
        let label = v8_str(scope, &alias.label)?;
        set_key(scope, row, "label", label);
        let id = v8::Integer::new(scope, *id);
        aliases
            .set(scope, id.into(), row.into())
            .ok_or_else(|| "selected facts catalog aliases".to_string())?;
    }
    Ok(())
}
