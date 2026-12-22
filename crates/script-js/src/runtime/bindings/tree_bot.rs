//! Native sequencing for the published `TreeBot` contract.

use crate::js_engine::{CallArgs, JsResult, Obj, RootFn, Scope, Val};
use crate::materialize::callback_v8::{self as cb, Poll};
use crate::runtime::v8_runtime::Runtime;
use std::rc::Rc;

/// Native operators that can run script hooks (`Symbol.hasInstance` and setters).
struct TreeOps {
    instance_of: RootFn,
    set: RootFn,
}

/// Install the native TreeBot sequencing callback into one runtime.
pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    runtime.with_scope(|scope| {
        let op = scope
            .eval("(node, ctor) => node instanceof ctor")
            .map_err(|_| "TreeBot instanceof")?
            .as_fn()
            .ok_or("TreeBot instanceof")?;
        let set = scope
            .eval("Reflect.set")
            .map_err(|_| "TreeBot Reflect.set")?
            .as_fn()
            .ok_or("TreeBot Reflect.set")?;
        scope.set_slot(Rc::new(TreeOps {
            instance_of: RootFn::new(scope, op),
            set: RootFn::new(scope, set),
        }));
        cb::install_in(scope, "__rs2b0t_tree_loop", tree_loop)
    })
}

fn tree_loop<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let bot = args.get(scope, 0);
    let global = scope.global();
    if !scene_ready_or_log(scope, &global, &bot)? {
        return Ok(scope.undefined());
    }

    let mut node = cb::call_method(scope, &bot, "root", &[], "TreeBot.root")?;
    let constructor = global.get(scope, "__rs2b0t_branch_task_ctor")?;
    if !constructor.is_object() {
        return Err(cb::type_error(scope, "BranchTask is not a constructor"));
    }
    let instance_of = scope
        .slot::<TreeOps>()
        .and_then(|ops| ops.instance_of.open(scope))
        .ok_or_else(|| cb::type_error(scope, "TreeBot instanceof"))?;
    let poll = Poll::default();
    loop {
        poll.check(scope)?;
        let branch = instance_of.call(
            scope,
            scope.undefined(),
            &[node.clone(), constructor.clone()],
        )?;
        if !branch.is_true() {
            return cb::call_method(scope, &node, "execute", &[], "LeafTask.execute");
        }
        let valid = cb::call_method(scope, &node, "validate", &[], "BranchTask.validate")?;
        node = if cb::truthy(&valid) {
            cb::call_method(scope, &node, "success", &[], "BranchTask.success")?
        } else {
            cb::call_method(scope, &node, "failure", &[], "BranchTask.failure")?
        };
    }
}

/// Whether the game is in-game on scene 2. Otherwise logs the wait, at most
/// once per two seconds, and reports not ready.
fn scene_ready_or_log<'js>(
    scope: &Scope<'js>,
    global: &Obj<'js>,
    bot: &Val<'js>,
) -> JsResult<'js, bool> {
    let host = global.get(scope, "__rs2b0t_host")?;
    let snapshot = cb::get(scope, &host, "snapshot")?;
    let ingame = cb::get(scope, &snapshot, "ingame")?;
    let scene_state = cb::get(scope, &snapshot, "scene_state")?;
    if ingame.is_true() && scene_state.as_f64() == Some(2.0) {
        return Ok(true);
    }
    log_scene_wait(scope, global, bot, scene_state.as_f64().unwrap_or(0.0))?;
    Ok(false)
}

fn log_scene_wait<'js>(
    scope: &Scope<'js>,
    global: &Obj<'js>,
    bot: &Val<'js>,
    state: f64,
) -> JsResult<'js, ()> {
    let last = cb::get(scope, bot, "lastSceneWaitLogAt")?;
    let performance = global.get(scope, "performance")?;
    let now = cb::call_method(scope, &performance, "now", &[], "performance.now")?;
    let elapsed = cb::sub(scope, now.clone(), last)?;
    if !cb::gt(scope, elapsed, scope.num(2000.0))? {
        return Ok(());
    }
    if !bot.is_object() {
        return Err(cb::type_error(scope, "TreeBot is not an object"));
    }
    let set = scope
        .slot::<TreeOps>()
        .and_then(|ops| ops.set.open(scope))
        .ok_or_else(|| cb::type_error(scope, "TreeBot Reflect.set"))?;
    let key = scope.string("lastSceneWaitLogAt")?;
    let stored = set.call(scope, scope.undefined(), &[bot.clone(), key, now])?;
    if !stored.is_true() {
        return Err(cb::type_error(
            scope,
            "Cannot assign to read only property 'lastSceneWaitLogAt'",
        ));
    }
    let message = format!("waiting for scene (state={state}) before tree");
    cb::call_method(
        scope,
        bot,
        "log",
        &[cb::string(scope, &message)],
        "TreeBot.log",
    )?;
    Ok(())
}
