use super::callback_v8 as cb;
use crate::js_engine::{CallArgs, JsResult, Scope, Val};
use crate::runtime::v8_runtime::Runtime;

const FACES: [(i32, i32); 4] = [(-1, 0), (0, 1), (1, 0), (0, -1)];
const TOWARD_SLACK: f64 = 4.0;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_walk_opening", walk_opening)
}

fn walk_opening<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let operation = cb::to_string(scope, &args.get(scope, 0))?;
    match operation.as_str() {
        "faceSteps" => face_steps(scope, args.get(scope, 1), args.get(scope, 2)),
        "openedNeighbour" => opened_neighbour(
            scope,
            args.get(scope, 1),
            args.get(scope, 2),
            args.get(scope, 3),
        ),
        "farSide" => far_side(
            scope,
            args.get(scope, 1),
            args.get(scope, 2),
            args.get(scope, 3),
        ),
        "isOpenableObstacle" => is_openable_obstacle(
            scope,
            args.get(scope, 1),
            args.get(scope, 2),
            args.get(scope, 3),
        ),
        "openOp" => first_op(scope, args.get(scope, 1), "^open"),
        "closeOp" => first_op(scope, args.get(scope, 1), "^close"),
        "towardDest" => toward_dest(
            scope,
            args.get(scope, 1),
            args.get(scope, 2),
            args.get(scope, 3),
        ),
        _ => Err(cb::not_impl(scope, "walkOpening")),
    }
}

fn face_steps<'js>(
    scope: &mut Scope<'js>,
    door: Val<'js>,
    can_step: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let can_step = cb::Callback::plain(scope, can_step, "canStep");
    let result = scope.new_array()?;
    for (index, _) in FACES.iter().enumerate() {
        let neighbour = face_tile(scope, &door, index)?;
        let answer = can_step.call(scope, &[door.clone(), neighbour])?;
        result.set(scope, index, answer)?;
    }
    Ok(result.into_val())
}

fn opened_neighbour<'js>(
    scope: &mut Scope<'js>,
    door: Val<'js>,
    before: Val<'js>,
    after: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let length = cb::array_length(scope, &after)?;
    for index in 0..length {
        let open = cb::get_index(scope, &after, index)?;
        if !cb::truthy(&open) {
            continue;
        }
        let was_open = cb::get_index(scope, &before, index)?;
        if cb::truthy(&was_open) {
            continue;
        }
        return face_tile(scope, &door, index as usize);
    }
    Ok(scope.null())
}

fn face_tile<'js>(scope: &mut Scope<'js>, door: &Val<'js>, face: usize) -> JsResult<'js, Val<'js>> {
    let Some((dx, dz)) = FACES.get(face) else {
        return Err(cb::type_error(scope, "door face is out of range"));
    };
    let x = cb::add(
        scope,
        cb::get(scope, door, "x")?,
        cb::num(scope, f64::from(*dx)),
    )?;
    let z = cb::add(
        scope,
        cb::get(scope, door, "z")?,
        cb::num(scope, f64::from(*dz)),
    )?;
    let level = cb::get(scope, door, "level")?;
    cb::object(scope, &[("x", x), ("z", z), ("level", level)])
}

fn far_side<'js>(
    scope: &mut Scope<'js>,
    door: Val<'js>,
    across: Val<'js>,
    here: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let here_x = cb::get(scope, &here, "x")?;
    let door_x = cb::get(scope, &door, "x")?;
    if here_x.strict_equals(&door_x) {
        let here_z = cb::get(scope, &here, "z")?;
        let door_z = cb::get(scope, &door, "z")?;
        if here_z.strict_equals(&door_z) {
            return Ok(across);
        }
    }
    let here_x = cb::get(scope, &here, "x")?;
    let across_x = cb::get(scope, &across, "x")?;
    if here_x.strict_equals(&across_x) {
        let here_z = cb::get(scope, &here, "z")?;
        let across_z = cb::get(scope, &across, "z")?;
        if here_z.strict_equals(&across_z) {
            return Ok(door);
        }
    }
    let across_distance = chebyshev(scope, &here, &across)?;
    let door_distance = chebyshev(scope, &here, &door)?;
    Ok(if across_distance >= door_distance {
        across
    } else {
        door
    })
}

fn is_openable_obstacle<'js>(
    scope: &mut Scope<'js>,
    name: Val<'js>,
    actions: Val<'js>,
    obstacles: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let name = if name.is_null_or_undefined() {
        cb::string(scope, "")
    } else {
        name
    };
    let name = cb::call_method(scope, &name, "toLowerCase", &[], "toLowerCase")?;
    let obstacle_count = cb::array_length(scope, &obstacles)?;
    let poll = cb::Poll::default();
    let mut matched = false;
    for index in 0..obstacle_count {
        poll.check(scope)?;
        if !cb::has_index(scope, &obstacles, index)? {
            continue;
        }
        let keyword = cb::get_index(scope, &obstacles, index)?;
        let includes = cb::call_method(scope, &name, "includes", &[keyword], "includes")?;
        if cb::truthy(&includes) {
            matched = true;
            break;
        }
    }
    if !matched {
        return Ok(cb::boolean(scope, false));
    }

    let action_count = cb::array_length(scope, &actions)?;
    if action_count == 0 {
        return Ok(cb::boolean(scope, false));
    }
    let regex = prefix_regex(scope, "^open")?;
    for index in 0..action_count {
        poll.check(scope)?;
        if !cb::has_index(scope, &actions, index)? {
            continue;
        }
        let action = cb::get_index(scope, &actions, index)?;
        if regex_test(scope, &regex, &action)? {
            return Ok(cb::boolean(scope, true));
        }
    }
    Ok(cb::boolean(scope, false))
}

fn first_op<'js>(
    scope: &mut Scope<'js>,
    actions: Val<'js>,
    pattern: &str,
) -> JsResult<'js, Val<'js>> {
    let count = cb::array_length(scope, &actions)?;
    if count == 0 {
        return Ok(scope.null());
    }
    let regex = prefix_regex(scope, pattern)?;
    let poll = cb::Poll::default();
    for index in 0..count {
        poll.check(scope)?;
        let action = cb::get_index(scope, &actions, index)?;
        if regex_test(scope, &regex, &action)? {
            return Ok(action);
        }
    }
    Ok(scope.null())
}

fn prefix_regex<'js>(scope: &Scope<'js>, pattern: &str) -> JsResult<'js, Val<'js>> {
    let global = scope.global().into_val();
    let ctor = cb::get(scope, &global, "RegExp")?;
    let args = [cb::string(scope, pattern), cb::string(scope, "i")];
    cb::construct(scope, &ctor, &args, "RegExp")
}

fn regex_test<'js>(
    scope: &mut Scope<'js>,
    regex: &Val<'js>,
    value: &Val<'js>,
) -> JsResult<'js, bool> {
    let result = cb::call_method(
        scope,
        regex,
        "test",
        std::slice::from_ref(value),
        "RegExp.test",
    )?;
    Ok(cb::truthy(&result))
}

fn toward_dest<'js>(
    scope: &mut Scope<'js>,
    door: Val<'js>,
    here: Val<'js>,
    dest: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let door_distance = chebyshev(scope, &door, &dest)?;
    let here_distance = chebyshev(scope, &here, &dest)?;
    Ok(cb::boolean(
        scope,
        door_distance <= here_distance + TOWARD_SLACK,
    ))
}

fn chebyshev<'js>(scope: &Scope<'js>, a: &Val<'js>, b: &Val<'js>) -> JsResult<'js, f64> {
    let ax = cb::number(scope, &cb::get(scope, a, "x")?)?;
    let bx = cb::number(scope, &cb::get(scope, b, "x")?)?;
    let az = cb::number(scope, &cb::get(scope, a, "z")?)?;
    let bz = cb::number(scope, &cb::get(scope, b, "z")?)?;
    let dx = (ax - bx).abs();
    let dz = (az - bz).abs();
    Ok(if dx.is_nan() || dz.is_nan() {
        f64::NAN
    } else {
        dx.max(dz)
    })
}
