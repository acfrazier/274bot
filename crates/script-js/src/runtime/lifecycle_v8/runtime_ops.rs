use super::*;
use script::surface::ScriptRuntimeSnapshot;

pub(super) fn runtime_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = dispatch_runtime(scope, args);
    cb::finish(scope, rv, result);
}

pub(super) fn dispatch_runtime<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let operation = args.get(0);
    if !operation.is_string() {
        return Err(cb::type_error(
            scope,
            "ScriptRunner runtime operation must be a string",
        ));
    }
    let operation = operation.to_rust_string_lossy(scope);
    runtime_op(scope, &operation, args.get(1), args.get(2))
}

/// The facts one runtime operation reads: the registry state, the run's context and snapshot, and
/// whether the caller's generation, when it gave one, still names the run.
struct RunFacts {
    state: Rc<RegistryState>,
    context: Option<Arc<ScriptRuntimeContext>>,
    snapshot: Option<ScriptRuntimeSnapshot>,
    run_state: RuntimeRunState,
    requested_generation: Option<u64>,
    generation_matches: bool,
}

impl RunFacts {
    /// The generation the run's snapshot reports, when there is a run.
    fn generation(&self) -> Option<u64> {
        self.snapshot.as_ref().map(|snapshot| snapshot.generation)
    }

    /// Whether the run is running, paused or stopping.
    fn is_live(&self) -> bool {
        matches!(
            self.run_state,
            RuntimeRunState::Running | RuntimeRunState::Paused | RuntimeRunState::Stopping
        )
    }
}

/// One ScriptRunner runtime operation. `arg1` is the run generation the
/// caller holds (a BigInt) when it holds one; `arg2` is a setter's value.
pub(super) fn runtime_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    operation: &str,
    arg1: v8::Local<'s, v8::Value>,
    arg2: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let facts = run_facts(scope, arg1)?;
    run_status_op(scope, &facts, operation, arg1, arg2)
}

fn run_facts<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    arg1: v8::Local<'s, v8::Value>,
) -> JsResult<'s, RunFacts> {
    let state = state_for_scope(scope)
        .ok_or_else(|| cb::type_error(scope, "ScriptRunner runtime state is not installed"))?;
    let context = state.runtime_context.borrow().as_ref().map(Arc::clone);
    let snapshot = context.as_ref().map(|context| context.snapshot());
    let run_state = match snapshot
        .as_ref()
        .map_or(RuntimeRunState::Idle, |snapshot| snapshot.state)
    {
        // The slot still runs the isolate while the run retires on its own.
        RuntimeRunState::Running | RuntimeRunState::Paused
            if state.clean_stop.borrow().is_some() =>
        {
            RuntimeRunState::Stopping
        }
        run_state => run_state,
    };
    let requested_generation = generation_arg(arg1);
    let generation_matches = match requested_generation {
        None => true,
        Some(requested) => snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.generation == requested),
    };
    Ok(RunFacts {
        state,
        context,
        snapshot,
        run_state,
        requested_generation,
        generation_matches,
    })
}

/// The queries about the run's state and context; any other operation goes on to
/// `run_info_op`.
fn run_status_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: &RunFacts,
    operation: &str,
    arg1: v8::Local<'s, v8::Value>,
    arg2: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    match operation {
        "hasContext" => Ok(v8::Boolean::new(scope, facts.context.is_some()).into()),
        "contextView" => context_view(scope, &facts.state, facts.generation()),
        "activeContext" => active_context(scope, facts),
        "activeEvent" => active_event(scope, facts),
        "state" => {
            let run_state = if facts.generation_matches {
                facts.run_state.as_str()
            } else {
                RuntimeRunState::Stopped.as_str()
            };
            Ok(cb::string(scope, run_state).into())
        }
        "active" => {
            let active = facts.generation_matches && facts.is_live();
            Ok(v8::Boolean::new(scope, active).into())
        }
        "aborted" => {
            let aborted = !facts.generation_matches || facts.run_state.aborted();
            Ok(v8::Boolean::new(scope, aborted).into())
        }
        _ => run_info_op(scope, facts, operation, arg1, arg2),
    }
}

/// The run's context view while the run is live, else `null`.
fn active_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: &RunFacts,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    if facts.is_live() {
        context_view(scope, &facts.state, facts.generation())
    } else {
        Ok(v8::null(scope).into())
    }
}

/// The posted active event, when the caller's generation names the run; else `null`.
fn active_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: &RunFacts,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    if facts.requested_generation.is_none() || !facts.generation_matches {
        Ok(v8::null(scope).into())
    } else {
        posted_active_event(scope)
    }
}

/// The reads of the run's stop reason, source, hold and metadata, and of the current activity;
/// any other operation goes on to `run_control_op`.
fn run_info_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: &RunFacts,
    operation: &str,
    arg1: v8::Local<'s, v8::Value>,
    arg2: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    match operation {
        "isBotManifest" => {
            let is_manifest = is_bot_manifest(scope, arg1)?;
            Ok(v8::Boolean::new(scope, is_manifest).into())
        }
        "stopReason" => Ok(text_or_null(scope, stop_reason_text(facts))),
        "watchdogHold" => {
            let hold = facts
                .context
                .as_ref()
                .filter(|_| facts.generation_matches)
                .and_then(|context| context.watchdog_hold());
            Ok(text_or_null(scope, hold))
        }
        "sourceIdentity" => {
            let identity = facts
                .snapshot
                .as_ref()
                .filter(|_| facts.generation_matches)
                .and_then(|snapshot| snapshot.source_identity.clone());
            Ok(text_or_null(scope, identity))
        }
        "meta" => runtime_metadata(scope, &facts.state, facts.context.as_ref()),
        "activityId" => Ok(match lineage_v8::current_activity_id(scope) {
            Some(id) => v8::BigInt::new_from_u64(scope, id.0).into(),
            None => v8::null(scope).into(),
        }),
        _ => run_control_op(scope, facts, operation, arg1, arg2),
    }
}

/// The operations that change the run: a stop request, the watchdog hold, pause, resume, and the
/// waits of the current activity.
fn run_control_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: &RunFacts,
    operation: &str,
    arg1: v8::Local<'s, v8::Value>,
    arg2: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    match operation {
        // `arg1` is the reason and `arg2` marks `requestFinish`.
        "requestStop" => {
            request_clean_stop(scope, &facts.state, arg1, arg2)?;
            Ok(v8::undefined(scope).into())
        }
        "setWatchdogHold" => set_watchdog_hold(scope, facts, arg2),
        "pause" => {
            let paused = facts
                .context
                .as_ref()
                .is_some_and(|context| context.request_pause());
            Ok(v8::Boolean::new(scope, paused).into())
        }
        "resume" => {
            let resumed = facts
                .context
                .as_ref()
                .is_some_and(|context| context.request_resume());
            Ok(v8::Boolean::new(scope, resumed).into())
        }
        "abortWaiters" => abort_active_waiters(scope, facts),
        _ => Err(cb::type_error(
            scope,
            "unknown ScriptRunner runtime operation",
        )),
    }
}

/// The run's stop reason: the snapshot's while the generation matches, else the clean stop's.
fn stop_reason_text(facts: &RunFacts) -> Option<String> {
    facts
        .snapshot
        .as_ref()
        .filter(|_| facts.generation_matches)
        .and_then(|snapshot| snapshot.stop_reason.clone())
        .or_else(|| clean_stop_reason(facts))
}

fn clean_stop_reason(facts: &RunFacts) -> Option<String> {
    facts
        .state
        .clean_stop
        .borrow()
        .as_ref()
        .filter(|_| facts.generation_matches)
        .and_then(|request| request.reason.clone())
}

/// The text as a string value, or `null` when there is none.
fn text_or_null<'s>(scope: &mut v8::PinScope<'s, '_>, text: Option<String>) -> v8::Local<'s, v8::Value> {
    match text {
        Some(text) => cb::string(scope, &text).into(),
        None => v8::null(scope).into(),
    }
}

/// `setWatchdogHold`: sets the run's watchdog hold to the string `value`, or clears it for `null`.
/// `false` when the caller's generation does not name the run.
fn set_watchdog_hold<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: &RunFacts,
    value: v8::Local<'s, v8::Value>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let Some(context) = facts
        .context
        .as_ref()
        .filter(|_| facts.requested_generation.is_some() && facts.generation_matches)
    else {
        return Ok(v8::Boolean::new(scope, false).into());
    };
    let hold = if value.is_null_or_undefined() {
        None
    } else {
        Some(cb::to_string(scope, value)?)
    };
    context.set_watchdog_hold(hold);
    Ok(v8::Boolean::new(scope, true).into())
}

/// `abortWaiters`: rejects the waits of the current activity, or every wait of an aborted run
/// when no activity is current.
fn abort_active_waiters<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: &RunFacts,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    if !facts.generation_matches {
        return Ok(v8::undefined(scope).into());
    }
    let target = match lineage_v8::current_activity_id(scope) {
        Some(id) => WaiterScope::Activity(id),
        None if facts.run_state.aborted() => WaiterScope::All,
        None => WaiterScope::Root,
    };
    abort_waiters(scope, target, None)
}

pub(super) fn runtime_metadata<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &RegistryState,
    context: Option<&Arc<ScriptRuntimeContext>>,
) -> JsResult<'s, v8::Local<'s, v8::Value>> {
    let Some(identity) = context.and_then(|context| context.snapshot().source_identity) else {
        return Ok(v8::null(scope).into());
    };
    let index = identity
        .strip_prefix("catalog:")
        .and_then(|name| state.by_name.borrow().get(name).copied())
        .or_else(|| state.by_origin.borrow().get(&identity).copied());
    let Some(index) = index else {
        return Ok(v8::null(scope).into());
    };
    let entries = state.entries.borrow();
    let Some(entry) = entries.get(index) else {
        return Err(cb::type_error(
            scope,
            "ScriptRegistry index is inconsistent",
        ));
    };
    Ok(v8::Local::new(scope, &entry.metadata).into())
}
