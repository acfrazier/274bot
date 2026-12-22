use super::*;
/// Both methods are async: a synchronous failure rejects the outer promise.
pub(super) fn run_promise<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
    run: impl FnOnce(&mut Scope<'js>, CallArgs<'js>, &OuterResolver<'js>) -> JsResult<'js, ()>,
) -> JsResult<'js, Val<'js>> {
    let (promise, resolve, reject) = new_promise(scope)?.into_parts();
    let resolver = OuterResolver { resolve, reject };
    match run(scope, args, &resolver) {
        Ok(()) => {}
        Err(Throw::Value(error)) => resolver.settle(scope, Some(error))?,
        Err(Throw::Terminated) => return Err(Throw::Terminated),
    }
    Ok(promise.into_val())
}

pub(super) fn start_inner<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
    outer_resolver: &OuterResolver<'js>,
) -> JsResult<'js, ()> {
    let state = state_for_scope(scope)
        .ok_or_else(|| cb::type_error(scope, "ScriptActivity state is not installed"))?;
    let owner = owner_arg(scope, args.get(scope, 1))?;
    let (generation, context) = start_context(scope, &state, &args)?;
    let child = create_child(scope, &args)?;
    let activity_id = state.next_child_id.get();
    let next_id = activity_id
        .checked_add(1)
        .ok_or_else(|| cb::type_error(scope, "ScriptActivity id space exhausted"))?;
    bind_child_callbacks(scope, &args, &owner, &child, generation, activity_id)?;
    let inner_resolver = new_promise(scope)?;
    let data = start_run_data(scope, &args, owner, child, generation, activity_id);
    let (on_fulfilled, on_rejected) = run_callbacks(scope, &data)?;
    record_start(scope, &state, &context, &data, next_id, outer_resolver)?;
    if let Err(error) = attach_run(
        scope,
        activity_id,
        inner_resolver.promise(),
        on_fulfilled,
        on_rejected,
    ) {
        context.clear_activity(activity_id);
        clear_active(scope, &state, generation, activity_id, &data.owner);
        clear_pending_resolver(&state, activity_id);
        return Err(error);
    }
    let start_call = lineage_v8::enter_activity(scope, ActivityId(activity_id), |scope| {
        run_hook(scope, &data.child, "onStart", "child.onStart")
    });
    settle_started(scope, inner_resolver, start_call)
}

/// The generation and context a `start` call runs under, when no activity is running.
fn start_context<'js>(
    scope: &mut Scope<'js>,
    state: &ActivityState,
    args: &CallArgs<'js>,
) -> JsResult<'js, (u64, Arc<ScriptRuntimeContext>)> {
    let Some(generation) = generation_arg(&args.get(scope, 2)) else {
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
fn create_child<'js>(scope: &mut Scope<'js>, args: &CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let meta = args.get(scope, 3);
    let create = cb::get(scope, &meta, "create")?;
    let child = cb::call(scope, &create, meta.clone(), &[], "meta.create")?;
    let looping_bot = args.get(scope, 6);
    if !looping_bot.is_object() {
        return Err(cb::type_error(scope, "LoopingBot is not a constructor"));
    }
    if !check_instance(scope, &child, looping_bot)? {
        let name_value = cb::get(scope, &meta, "name")?;
        let name = cb::to_string(scope, &name_value)?;
        return Err(Throw::Value(error_value(
            scope,
            &format!("{name} cannot run as an activity"),
        )?));
    }
    let settings = settings_bag(scope, meta, args.get(scope, 4), args.get(scope, 7))?;
    let settings_key = cb::string(scope, "settings");
    cb::assign(scope, child.clone(), settings_key, settings)?;
    Ok(child)
}

/// The `bindLog` and `bindFinish` callbacks the child receives, each over its run's data.
fn bind_child_callbacks<'js>(
    scope: &mut Scope<'js>,
    args: &CallArgs<'js>,
    owner: &Obj<'js>,
    child: &Val<'js>,
    generation: u64,
    child_id: u64,
) -> JsResult<'js, ()> {
    let generation = scope.big_int_u64(generation)?;
    let child_id = scope.big_int_u64(child_id)?;
    let log_data = cb::object(
        scope,
        &[
            ("owner", owner.as_val()),
            ("log", args.get(scope, 5)),
            ("meta", args.get(scope, 3)),
            ("generation", generation.clone()),
            ("childId", child_id.clone()),
        ],
    )?;
    let log_callback = build_callback(
        scope,
        activity_log_callback,
        log_data,
        "could not create ScriptActivity log callback",
    )?;
    cb::call_method(scope, child, "bindLog", &[log_callback], "child.bindLog")?;
    let finish_data = cb::object(
        scope,
        &[
            ("owner", owner.as_val()),
            ("generation", generation),
            ("childId", child_id),
            ("ActivityFinished", args.get(scope, 14)),
        ],
    )?;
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
        &[finish_callback],
        "child.bindFinish",
    )?;
    Ok(())
}

fn start_run_data<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    owner: Obj<'js>,
    child: Val<'js>,
    generation: u64,
    child_id: u64,
) -> RunData<'js> {
    RunData {
        owner,
        child,
        log: args.get(scope, 5),
        generation,
        child_id,
        mode: "start",
        scheduler: args.get(scope, 11),
        script_aborted: args.get(scope, 12),
        activity_finished: args.get(scope, 14),
        bot_host: args.get(scope, 13),
    }
}

/// Records a start: the context takes the activity, the outer promise becomes pending, and the
/// run becomes the state's active one.
fn record_start<'js>(
    scope: &mut Scope<'js>,
    state: &ActivityState,
    context: &ScriptRuntimeContext,
    data: &RunData<'js>,
    next_id: u64,
    outer_resolver: &OuterResolver<'js>,
) -> JsResult<'js, ()> {
    let activity_id = data.child_id;
    if let Err(error) = context.start_activity(activity_id) {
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
    *state.last_owner.borrow_mut() = Some(RootObj::new(scope, data.owner.clone()));
    *state.active.borrow_mut() = Some(ActiveActivity {
        generation: data.generation,
        child_id: activity_id,
        owner: RootObj::new(scope, data.owner.clone()),
        child: RootVal::new(scope, data.child.clone()),
        log: RootVal::new(scope, data.log.clone()),
    });
    Ok(())
}

pub(super) fn loop_inner<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
    outer_resolver: &OuterResolver<'js>,
) -> JsResult<'js, ()> {
    let state = state_for_scope(scope)
        .ok_or_else(|| cb::type_error(scope, "ScriptActivity state is not installed"))?;
    let owner = owner_arg(scope, args.get(scope, 1))?;
    let Some(target) = loop_target(scope, &state, &args, &owner) else {
        return outer_resolver.settle(scope, None);
    };
    if !loop_admitted(scope, &target, args.get(scope, 8))? {
        return outer_resolver.settle(scope, None);
    }
    let inner_resolver = new_promise(scope)?;
    let data = loop_run_data(scope, &args, owner, &target);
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
        inner_resolver.promise(),
        on_fulfilled,
        on_rejected,
    ) {
        target.context.settle_activity_start(target.activity_id);
        clear_pending_resolver(&state, target.activity_id);
        return Err(error);
    }
    let loop_call = lineage_v8::enter_activity(scope, ActivityId(target.activity_id), |scope| {
        cb::call_method(scope, &target.child, "loop", &[], "child.loop")
    });
    settle_started(scope, inner_resolver, loop_call)
}

/// The run a `loop` call drives, when its generation and owner name a live activity that is
/// not in flight.
struct LoopTarget<'js> {
    context: Arc<ScriptRuntimeContext>,
    activity_id: u64,
    child: Val<'js>,
    log: Val<'js>,
    generation: u64,
}

fn loop_target<'js>(
    scope: &mut Scope<'js>,
    state: &ActivityState,
    args: &CallArgs<'js>,
    owner: &Obj<'js>,
) -> Option<LoopTarget<'js>> {
    let generation = generation_arg(&args.get(scope, 2))?;
    let context = context_for_generation(state, generation)?;
    let (activity_id, child, log) = active_for_owner(scope, state, generation, owner)?;
    let snapshot = context.snapshot();
    if snapshot.state.aborted() || snapshot.activity.in_flight {
        return None;
    }
    Some(LoopTarget {
        context,
        activity_id,
        child,
        log,
        generation,
    })
}

/// Whether the timing gates admit the loop now: the clock has reached the activity's next time
/// and the host's tick its next tick. An admitted loop begins.
fn loop_admitted<'js>(
    scope: &mut Scope<'js>,
    target: &LoopTarget<'js>,
    bot_host: Val<'js>,
) -> JsResult<'js, bool> {
    let snapshot = target.context.snapshot();
    let now = performance_now(scope)?;
    let next_at = cb::num(scope, snapshot.activity.next_at_ms);
    if cb::lt(scope, now.clone(), next_at)? {
        return Ok(false);
    }
    let tick = cb::get(scope, &bot_host, "tickCount")?;
    let next_tick = cb::num(scope, snapshot.activity.next_tick);
    if cb::lt(scope, tick.clone(), next_tick)? {
        return Ok(false);
    }
    let now_ms = cb::number(scope, &now)?;
    let tick_number = cb::number(scope, &tick)?;
    Ok(target
        .context
        .begin_activity_loop(target.activity_id, tick_number, now_ms))
}

fn loop_run_data<'js>(
    scope: &Scope<'js>,
    args: &CallArgs<'js>,
    owner: Obj<'js>,
    target: &LoopTarget<'js>,
) -> RunData<'js> {
    RunData {
        owner,
        child: target.child.clone(),
        log: target.log.clone(),
        generation: target.generation,
        child_id: target.activity_id,
        mode: "loop",
        scheduler: args.get(scope, 6),
        script_aborted: args.get(scope, 7),
        activity_finished: args.get(scope, 9),
        bot_host: args.get(scope, 8),
    }
}

/// The values one ScriptActivity run callback needs, captured as its data object.
pub(super) struct RunData<'js> {
    owner: Obj<'js>,
    child: Val<'js>,
    log: Val<'js>,
    generation: u64,
    child_id: u64,
    mode: &'static str,
    scheduler: Val<'js>,
    script_aborted: Val<'js>,
    activity_finished: Val<'js>,
    bot_host: Val<'js>,
}

pub(super) fn run_data<'js>(
    scope: &mut Scope<'js>,
    data: &RunData<'js>,
) -> JsResult<'js, Val<'js>> {
    let generation_value = scope.big_int_u64(data.generation)?;
    let child_id_value = scope.big_int_u64(data.child_id)?;
    let mode_value = cb::string(scope, data.mode);
    cb::object(
        scope,
        &[
            ("owner", data.owner.as_val()),
            ("child", data.child.clone()),
            ("log", data.log.clone()),
            ("generation", generation_value),
            ("childId", child_id_value),
            ("mode", mode_value),
            ("Scheduler", data.scheduler.clone()),
            ("ScriptAborted", data.script_aborted.clone()),
            ("ActivityFinished", data.activity_finished.clone()),
            ("BotHost", data.bot_host.clone()),
        ],
    )
}

/// The JS wrapper captures the data and preserves the callback's arity of one.
fn build_callback<'js>(
    scope: &Scope<'js>,
    callback: impl for<'a> Fn(&mut Scope<'a>, CallArgs<'a>) -> JsResult<'a, Val<'a>> + 'static,
    data: Val<'js>,
    message: &str,
) -> JsResult<'js, Val<'js>> {
    let bind = state_for_scope(scope)
        .and_then(|state| state.bind_callback.open(scope))
        .ok_or_else(|| cb::type_error(scope, message))?;
    let function = scope.new_fn(callback).map_err(|error| match error {
        Throw::Terminated => Throw::Terminated,
        Throw::Value(_) => cb::type_error(scope, message),
    })?;
    bind.call(scope, scope.undefined(), &[function.into_val(), data])
}

/// The completion and rejection callbacks of one run, each over the run's data.
fn run_callbacks<'js>(
    scope: &mut Scope<'js>,
    data: &RunData<'js>,
) -> JsResult<'js, (Val<'js>, Val<'js>)> {
    let data = run_data(scope, data)?;
    let on_fulfilled = build_callback(
        scope,
        activity_run_fulfilled,
        data.clone(),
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
fn attach_run<'js>(
    scope: &mut Scope<'js>,
    activity_id: u64,
    inner_promise: PromiseVal<'js>,
    on_fulfilled: Val<'js>,
    on_rejected: Val<'js>,
) -> JsResult<'js, ()> {
    let then = state_for_scope(scope)
        .and_then(|state| state.then.open(scope))
        .ok_or_else(|| cb::type_error(scope, "ScriptActivity state is not installed"))?;
    lineage_v8::enter_activity(scope, ActivityId(activity_id), |scope| {
        then.call(
            scope,
            inner_promise.into_val(),
            &[on_fulfilled, on_rejected],
        )
    })??;
    Ok(())
}

/// Calls the child's `hook` when it has one, else gives `undefined`. `label` names the call in
/// errors.
pub(super) fn run_hook<'js>(
    scope: &mut Scope<'js>,
    child: &Val<'js>,
    hook: &str,
    label: &str,
) -> JsResult<'js, Val<'js>> {
    let function = cb::get(scope, child, hook)?;
    if function.is_null_or_undefined() {
        Ok(scope.undefined())
    } else {
        cb::call(scope, &function, child.clone(), &[], label)
    }
}

/// Settles a run's inner promise with what its `onStart` or `loop` call produced.
fn settle_started<'js>(
    scope: &mut Scope<'js>,
    inner_resolver: ResolverVal<'js>,
    call: Result<JsResult<'js, Val<'js>>, Throw<'js>>,
) -> JsResult<'js, ()> {
    match call {
        Ok(Ok(value)) => inner_resolver.resolve(scope, value),
        Ok(Err(Throw::Value(error))) | Err(Throw::Value(error)) => {
            inner_resolver.reject(scope, error)
        }
        Ok(Err(Throw::Terminated)) | Err(Throw::Terminated) => Err(Throw::Terminated),
    }
}
