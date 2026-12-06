use super::*;
pub(super) fn start_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Promise>> {
    let (resolver, promise) = new_promise(scope)?;
    match start_inner(scope, args, resolver) {
        Ok(()) => Ok(promise),
        Err(Throw::Value(error)) => {
            settle_resolver(scope, resolver, error, true)?;
            Ok(promise)
        }
        Err(Throw::Terminated) => Err(Throw::Terminated),
    }
}

pub(super) fn start_inner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    outer_resolver: v8::Local<'s, v8::PromiseResolver>,
) -> JsResult<'s, ()> {
    let state = state_for_scope(scope)
        .ok_or_else(|| cb::type_error(scope, "ScriptActivity state is not installed"))?;
    let owner = owner_arg(scope, args.get(1))?;
    let (generation, context) = start_context(scope, &state, &args)?;
    let child = create_child(scope, &args)?;
    let activity_id = state.next_child_id.get();
    let next_id = activity_id
        .checked_add(1)
        .ok_or_else(|| cb::type_error(scope, "ScriptActivity id space exhausted"))?;
    let generation_value = v8::BigInt::new_from_u64(scope, generation);
    let child_id_value = v8::BigInt::new_from_u64(scope, activity_id);
    bind_child_callbacks(
        scope,
        &args,
        owner,
        child,
        generation_value.into(),
        child_id_value.into(),
    )?;
    let (inner_resolver, inner_promise) = new_promise(scope)?;
    let data = start_run_data(&args, owner, child, generation, activity_id);
    let (on_fulfilled, on_rejected) = run_callbacks(scope, &data)?;
    record_start(scope, &state, &context, &data, next_id, outer_resolver)?;
    if let Err(error) = attach_run(scope, activity_id, inner_promise, on_fulfilled, on_rejected) {
        context.clear_activity(activity_id);
        clear_active(scope, &state, generation, activity_id, owner);
        clear_pending_resolver(&state, activity_id);
        return Err(error);
    }
    let start_call = lineage_v8::enter_activity(scope, ActivityId(activity_id), |scope| {
        run_hook(scope, child, "onStart", "child.onStart")
    });
    settle_started(scope, inner_resolver, start_call)
}

/// The generation and context a `start` call runs under, when no activity is running.
fn start_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &ActivityState,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, (u64, Arc<ScriptRuntimeContext>)> {
    let Some(generation) = generation_arg(args.get(2)) else {
        return Err(Throw::Value(error_value(scope, "Script run has ended")?));
    };
    let Some(context) = context_for_generation(state, generation) else {
        return Err(Throw::Value(error_value(scope, "Script run has ended")?));
    };
    let current = context.snapshot().activity;
    if current.child_id.is_some() || current.in_flight || state.active.borrow().is_some() {
        return Err(Throw::Value(error_value(
            scope,
            "An activity is already running",
        )?));
    }
    Ok((generation, context))
}

/// The child the run's `meta.create` makes, checked to be a `LoopingBot`, with its settings bag
/// assigned.
fn create_child<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let meta = args.get(3);
    let create = cb::get(scope, meta, "create")?;
    let child = cb::call(scope, create, meta, &[], "meta.create")?;
    let looping_bot = v8::Local::<v8::Object>::try_from(args.get(6))
        .map_err(|_| cb::type_error(scope, "LoopingBot is not a constructor"))?;
    if !cb::catching(scope, |scope| child.instance_of(scope, looping_bot))? {
        let name_value = cb::get(scope, meta, "name")?;
        let name = cb::to_string(scope, name_value)?;
        return Err(Throw::Value(error_value(
            scope,
            &format!("{name} cannot run as an activity"),
        )?));
    }
    let settings = settings_bag(scope, meta, args.get(4), args.get(7))?;
    let settings_key = cb::string(scope, "settings");
    cb::assign(scope, child, settings_key, settings)?;
    Ok(child)
}

/// The `bindLog` and `bindFinish` callbacks the child receives, each over its run's data.
fn bind_child_callbacks<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    owner: v8::Local<'s, v8::Object>,
    child: v8::Local<'s, v8::Value>,
    generation: v8::Local<'s, v8::Value>,
    child_id: v8::Local<'s, v8::Value>,
) -> JsResult<'s, ()> {
    let log_data =
        activity_log_data(scope, owner, args.get(5), args.get(3), generation, child_id)?;
    let log_callback = build_callback(
        scope,
        activity_log_callback,
        log_data,
        "could not create ScriptActivity log callback",
    )?;
    cb::call_method(
        scope,
        child,
        "bindLog",
        &[log_callback.into()],
        "child.bindLog",
    )?;
    let finish_data = activity_finish_data(scope, owner, generation, child_id, args.get(14))?;
    let finish_callback = build_callback(
        scope,
        activity_finish_callback,
        finish_data,
        "could not create ScriptActivity finish callback",
    )?;
    cb::call_method(
        scope,
        child,
        "bindFinish",
        &[finish_callback.into()],
        "child.bindFinish",
    )?;
    Ok(())
}

fn start_run_data<'s>(
    args: &v8::FunctionCallbackArguments<'s>,
    owner: v8::Local<'s, v8::Object>,
    child: v8::Local<'s, v8::Value>,
    generation: u64,
    child_id: u64,
) -> RunData<'s> {
    RunData {
        owner,
        child,
        log: args.get(5),
        meta: args.get(3),
        generation,
        child_id,
        mode: "start",
        sustain: args.get(8),
        event_signal: args.get(9),
        run_manager: args.get(10),
        scheduler: args.get(11),
        script_aborted: args.get(12),
        activity_finished: args.get(14),
        bot_host: args.get(13),
    }
}

/// Records a start: the context takes the activity, the outer promise becomes pending, and the
/// run becomes the state's active one.
fn record_start<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &ActivityState,
    context: &ScriptRuntimeContext,
    data: &RunData<'s>,
    next_id: u64,
    outer_resolver: v8::Local<'s, v8::PromiseResolver>,
) -> JsResult<'s, ()> {
    let activity_id = data.child_id;
    if let Err(error) = context.start_activity(activity_id) {
        // The message each variant carries is the text ScriptActivity scripts read.
        return Err(Throw::Value(error_value(scope, &error.to_string())?));
    }
    if !context.begin_activity_start(activity_id) {
        context.clear_activity(activity_id);
        return Err(Throw::Value(error_value(
            scope,
            "An activity is already running",
        )?));
    }
    if !set_pending_resolver(scope, state, activity_id, outer_resolver) {
        context.clear_activity(activity_id);
        return Err(cb::type_error(
            scope,
            "ScriptActivity resolver is already pending",
        ));
    }
    state.next_child_id.set(next_id);
    *state.last_owner.borrow_mut() = Some(v8::Global::new(scope, data.owner));
    *state.active.borrow_mut() = Some(ActiveActivity {
        generation: data.generation,
        child_id: activity_id,
        owner: v8::Global::new(scope, data.owner),
        child: v8::Global::new(scope, data.child),
        log: v8::Global::new(scope, data.log),
        meta: v8::Global::new(scope, data.meta),
    });
    Ok(())
}

pub(super) fn loop_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Promise>> {
    let (resolver, promise) = new_promise(scope)?;
    match loop_inner(scope, args, resolver) {
        Ok(()) => Ok(promise),
        Err(Throw::Value(error)) => {
            settle_resolver(scope, resolver, error, true)?;
            Ok(promise)
        }
        Err(Throw::Terminated) => Err(Throw::Terminated),
    }
}

pub(super) fn loop_inner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    outer_resolver: v8::Local<'s, v8::PromiseResolver>,
) -> JsResult<'s, ()> {
    let state = state_for_scope(scope)
        .ok_or_else(|| cb::type_error(scope, "ScriptActivity state is not installed"))?;
    let undefined: v8::Local<'s, v8::Value> = v8::undefined(scope).into();
    let owner = owner_arg(scope, args.get(1))?;
    let Some(target) = loop_target(scope, &state, &args, owner) else {
        settle_resolver(scope, outer_resolver, undefined, false)?;
        return Ok(());
    };
    if !loop_admitted(scope, &target, args.get(8))? {
        settle_resolver(scope, outer_resolver, undefined, false)?;
        return Ok(());
    }
    let (inner_resolver, inner_promise) = new_promise(scope)?;
    let data = loop_run_data(&args, owner, &target);
    let (on_fulfilled, on_rejected) = run_callbacks(scope, &data)?;
    if !set_pending_resolver(scope, &state, target.activity_id, outer_resolver) {
        target.context.settle_activity_start(target.activity_id);
        return Err(cb::type_error(
            scope,
            "ScriptActivity resolver is already pending",
        ));
    }
    if let Err(error) = attach_run(
        scope,
        target.activity_id,
        inner_promise,
        on_fulfilled,
        on_rejected,
    ) {
        target.context.settle_activity_start(target.activity_id);
        clear_pending_resolver(&state, target.activity_id);
        return Err(error);
    }
    let loop_call = lineage_v8::enter_activity(scope, ActivityId(target.activity_id), |scope| {
        cb::call_method(scope, target.child, "loop", &[], "child.loop")
    });
    settle_started(scope, inner_resolver, loop_call)
}

/// The run a `loop` call drives, when its generation and owner name a live activity that is
/// not in flight.
struct LoopTarget<'s> {
    context: Arc<ScriptRuntimeContext>,
    activity_id: u64,
    child: v8::Local<'s, v8::Value>,
    log: v8::Local<'s, v8::Value>,
    meta: v8::Local<'s, v8::Value>,
    generation: u64,
}

fn loop_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &ActivityState,
    args: &v8::FunctionCallbackArguments<'s>,
    owner: v8::Local<'s, v8::Object>,
) -> Option<LoopTarget<'s>> {
    let generation = generation_arg(args.get(2))?;
    let context = context_for_generation(state, generation)?;
    let (activity_id, child, log, meta) = active_for_owner(scope, state, generation, owner)?;
    let snapshot = context.snapshot();
    if snapshot.state.aborted() || snapshot.activity.in_flight {
        return None;
    }
    Some(LoopTarget {
        context,
        activity_id,
        child,
        log,
        meta,
        generation,
    })
}

/// Whether the timing gates admit the loop now: the clock has reached the activity's next time
/// and the host's tick its next tick. An admitted loop begins.
fn loop_admitted<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: &LoopTarget<'s>,
    bot_host: v8::Local<'s, v8::Value>,
) -> JsResult<'s, bool> {
    let snapshot = target.context.snapshot();
    let now = performance_now(scope)?;
    let next_at = cb::num(scope, snapshot.activity.next_at_ms);
    if cb::lt(scope, now, next_at)? {
        return Ok(false);
    }
    let tick = cb::get(scope, bot_host, "tickCount")?;
    let next_tick = cb::num(scope, snapshot.activity.next_tick);
    if cb::lt(scope, tick, next_tick)? {
        return Ok(false);
    }
    let now_ms = cb::number(scope, now)?;
    let tick_number = cb::number(scope, tick)?;
    Ok(target
        .context
        .begin_activity_loop(target.activity_id, tick_number, now_ms))
}

fn loop_run_data<'s>(
    args: &v8::FunctionCallbackArguments<'s>,
    owner: v8::Local<'s, v8::Object>,
    target: &LoopTarget<'s>,
) -> RunData<'s> {
    RunData {
        owner,
        child: target.child,
        log: target.log,
        meta: target.meta,
        generation: target.generation,
        child_id: target.activity_id,
        mode: "loop",
        sustain: args.get(3),
        event_signal: args.get(4),
        run_manager: args.get(5),
        scheduler: args.get(6),
        script_aborted: args.get(7),
        activity_finished: args.get(9),
        bot_host: args.get(8),
    }
}

/// The values one ScriptActivity run callback needs, captured as its data object.
pub(super) struct RunData<'s> {
    owner: v8::Local<'s, v8::Object>,
    child: v8::Local<'s, v8::Value>,
    log: v8::Local<'s, v8::Value>,
    meta: v8::Local<'s, v8::Value>,
    generation: u64,
    child_id: u64,
    mode: &'static str,
    sustain: v8::Local<'s, v8::Value>,
    event_signal: v8::Local<'s, v8::Value>,
    run_manager: v8::Local<'s, v8::Value>,
    scheduler: v8::Local<'s, v8::Value>,
    script_aborted: v8::Local<'s, v8::Value>,
    activity_finished: v8::Local<'s, v8::Value>,
    bot_host: v8::Local<'s, v8::Value>,
}

pub(super) fn run_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: &RunData<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let generation_value = v8::BigInt::new_from_u64(scope, data.generation).into();
    let child_id_value = v8::BigInt::new_from_u64(scope, data.child_id).into();
    let mode_value = cb::string(scope, data.mode);
    cb::object(
        scope,
        &[
            ("owner", data.owner.into()),
            ("child", data.child),
            ("log", data.log),
            ("meta", data.meta),
            ("generation", generation_value),
            ("childId", child_id_value),
            ("mode", mode_value),
            ("Sustain", data.sustain),
            ("EventSignal", data.event_signal),
            ("RunManager", data.run_manager),
            ("Scheduler", data.scheduler),
            ("ScriptAborted", data.script_aborted),
            ("ActivityFinished", data.activity_finished),
            ("BotHost", data.bot_host),
        ],
    )
}

pub(super) fn activity_log_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    log: v8::Local<'s, v8::Value>,
    meta: v8::Local<'s, v8::Value>,
    generation: v8::Local<'s, v8::Value>,
    child_id: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    cb::object(
        scope,
        &[
            ("owner", owner.into()),
            ("log", log),
            ("meta", meta),
            ("generation", generation),
            ("childId", child_id),
        ],
    )
}

pub(super) fn activity_finish_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    generation: v8::Local<'s, v8::Value>,
    child_id: v8::Local<'s, v8::Value>,
    activity_finished: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    cb::object(
        scope,
        &[
            ("owner", owner.into()),
            ("generation", generation),
            ("childId", child_id),
            ("ActivityFinished", activity_finished),
        ],
    )
}

pub(super) fn build_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    callback: impl v8::MapFnTo<v8::FunctionCallback>,
    data: v8::Local<'s, v8::Value>,
    message: &str,
) -> JsResult<'s, v8::Local<'s, v8::Function>> {
    v8::Function::builder(callback)
        .data(data)
        .length(1)
        .build(scope)
        .ok_or_else(|| cb::type_error(scope, message))
}

/// The completion and rejection callbacks of one run, each over the run's data.
fn run_callbacks<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: &RunData<'s>,
) -> JsResult<'s, (v8::Local<'s, v8::Function>, v8::Local<'s, v8::Function>)> {
    let data = run_data(scope, data)?;
    let on_fulfilled = build_callback(
        scope,
        activity_run_fulfilled,
        data,
        "could not create ScriptActivity completion callback",
    )?;
    let on_rejected = build_callback(
        scope,
        activity_run_rejected,
        data,
        "could not create ScriptActivity rejection callback",
    )?;
    Ok((on_fulfilled, on_rejected))
}

/// Attaches the run's callbacks to its inner promise, inside the activity's lineage.
fn attach_run<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    activity_id: u64,
    inner_promise: v8::Local<'s, v8::Promise>,
    on_fulfilled: v8::Local<'s, v8::Function>,
    on_rejected: v8::Local<'s, v8::Function>,
) -> JsResult<'s, ()> {
    let attached = lineage_v8::enter_activity(scope, ActivityId(activity_id), |scope| {
        then_run(scope, inner_promise, on_fulfilled, on_rejected)
    });
    match attached {
        Ok(result) => result,
        Err(error) => Err(error),
    }
}

fn then_run<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    inner_promise: v8::Local<'s, v8::Promise>,
    on_fulfilled: v8::Local<'s, v8::Function>,
    on_rejected: v8::Local<'s, v8::Function>,
) -> JsResult<'s, ()> {
    cb::catching(scope, |scope| {
        inner_promise.then2(scope, on_fulfilled, on_rejected)
    })
    .map(|_| ())
}

/// Calls the child's `hook` when it has one, else gives `undefined`. `label` names the call in
/// errors.
pub(super) fn run_hook<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    child: v8::Local<'s, v8::Value>,
    hook: &str,
    label: &str,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let function = cb::get(scope, child, hook)?;
    if function.is_null_or_undefined() {
        Ok(v8::undefined(scope).into())
    } else {
        cb::call(scope, function, child, &[], label)
    }
}

/// Settles a run's inner promise with what its `onStart` or `loop` call produced.
fn settle_started<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    inner_resolver: v8::Local<'s, v8::PromiseResolver>,
    call: Result<JsResult<'s, v8::Local<'s, v8::Value>>, Throw<'s>>,
) -> JsResult<'s, ()> {
    match call {
        Ok(Ok(value)) => settle_resolver(scope, inner_resolver, value, false)?,
        Ok(Err(Throw::Value(error))) | Err(Throw::Value(error)) => {
            settle_resolver(scope, inner_resolver, error, true)?;
        }
        Ok(Err(Throw::Terminated)) | Err(Throw::Terminated) => return Err(Throw::Terminated),
    }
    Ok(())
}
