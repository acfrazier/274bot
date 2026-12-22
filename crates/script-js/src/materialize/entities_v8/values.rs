//! JavaScript value, private-data and callback-state helpers shared by the entity modules.

use crate::js_engine::Obj;
use crate::materialize::callback_v8::{self as cb, CallArgs, JsResult, RootVal, Scope, Val};

/// The hidden per-context keys entity objects carry native metadata under.
#[derive(Clone, Copy)]
pub(super) enum PrivateKey {
    QueryCategory,
    Filter,
    RankDistance,
}

pub(super) const QUERY_CATEGORY: PrivateKey = PrivateKey::QueryCategory;

pub(super) const FILTER_DATA: PrivateKey = PrivateKey::Filter;

pub(super) const RANK_DISTANCE: PrivateKey = PrivateKey::RankDistance;

/// The unique symbols behind [`PrivateKey`], created once per context.
pub(super) struct PrivateKeys {
    category: RootVal,
    filter: RootVal,
    distance: RootVal,
}

impl PrivateKeys {
    pub(super) fn create(scope: &mut Scope<'_>) -> Result<Self, String> {
        let mut symbol = |name: &str| {
            let value = scope
                .eval(&format!("Symbol('{name}')"))
                .map_err(|_| format!("entity private key `{name}`"))?;
            Ok::<_, String>(RootVal::new(scope, value))
        };
        Ok(Self {
            category: symbol("rs2b0t.entity-query.category")?,
            filter: symbol("rs2b0t.entity-query.filter")?,
            distance: symbol("rs2b0t.entity-query.distance")?,
        })
    }
}

fn private_key<'js>(scope: &Scope<'js>, key: PrivateKey) -> JsResult<'js, Val<'js>> {
    let keys = scope
        .slot::<PrivateKeys>()
        .ok_or_else(|| cb::type_error(scope, "entity private keys are not installed"))?;
    let root = match key {
        PrivateKey::QueryCategory => &keys.category,
        PrivateKey::Filter => &keys.filter,
        PrivateKey::RankDistance => &keys.distance,
    };
    Ok(root.open(scope))
}

pub(super) fn string_call<'js>(scope: &Scope<'js>, value: Val<'js>) -> JsResult<'js, Val<'js>> {
    let constructor = scope.global().get(scope, "String")?;
    cb::call(scope, &constructor, scope.undefined(), &[value], "String")
}

pub(super) fn lower_case<'js>(scope: &Scope<'js>, value: &Val<'js>) -> JsResult<'js, Val<'js>> {
    cb::call_method(scope, value, "toLowerCase", &[], "toLowerCase")
}

pub(super) fn own_data<'js>(
    scope: &Scope<'js>,
    object: &Obj<'js>,
    key: &str,
    value: Val<'js>,
) -> JsResult<'js, ()> {
    object.create_data_property(scope, key, value)
}

pub(super) fn data_object<'js>(
    scope: &Scope<'js>,
    key: &str,
    value: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    cb::object(scope, &[(key, value)])
}

/// A JS function that runs `callback(args, data)`; `data` stays alive with it.
pub(super) fn build_callback<'js, F>(
    scope: &Scope<'js>,
    callback: F,
    data: &Val<'js>,
) -> JsResult<'js, Val<'js>>
where
    F: for<'a> Fn(&Scope<'a>, &CallArgs<'a>, &Val<'a>) -> JsResult<'a, Val<'a>> + 'static,
{
    let data = RootVal::new(scope, data.clone());
    Ok(scope
        .new_fn(move |scope, args| callback(scope, &args, &data.open(scope)))?
        .into_val())
}

pub(super) fn private_data<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
    key: PrivateKey,
) -> JsResult<'js, Option<Val<'js>>> {
    let Some(object) = value.as_obj() else {
        return Ok(None);
    };
    let key = private_key(scope, key)?;
    let data = object.get_val(scope, &key)?;
    Ok((!data.is_undefined()).then_some(data))
}

pub(super) fn set_private_data<'js>(
    scope: &Scope<'js>,
    value: &Val<'js>,
    key: PrivateKey,
    data: Val<'js>,
) -> JsResult<'js, ()> {
    let Some(object) = value.as_obj() else {
        return Ok(());
    };
    let key = private_key(scope, key)?;
    object.set_val(scope, &key, data)
}

pub(super) fn set_data<'js>(
    scope: &Scope<'js>,
    data: &Val<'js>,
    key: &str,
    value: Val<'js>,
) -> JsResult<'js, ()> {
    scope.to_object(data)?.set(scope, key, value)
}

pub(super) fn build_filter<'js, F>(
    scope: &Scope<'js>,
    callback: F,
    kind: i32,
    data: &Val<'js>,
) -> JsResult<'js, Val<'js>>
where
    F: for<'a> Fn(&Scope<'a>, &CallArgs<'a>, &Val<'a>) -> JsResult<'a, Val<'a>> + 'static,
{
    set_data(scope, data, "kind", cb::num(scope, f64::from(kind)))?;
    let predicate = build_callback(scope, callback, data)?;
    set_private_data(scope, &predicate, FILTER_DATA, data.clone())?;
    Ok(predicate)
}

fn is_integer_fn<'js>(scope: &Scope<'js>) -> JsResult<'js, (Val<'js>, Val<'js>)> {
    let number = scope.global().get(scope, "Number")?;
    let is_integer = cb::get(scope, &number, "isInteger")?;
    Ok((number, is_integer))
}

pub(super) fn number_is_integer<'js>(
    scope: &Scope<'js>,
    value: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let (number, is_integer) = is_integer_fn(scope)?;
    cb::call(scope, &is_integer, number, &[value], "Number.isInteger")
}

pub(super) fn snap_number_is_integer<'js>(
    scope: &Scope<'js>,
    instance: &Val<'js>,
    key: &str,
) -> JsResult<'js, Val<'js>> {
    let (number, is_integer) = is_integer_fn(scope)?;
    let row = entity_instance_snap(scope, instance)?;
    let value = cb::get(scope, &row, key)?;
    cb::call(scope, &is_integer, number, &[value], "Number.isInteger")
}

pub(super) fn queue_interaction<'js>(
    scope: &Scope<'js>,
    queue: &Val<'js>,
    request: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    cb::call(scope, queue, scope.undefined(), &[request], "queue")
}

pub(super) fn entity_instance_snap<'js>(
    scope: &Scope<'js>,
    instance: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    cb::get(scope, instance, "snap")
}

pub(super) fn entity_name<'js>(scope: &Scope<'js>, instance: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let row = entity_instance_snap(scope, instance)?;
    let name = cb::get(scope, &row, "name")?;
    if name.is_null_or_undefined() {
        Ok(scope.null())
    } else {
        Ok(name)
    }
}

pub(super) fn entity_snap_field<'js>(
    scope: &Scope<'js>,
    instance: &Val<'js>,
    key: &str,
) -> JsResult<'js, Val<'js>> {
    let row = entity_instance_snap(scope, instance)?;
    cb::get(scope, &row, key)
}

pub(super) fn entity_boolean_field<'js>(
    scope: &Scope<'js>,
    instance: &Val<'js>,
    key: &str,
) -> JsResult<'js, Val<'js>> {
    let value = entity_snap_field(scope, instance, key)?;
    Ok(scope.bool(value.is_true()))
}

/// The entity snapshot's `level`, or 0 when the snapshot does not carry one.
pub(super) fn level_or_zero<'js>(
    scope: &Scope<'js>,
    instance: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let row = entity_instance_snap(scope, instance)?;
    let level = cb::get(scope, &row, "level")?;
    if level.is_null_or_undefined() {
        Ok(cb::num(scope, 0.0))
    } else {
        Ok(level)
    }
}
