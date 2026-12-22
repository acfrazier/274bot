use super::*;
use script::surface::ScriptRuntimeSnapshot;

pub(super) fn runtime_callback<'js>(
    scope: &mut Scope<'js>,
    args: CallArgs<'js>,
) -> JsResult<'js, Val<'js>> {
    let operation = args
        .get(scope, 0)
        .as_rust_string()
        .ok_or_else(|| cb::type_error(scope, "ScriptRunner runtime operation must be a string"))?;
    runtime_op(scope, &operation, args.get(scope, 1), args.get(scope, 2))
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
pub(super) fn runtime_op<'js>(
    scope: &mut Scope<'js>,
    operation: &str,
    arg1: Val<'js>,
    arg2: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let facts = run_facts(scope, &arg1)?;
    run_status_op(scope, &facts, operation, arg1, arg2)
}

fn run_facts<'js>(scope: &mut Scope<'js>, arg1: &Val<'js>) -> JsResult<'js, RunFacts> {
    let state = state_for_scope(scope)
        .ok_or_else(|| cb::type_error(scope, "ScriptRunner runtime state is not installed"))?;
    let context = state.runtime_context.borrow().as_ref().map(Arc::clone);
    let snapshot = context.as_ref().map(|context| context.snapshot());
    let run_state = match snapshot
        .as_ref()
        .map_or(RuntimeRunState::Idle, |snapshot| snapshot.state)
    {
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
fn run_status_op<'js>(
    scope: &mut Scope<'js>,
    facts: &RunFacts,
    operation: &str,
    arg1: Val<'js>,
    arg2: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    match operation {
        "hasContext" => Ok(scope.bool(facts.context.is_some())),
        "contextView" => context_view(scope, &facts.state, facts.generation()),
        "activeContext" => active_context(scope, facts),
        "activeEvent" => active_event(scope, facts),
        "state" => {
            let run_state = if facts.generation_matches {
                facts.run_state.as_str()
            } else {
                RuntimeRunState::Stopped.as_str()
            };
            Ok(cb::string(scope, run_state))
        }
        "active" => {
            let active = facts.generation_matches && facts.is_live();
            Ok(scope.bool(active))
        }
        "aborted" => {
            let aborted = !facts.generation_matches || facts.run_state.aborted();
            Ok(scope.bool(aborted))
        }
        _ => run_info_op(scope, facts, operation, arg1, arg2),
    }
}

/// The run's context view while the run is live, else `null`.
fn active_context<'js>(scope: &mut Scope<'js>, facts: &RunFacts) -> JsResult<'js, Val<'js>> {
    if facts.is_live() {
        context_view(scope, &facts.state, facts.generation())
    } else {
        Ok(scope.null())
    }
}

/// The posted active event, when the caller's generation names the run; else `null`.
fn active_event<'js>(scope: &mut Scope<'js>, facts: &RunFacts) -> JsResult<'js, Val<'js>> {
    if facts.requested_generation.is_none() || !facts.generation_matches {
        Ok(scope.null())
    } else {
        posted_active_event(scope)
    }
}

/// The reads of the run's stop reason, source, hold and metadata, and of the current activity;
/// any other operation goes on to `run_control_op`.
fn run_info_op<'js>(
    scope: &mut Scope<'js>,
    facts: &RunFacts,
    operation: &str,
    arg1: Val<'js>,
    arg2: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    match operation {
        "isBotManifest" => {
            let is_manifest = is_bot_manifest(scope, &arg1)?;
            Ok(scope.bool(is_manifest))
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
            Some(id) => scope.big_int_u64(id.0)?,
            None => scope.null(),
        }),
        _ => run_control_op(scope, facts, operation, arg1, arg2),
    }
}

/// The operations that change the run: a stop request, the watchdog hold, pause, resume, and the
/// waits of the current activity.
fn run_control_op<'js>(
    scope: &mut Scope<'js>,
    facts: &RunFacts,
    operation: &str,
    arg1: Val<'js>,
    arg2: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    match operation {
        "requestStop" => {
            request_clean_stop(scope, &facts.state, arg1, arg2)?;
            Ok(scope.undefined())
        }
        "setWatchdogHold" => set_watchdog_hold(scope, facts, arg2),
        "pause" => {
            let paused = facts
                .context
                .as_ref()
                .is_some_and(|context| context.request_pause());
            Ok(scope.bool(paused))
        }
        "resume" => {
            let resumed = facts
                .context
                .as_ref()
                .is_some_and(|context| context.request_resume());
            Ok(scope.bool(resumed))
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
fn text_or_null<'js>(scope: &mut Scope<'js>, text: Option<String>) -> Val<'js> {
    match text {
        Some(text) => cb::string(scope, &text),
        None => scope.null(),
    }
}

/// `setWatchdogHold`: sets the run's watchdog hold to the string `value`, or clears it for `null`.
/// `false` when the caller's generation does not name the run.
fn set_watchdog_hold<'js>(
    scope: &mut Scope<'js>,
    facts: &RunFacts,
    value: Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let Some(context) = facts
        .context
        .as_ref()
        .filter(|_| facts.requested_generation.is_some() && facts.generation_matches)
    else {
        return Ok(scope.bool(false));
    };
    let hold = if value.is_null_or_undefined() {
        None
    } else {
        Some(cb::to_string(scope, &value)?)
    };
    context.set_watchdog_hold(hold);
    Ok(scope.bool(true))
}

/// `abortWaiters`: rejects the waits of the current activity, or every wait of an aborted run
/// when no activity is current.
fn abort_active_waiters<'js>(scope: &mut Scope<'js>, facts: &RunFacts) -> JsResult<'js, Val<'js>> {
    if !facts.generation_matches {
        return Ok(scope.undefined());
    }
    let target = match lineage_v8::current_activity_id(scope) {
        Some(id) => WaiterScope::Activity(id),
        None if facts.run_state.aborted() => WaiterScope::All,
        None => WaiterScope::Root,
    };
    abort_waiters(scope, target, None)
}

pub(super) fn runtime_metadata<'js>(
    scope: &mut Scope<'js>,
    state: &RegistryState,
    context: Option<&Arc<ScriptRuntimeContext>>,
) -> JsResult<'js, Val<'js>> {
    let Some(identity) = context.and_then(|context| context.snapshot().source_identity) else {
        return Ok(scope.null());
    };
    let index = identity
        .strip_prefix("catalog:")
        .and_then(|name| state.by_name.borrow().get(name).copied())
        .or_else(|| state.by_origin.borrow().get(&identity).copied());
    let Some(index) = index else {
        return Ok(scope.null());
    };
    let entries = state.entries.borrow();
    let Some(entry) = entries.get(index) else {
        return Err(cb::type_error(
            scope,
            "ScriptRegistry index is inconsistent",
        ));
    };
    Ok(entry.metadata.open(scope))
}
