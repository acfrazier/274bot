//! Bank JSON to V8 row values, written through the cached result templates.
use super::shape_index::bank_result_shape_index;
use super::shapes::{BankResultKeyLocals, BankResultShapeLocals, BankResultShapes};
use crate::materialize::callback_v8::{self, JsResult};
use std::{cell::RefCell, rc::Rc};

pub(super) fn bank_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tile_constructor: v8::Local<'s, v8::Value>,
    banks: Vec<api::named_banks::NamedBank>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let length = i32::try_from(banks.len())
        .map_err(|_| callback_v8::type_error(scope, "bank results exceed V8 array length"))?;
    let values = v8::Array::new(scope, length);
    for (index, bank) in banks.into_iter().enumerate() {
        let index = u32::try_from(index)
            .map_err(|_| callback_v8::type_error(scope, "bank results exceed V8 array limit"))?;
        let value = bank_value_v8(
            scope,
            tile_constructor,
            script::native_bank::bank_value(&bank),
        )?;
        if !callback_v8::catching(scope, |s| values.set_index(s, index, value))? {
            return Err(callback_v8::type_error(
                scope,
                "could not materialize bank results",
            ));
        }
    }
    Ok(values.into())
}

pub(super) fn bank_value_v8<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tile_constructor: v8::Local<'s, v8::Value>,
    value: serde_json::Value,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    if value.is_null() {
        return Ok(v8::null(scope).into());
    }
    let shape_index = bank_result_shape_index(&value)
        .map_err(|error| callback_v8::type_error(scope, &format!("bank result: {error}")))?;
    let (shape, keys) = cached_shape(scope, &value, shape_index)?;
    let Some(fields) = value.as_object() else {
        return Err(callback_v8::type_error(
            scope,
            "bank result is not an object",
        ));
    };
    let row = new_bank_result_object(scope, Some(shape.row))?;
    let name = bank_json_field(scope, &value, "name")?;
    set_bank_result_field(scope, row, keys.name, name)?;
    let Some(tile_value) = fields.get("tile") else {
        return Err(callback_v8::type_error(
            scope,
            "bank result: tile is missing",
        ));
    };
    let tile = bank_tile_instance(scope, tile_constructor, tile_value)?;
    set_bank_result_field(scope, row, keys.tile, tile)?;
    if let Some(approach_value) = fields.get("approach") {
        let approach = bank_tile_instance(scope, tile_constructor, approach_value)?;
        set_bank_result_field(scope, row, keys.approach, approach)?;
    }
    fill_access(scope, row, fields, &shape, &keys)?;
    fill_requirements(scope, row, fields, &shape, &keys)?;
    Ok(row.into())
}

/// The cached templates and keys for one schema slot, built on first use.
fn cached_shape<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: &serde_json::Value,
    shape_index: usize,
) -> JsResult<'s, (BankResultShapeLocals<'s>, BankResultKeyLocals<'s>)> {
    let Some(cache) = scope.get_slot::<Rc<RefCell<BankResultShapes>>>().cloned() else {
        return Err(callback_v8::type_error(
            scope,
            "bank result shape cache is not installed",
        ));
    };
    let mut shapes = cache.borrow_mut();
    let cached = shapes
        .shape(scope, value, shape_index)
        .map_err(|error| callback_v8::type_error(scope, &format!("bank result: {error}")));
    cached
}

/// `npcAccess` takes precedence over `access`; only one is ever present in
/// a bank result (the shape index rejects both).
fn fill_access<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: v8::Local<'s, v8::Object>,
    fields: &serde_json::Map<String, serde_json::Value>,
    shape: &BankResultShapeLocals<'s>,
    keys: &BankResultKeyLocals<'s>,
) -> JsResult<'s, ()> {
    if let Some(access_value) = fields.get("npcAccess") {
        let Some(access_fields) = access_value.as_object() else {
            return Err(callback_v8::type_error(
                scope,
                "bank result npcAccess is not an object",
            ));
        };
        let access = new_bank_result_object(scope, shape.access)?;
        fill_name_op(scope, access, access_value, keys)?;
        if access_fields.contains_key("choose") {
            let choose = bank_json_field(scope, access_value, "choose")?;
            set_bank_result_field(scope, access, keys.choose, choose)?;
        }
        set_bank_result_field(scope, row, keys.npc_access, access.into())?;
    } else if let Some(access_value) = fields.get("access") {
        let Some(access_fields) = access_value.as_object() else {
            return Err(callback_v8::type_error(
                scope,
                "bank result access is not an object",
            ));
        };
        let access = new_bank_result_object(scope, shape.access)?;
        fill_name_op(scope, access, access_value, keys)?;
        if let Some(open_first_value) = access_fields.get("openFirst") {
            fill_open_first(scope, access, open_first_value, shape, keys)?;
        }
        set_bank_result_field(scope, row, keys.access, access.into())?;
    }
    Ok(())
}

fn fill_open_first<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    access: v8::Local<'s, v8::Object>,
    open_first_value: &serde_json::Value,
    shape: &BankResultShapeLocals<'s>,
    keys: &BankResultKeyLocals<'s>,
) -> JsResult<'s, ()> {
    if !open_first_value.is_object() {
        return Err(callback_v8::type_error(
            scope,
            "bank result openFirst is not an object",
        ));
    }
    let open_first = new_bank_result_object(scope, shape.open_first)?;
    fill_name_op(scope, open_first, open_first_value, keys)?;
    set_bank_result_field(scope, access, keys.open_first, open_first.into())
}

/// Copy the `name` and `op` scalars of an access or open-first record.
fn fill_name_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    source: &serde_json::Value,
    keys: &BankResultKeyLocals<'s>,
) -> JsResult<'s, ()> {
    let name = bank_json_field(scope, source, "name")?;
    set_bank_result_field(scope, target, keys.name, name)?;
    let op = bank_json_field(scope, source, "op")?;
    set_bank_result_field(scope, target, keys.op, op)
}

fn fill_requirements<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: v8::Local<'s, v8::Object>,
    fields: &serde_json::Map<String, serde_json::Value>,
    shape: &BankResultShapeLocals<'s>,
    keys: &BankResultKeyLocals<'s>,
) -> JsResult<'s, ()> {
    let Some(requirements_value) = fields.get("requires") else {
        return Ok(());
    };
    let Some(requirements_fields) = requirements_value.as_object() else {
        return Err(callback_v8::type_error(
            scope,
            "bank result requires is not an object",
        ));
    };
    let requires = new_bank_result_object(scope, shape.requires)?;
    if let Some(skill_value) = requirements_fields.get("skill") {
        let skill = new_bank_result_object(scope, shape.skill)?;
        let name = bank_json_field(scope, skill_value, "name")?;
        set_bank_result_field(scope, skill, keys.name, name)?;
        let level = bank_json_field(scope, skill_value, "level")?;
        set_bank_result_field(scope, skill, keys.level, level)?;
        set_bank_result_field(scope, requires, keys.skill, skill.into())?;
    }
    if requirements_fields.contains_key("quest") {
        let quest = bank_json_field(scope, requirements_value, "quest")?;
        set_bank_result_field(scope, requires, keys.quest, quest)?;
    }
    if requirements_fields.contains_key("setting") {
        let setting = bank_json_field(scope, requirements_value, "setting")?;
        set_bank_result_field(scope, requires, keys.setting, setting)?;
    }
    set_bank_result_field(scope, row, keys.requires, requires.into())
}

fn bank_json_field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: &serde_json::Value,
    field: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    match value.get(field) {
        None => Ok(v8::undefined(scope).into()),
        Some(serde_json::Value::Null) => Ok(v8::null(scope).into()),
        Some(serde_json::Value::Bool(value)) => Ok(v8::Boolean::new(scope, *value).into()),
        Some(serde_json::Value::Number(value)) => {
            let Some(value) = value.as_f64() else {
                return Err(callback_v8::type_error(
                    scope,
                    "bank result: numeric field is not representable",
                ));
            };
            Ok(v8::Number::new(scope, value).into())
        }
        Some(serde_json::Value::String(value)) => {
            let Some(value) = v8::String::new(scope, value) else {
                return Err(callback_v8::type_error(
                    scope,
                    "bank result: string allocation failed",
                ));
            };
            Ok(value.into())
        }
        Some(serde_json::Value::Array(_) | serde_json::Value::Object(_)) => Err(
            callback_v8::type_error(scope, "bank result: expected a scalar field"),
        ),
    }
}

fn bank_tile_instance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tile_constructor: v8::Local<'s, v8::Value>,
    tile: &serde_json::Value,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    if !tile.is_object() {
        return Err(callback_v8::type_error(
            scope,
            "bank result: tile is not an object",
        ));
    }
    let x = bank_json_field(scope, tile, "x")?;
    let z = bank_json_field(scope, tile, "z")?;
    let level = match tile.get("level") {
        None | Some(serde_json::Value::Null) => v8::Integer::new(scope, 0).into(),
        Some(_) => bank_json_field(scope, tile, "level")?,
    };
    callback_v8::construct(scope, tile_constructor, &[x, z, level], "Tile")
}

fn set_bank_result_field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: v8::Local<'s, v8::Object>,
    key: v8::Local<'s, v8::String>,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, ()> {
    if !callback_v8::catching(scope, |s| row.set(s, key.into(), value))? {
        return Err(callback_v8::type_error(
            scope,
            "bank result: could not set property",
        ));
    }
    Ok(())
}

fn new_bank_result_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    template: Option<v8::Local<'s, v8::ObjectTemplate>>,
) -> JsResult<'s, v8::Local<'s, v8::Object>> {
    let Some(template) = template else {
        return Err(callback_v8::type_error(
            scope,
            "bank result: cached shape is incomplete",
        ));
    };
    template
        .new_instance(scope)
        .ok_or_else(|| callback_v8::type_error(scope, "bank result: object allocation failed"))
}
