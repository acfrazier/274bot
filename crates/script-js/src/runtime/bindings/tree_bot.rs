//! Native sequencing for the published `TreeBot` contract.

use crate::runtime::v8_runtime::Runtime;

use crate::materialize::callback_v8::{self as cb, Flow, JsResult, Poll};

/// Install the native TreeBot sequencing callback into one runtime.
pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_tree_loop", tree_loop)
}

fn tree_loop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = run(scope, args.get(0));
    cb::finish(scope, rv, result);
}

/// The `BranchTask` constructor that marks a branch node, and the property
/// keys a branch's `validate`, `success` and `failure` are read through.
struct BranchKeys<'s> {
    constructor: v8::Local<'s, v8::Object>,
    validate: v8::Local<'s, v8::Value>,
    success: v8::Local<'s, v8::Value>,
    failure: v8::Local<'s, v8::Value>,
}

fn run<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bot: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    if !scene_ready_or_log(scope, bot)? {
        return Ok(v8::undefined(scope).into());
    }

    let root = cb::call_method(scope, bot, "root", &[], "TreeBot.root")?;
    let global = scope.get_current_context().global(scope);
    let constructor = cb::get(scope, global.into(), "__rs2b0t_branch_task_ctor")?;
    let constructor = v8::Local::<v8::Object>::try_from(constructor)
        .map_err(|_| cb::type_error(scope, "BranchTask is not a constructor"))?;
    let validate_key = v8::String::new(scope, "validate")
        .ok_or_else(|| cb::type_error(scope, "TreeBot validate key"))?;
    let success_key = v8::String::new(scope, "success")
        .ok_or_else(|| cb::type_error(scope, "TreeBot success key"))?;
    let failure_key = v8::String::new(scope, "failure")
        .ok_or_else(|| cb::type_error(scope, "TreeBot failure key"))?;
    let keys = BranchKeys {
        constructor,
        validate: validate_key.into(),
        success: success_key.into(),
        failure: failure_key.into(),
    };

    let poll = Poll::default();
    let mut node = root;
    let leaf = loop {
        let flow = {
            v8::escapable_handle_scope!(let iteration_scope, scope);
            let result = iterate(iteration_scope, node, &keys, &poll);
            cb::iteration(iteration_scope, result)?
        };
        match flow {
            Flow::Continue(Some(next)) => node = next,
            Flow::Break(Some(leaf)) => break leaf,
            Flow::Continue(None) | Flow::Break(None) => {
                return Err(cb::type_error(scope, "TreeBot sequencing lost its node"));
            }
        }
    };

    cb::call_method(scope, leaf, "execute", &[], "LeafTask.execute")
}

fn iterate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Value>,
    keys: &BranchKeys<'s>,
    poll: &Poll,
) -> JsResult<'s, Flow<'s>> {
    poll.check(scope)?;
    let branch = cb::catching(scope, |scope| node.instance_of(scope, keys.constructor))?;
    if !branch {
        return Ok(Flow::Break(Some(node)));
    }

    let valid = call_cached(scope, node, keys.validate, "BranchTask.validate")?;
    let next = if cb::truthy(scope, valid) {
        call_cached(scope, node, keys.success, "BranchTask.success")?
    } else {
        call_cached(scope, node, keys.failure, "BranchTask.failure")?
    };
    Ok(Flow::Continue(Some(next)))
}

fn call_cached<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Value>,
    key: v8::Local<'s, v8::Value>,
    label: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let function = cb::catching(scope, |scope| target.to_object(scope)?.get(scope, key))?;
    cb::call(scope, function, target, &[], label)
}

/// Whether the game is in-game on scene 2. Otherwise logs the wait, at most
/// once per two seconds, and reports not ready.
fn scene_ready_or_log<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bot: v8::Local<'s, v8::Value>,
) -> JsResult<'s, bool> {
    let global = scope.get_current_context().global(scope);
    let (ingame, scene_state) = host_scene_snapshot(scope, global)?;
    if ingame.is_true() && scene_state.is_number() && scene_state.number_value(scope) == Some(2.0) {
        return Ok(true);
    }
    log_scene_wait(scope, global, bot, scene_state)?;
    Ok(false)
}

/// `(ingame, scene_state)` from the host's current snapshot.
fn host_scene_snapshot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
) -> JsResult<'s, (v8::Local<'s, v8::Value>, v8::Local<'s, v8::Value>)> {
    let host = cb::get(scope, global.into(), "__rs2b0t_host")?;
    let snapshot = cb::get(scope, host, "snapshot")?;
    let ingame = cb::get(scope, snapshot, "ingame")?;
    let scene_state = cb::get(scope, snapshot, "scene_state")?;
    Ok((ingame, scene_state))
}

fn log_scene_wait<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    bot: v8::Local<'s, v8::Value>,
    scene_state: v8::Local<'s, v8::Value>,
) -> JsResult<'s, ()> {
    let state = if scene_state.is_number() {
        scene_state.number_value(scope).unwrap_or(0.0)
    } else {
        0.0
    };
    let last = cb::get(scope, bot, "lastSceneWaitLogAt")?;
    let performance = cb::get(scope, global.into(), "performance")?;
    let now = cb::call_method(scope, performance, "now", &[], "performance.now")?;
    let elapsed = cb::sub(scope, now, last)?;
    let threshold = v8::Number::new(scope, 2000.0).into();
    if !cb::gt(scope, elapsed, threshold)? {
        return Ok(());
    }
    let key = cb::string(scope, "lastSceneWaitLogAt");
    let target = v8::Local::<v8::Object>::try_from(bot)
        .map_err(|_| cb::type_error(scope, "TreeBot is not an object"))?;
    let stored = cb::catching(scope, |scope| target.set(scope, key, now))?;
    if !stored {
        return Err(cb::type_error(
            scope,
            "Cannot assign to read only property 'lastSceneWaitLogAt'",
        ));
    }
    let message = format!("waiting for scene (state={state}) before tree");
    let message = cb::string(scope, &message);
    cb::call_method(scope, bot, "log", &[message], "TreeBot.log")?;
    Ok(())
}
