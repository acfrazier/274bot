//! Native materialization for the fixed eight-tile step-off candidate set.
use super::callback_v8 as cb;
use crate::js_engine::{CallArgs, JsResult, Scope, Val};
use crate::runtime::v8_runtime::Runtime;
use api::WorldTile;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_step_off_candidates", step_off_candidates)
}

fn int_arg<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    index: usize,
    name: &str,
) -> JsResult<'js, i32> {
    let value = args.get(scope, index);
    let number = cb::number(scope, &value)?;
    if !number.is_finite()
        || number.fract() != 0.0
        || number < f64::from(i32::MIN)
        || number > f64::from(i32::MAX)
    {
        return Err(cb::type_error(
            scope,
            &format!("stepOffCandidates: invalid {name}"),
        ));
    }
    Ok(number as i32)
}

fn step_off_candidates<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let x = int_arg(scope, &args, 0, "origin x")?;
    let z = int_arg(scope, &args, 1, "origin z")?;
    let level = int_arg(scope, &args, 2, "origin level")?;
    let away_x = int_arg(scope, &args, 3, "threat x")?;
    let away_z = int_arg(scope, &args, 4, "threat z")?;
    let candidates =
        script::native::walk::step_off_candidates(WorldTile { x, z, level }, (away_x, away_z));
    let rows = scope.new_array()?;
    for (index, tile) in candidates.into_iter().enumerate() {
        let row = cb::object(
            scope,
            &[
                ("x", cb::num(scope, f64::from(tile.x))),
                ("z", cb::num(scope, f64::from(tile.z))),
                ("level", cb::num(scope, f64::from(tile.level))),
            ],
        )?;
        rows.set(scope, index, row)?;
    }
    Ok(rows.into_val())
}
