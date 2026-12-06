//! Native V8 materialization for the fixed eight-tile step-off candidate set.
use super::callback_v8;
use crate::runtime::v8_runtime::Runtime;
use api::WorldTile;

const FIELDS: [&str; 3] = ["x", "z", "level"];

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    crate::runtime::v8_runtime::scope!(scope, runtime);
    let factory_template = v8::FunctionTemplate::new(scope, row_factory);
    let shape = factory_template.instance_template(scope);
    let placeholder: v8::Local<v8::Data> = v8::undefined(scope).into();
    for field in FIELDS {
        let key = v8::String::new(scope, field)
            .ok_or_else(|| format!("step-off candidate shape: {field}"))?;
        shape.set(key.into(), placeholder);
    }
    let factory = factory_template
        .get_function(scope)
        .ok_or_else(|| "step-off candidate shape: factory".to_string())?;
    let callback = v8::Function::builder(step_off_candidates)
        .data(factory.into())
        .build(scope)
        .ok_or_else(|| "step-off candidates: callback".to_string())?;
    let global = scope.get_current_context().global(scope);
    let name = v8::String::new(scope, "__rs2b0t_step_off_candidates")
        .ok_or_else(|| "step-off candidates: name".to_string())?;
    match global.set(scope, name.into(), callback.into()) {
        Some(true) => Ok(()),
        Some(false) | None => Err("step-off candidates: global".to_string()),
    }
}

fn int_arg<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    index: i32,
    name: &str,
) -> callback_v8::JsResult<'s, i32> {
    let value = args.get(index);
    let Some(number) = value.number_value(scope) else {
        return Err(callback_v8::type_error(
            scope,
            &format!("stepOffCandidates: invalid {name}"),
        ));
    };
    if !number.is_finite()
        || number.fract() != 0.0
        || number < f64::from(i32::MIN)
        || number > f64::from(i32::MAX)
    {
        return Err(callback_v8::type_error(
            scope,
            &format!("stepOffCandidates: invalid {name}"),
        ));
    }
    Ok(number as i32)
}

fn row_factory<'s>(
    _: &mut v8::PinScope<'s, '_>,
    _: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
}

fn step_off_candidates<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = step_off_rows(scope, &args);
    callback_v8::finish(scope, rv, result);
}

fn step_off_rows<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> callback_v8::JsResult<'s, v8::Local<'s, v8::Value>> {
    let x = int_arg(scope, args, 0, "origin x")?;
    let z = int_arg(scope, args, 1, "origin z")?;
    let level = int_arg(scope, args, 2, "origin level")?;
    let away_x = int_arg(scope, args, 3, "threat x")?;
    let away_z = int_arg(scope, args, 4, "threat z")?;
    let factory = v8::Local::<v8::Function>::try_from(args.data())
        .map_err(|_| callback_v8::type_error(scope, "stepOffCandidates: invalid row shape"))?;
    let candidates =
        script::native::walk::step_off_candidates(WorldTile { x, z, level }, (away_x, away_z));
    let rows = v8::Array::new(scope, candidates.len() as i32);
    for (index, tile) in candidates.into_iter().enumerate() {
        let row = candidate_row(scope, &factory, tile)?;
        if !rows
            .set_index(scope, index as u32, row.into())
            .ok_or_else(|| callback_v8::type_error(scope, "stepOffCandidates: array row"))?
        {
            return Err(callback_v8::type_error(
                scope,
                "stepOffCandidates: array row",
            ));
        }
    }
    Ok(rows.into())
}

/// One candidate tile as a row object built from the shape `factory`.
fn candidate_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    factory: &v8::Local<'s, v8::Function>,
    tile: WorldTile,
) -> callback_v8::JsResult<'s, v8::Local<'s, v8::Object>> {
    let row = factory
        .new_instance(scope, &[])
        .ok_or_else(|| callback_v8::type_error(scope, "stepOffCandidates: row allocation"))?;
    for (field, value) in FIELDS.into_iter().zip([tile.x, tile.z, tile.level]) {
        set_row_field(scope, &row, field, value)?;
    }
    Ok(row)
}

fn set_row_field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: &v8::Local<'s, v8::Object>,
    field: &str,
    value: i32,
) -> callback_v8::JsResult<'s, ()> {
    let key = v8::String::new(scope, field)
        .ok_or_else(|| callback_v8::type_error(scope, "stepOffCandidates: key allocation"))?;
    let value = v8::Integer::new(scope, value).into();
    if !row
        .create_data_property(scope, key.into(), value)
        .ok_or_else(|| callback_v8::type_error(scope, "stepOffCandidates: row property"))?
    {
        return Err(callback_v8::type_error(
            scope,
            "stepOffCandidates: row property",
        ));
    }
    Ok(())
}
