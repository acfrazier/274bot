use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;

use mlua::{Error, Function, Lua, LuaOptions, LuaString, MultiValue, StdLib, Table, Value};

use crate::bindings::convert;
#[cfg(feature = "scenario-luau")]
use crate::scenario::LuauScenarioExtension;
use crate::single_step;
use script::native::ScriptFailure;
use script::surface::SurfaceError;

use super::constants::{GLOBAL_ALLOWLIST, HARD_MEMORY_LIMIT_BYTES};
use super::dispatch::{dispatch_row, print_refusal, register_bindings, DispatchArgs};
use super::format::validate_format_arguments;
#[cfg(feature = "scenario-luau")]
use super::scenario::register_scenario_host;
use super::state::RunState;
use super::support::bounded_display;
#[cfg(feature = "test-hooks")]
use super::test_hooks::{mark_test_waiting, test_table};

/// Steps 1 to 6 of rule C1 (ADR 0023 item 10): the VM with its libraries,
/// its caps and watchdog, the prelude and the frozen API, the globals cut to
/// the allow-list, and the sandbox. No byte of the script has run yet.
pub(super) fn sandboxed_vm(
    state: &Arc<RunState>,
    #[cfg(feature = "scenario-luau")] scenario_extension: Option<&LuauScenarioExtension>,
) -> Result<(Lua, VmApi), SurfaceError> {
    let lua = new_sandbox_lua(state)?;
    #[cfg(feature = "scenario-luau")]
    let vm_api = attach_api(&lua, state, scenario_extension)?;
    #[cfg(not(feature = "scenario-luau"))]
    let vm_api = attach_api(&lua, state)?;
    Ok((lua, vm_api))
}

fn new_sandbox_lua(state: &Arc<RunState>) -> Result<Lua, SurfaceError> {
    let lua = Lua::new_with(
        StdLib::COROUTINE
            | StdLib::TABLE
            | StdLib::STRING
            | StdLib::UTF8
            | StdLib::BIT
            | StdLib::MATH
            | StdLib::BUFFER,
        LuaOptions::default(),
    )
    .map_err(|error| spawn_error("luau-create", &error))?;
    lua.set_memory_limit(HARD_MEMORY_LIMIT_BYTES)
        .map_err(|error| spawn_error("luau-create", &error))?;
    let interrupt_state = Arc::clone(state);
    lua.set_interrupt(move |lua| {
        interrupt_state.check_lua(lua)?;
        Ok(mlua::VmState::Continue)
    });
    single_step::enable(&lua).map_err(|error| spawn_error("luau-internal", &error))?;
    Ok(lua)
}

#[cfg(feature = "scenario-luau")]
fn attach_api(
    lua: &Lua,
    state: &Arc<RunState>,
    scenario_extension: Option<&LuauScenarioExtension>,
) -> Result<VmApi, SurfaceError> {
    let vm_api = build_api(lua, state, scenario_extension)
        .map_err(|error| spawn_error("luau-setup", &error))?;
    install_api(lua, &vm_api)?;
    Ok(vm_api)
}

#[cfg(not(feature = "scenario-luau"))]
fn attach_api(lua: &Lua, state: &Arc<RunState>) -> Result<VmApi, SurfaceError> {
    let vm_api = build_api(lua, state).map_err(|error| spawn_error("luau-setup", &error))?;
    install_api(lua, &vm_api)?;
    Ok(vm_api)
}

fn install_api(lua: &Lua, vm_api: &VmApi) -> Result<(), SurfaceError> {
    freeze_api(&vm_api.api).map_err(|error| spawn_error("luau-setup", &error))?;
    lua.globals()
        .raw_set("api", vm_api.api.clone())
        .map_err(|error| spawn_error("luau-setup", &error))?;
    #[cfg(feature = "scenario-luau")]
    if let Some(scenario) = vm_api.scenario.as_ref() {
        lua.globals()
            .raw_set("scenario", scenario.clone())
            .map_err(|error| spawn_error("luau-setup", &error))?;
    }
    retain_allowed_globals(lua).map_err(|error| spawn_error("luau-setup", &error))?;
    lua.sandbox(true)
        .map_err(|error| spawn_error("luau-setup", &error))?;
    Ok(())
}

/// The API table and the two values that the run keeps to lend input.
pub(super) struct VmApi {
    pub(super) api: Table,
    /// The prelude reads slot 1: the scoped reader of a lending entry, or
    /// `false` outside one.
    pub(super) frame: Table,
    pub(super) fallback: LuaString,
    pub(super) paint_entry: Function,
    #[cfg(feature = "scenario-luau")]
    pub(super) scenario: Option<Table>,
}

fn build_api(
    lua: &Lua,
    state: &Arc<RunState>,
    #[cfg(feature = "scenario-luau")] scenario_extension: Option<&LuauScenarioExtension>,
) -> mlua::Result<VmApi> {
    register_raw_next(lua)?;
    let (host, fallback) = host_table(lua)?;
    host_guard(lua, state, &host)?;
    host_print(lua, state, &host)?;
    host_format(lua, state, &host)?;
    let bindings = lua.create_table()?;
    #[cfg(feature = "test-hooks")]
    bindings.set("__test", test_table(lua, state)?)?;
    let waiting = lua.create_table()?;
    register_bindings(lua, state, &fallback, &bindings, &waiting)?;
    #[cfg(feature = "test-hooks")]
    mark_test_waiting(lua, &waiting)?;
    let frame = lua.create_table()?;
    frame.raw_set(1, false)?;
    host.set("dispatch", dispatch_entry(lua, state, &fallback)?)?;
    host.set("frame", frame.clone())?;
    host.set("bindings", bindings)?;
    host.set("waiting", waiting)?;
    #[cfg(feature = "scenario-luau")]
    let (api, paint_entry, scenario) = run_prelude(lua, state, host, scenario_extension)?;
    #[cfg(not(feature = "scenario-luau"))]
    let (api, paint_entry) = ordinary_prelude(lua, host)?;
    Ok(VmApi {
        api,
        frame,
        fallback,
        paint_entry,
        #[cfg(feature = "scenario-luau")]
        scenario,
    })
}

fn register_raw_next(lua: &Lua) -> mlua::Result<()> {
    let raw_next: Function = lua.globals().raw_get("next")?;
    lua.set_named_registry_value(convert::RAW_NEXT_KEY, raw_next)?;
    Ok(())
}

fn host_table(lua: &Lua) -> mlua::Result<(Table, LuaString)> {
    let host = lua.create_table()?;
    let fallback = lua.create_string("Luau host binding failed")?;
    Ok((host, fallback))
}

fn host_guard(lua: &Lua, state: &Arc<RunState>, host: &Table) -> mlua::Result<()> {
    host.set("guard", host_function(lua, state, guard_binding)?)?;
    Ok(())
}

/// The guard of a protected call of the script: the error that the call
/// caught ends here, so this is a place of ADR 0023 item 12.
fn guard_binding(
    lua: &Lua,
    value: Value,
    state: &RunState,
) -> mlua::Result<(bool, Option<String>)> {
    match &value {
        Value::String(message) => state.observe_caught_text(&message.as_bytes()),
        Value::Error(error) => state.observe_caught_error(lua, error),
        _ => {}
    }
    match state.check_lua(lua) {
        Ok(()) => Ok((true, Option::<String>::None)),
        Err(error) => Ok((false, Some(bounded_display(&error)))),
    }
}

fn host_print(lua: &Lua, state: &Arc<RunState>, host: &Table) -> mlua::Result<()> {
    host.set("print", host_function(lua, state, print_binding)?)?;
    Ok(())
}

fn print_binding(
    _: &Lua,
    values: MultiValue,
    state: &RunState,
) -> mlua::Result<(bool, Option<String>)> {
    match convert::log_line(&values).and_then(|line| state.log_line(line)) {
        Ok(()) => Ok((true, Option::<String>::None)),
        Err(refusal) => Ok((false, Some(print_refusal(refusal)))),
    }
}

fn host_format(lua: &Lua, state: &Arc<RunState>, host: &Table) -> mlua::Result<()> {
    host.set("format", host_function(lua, state, format_binding)?)?;
    Ok(())
}

fn format_binding(
    _: &Lua,
    values: MultiValue,
    _: &RunState,
) -> mlua::Result<(bool, Option<String>)> {
    match validate_format_arguments(&values) {
        Ok(()) => Ok((true, Option::<String>::None)),
        Err(message) => Ok((false, Some(message.to_owned()))),
    }
}

fn dispatch_entry(
    lua: &Lua,
    state: &Arc<RunState>,
    fallback: &LuaString,
) -> mlua::Result<Function> {
    let state = Arc::clone(state);
    let fallback = fallback.clone();
    lua.create_function(move |lua, args: DispatchArgs| {
        Ok(dispatch_row(lua, &state, None, &fallback, args))
    })
}

fn ordinary_prelude(lua: &Lua, host: Table) -> mlua::Result<(Table, Function)> {
    let setup: Function = super::load_prelude(lua)?;
    setup.call(host)
}

#[cfg(feature = "scenario-luau")]
fn run_prelude(
    lua: &Lua,
    state: &Arc<RunState>,
    host: Table,
    scenario_extension: Option<&LuauScenarioExtension>,
) -> mlua::Result<(Table, Function, Option<Table>)> {
    let Some(extension) = scenario_extension else {
        let (api, paint_entry) = ordinary_prelude(lua, host)?;
        return Ok((api, paint_entry, None));
    };
    register_scenario_host(lua, state, extension, &host)?;
    let setup: Function = super::load_scenario_prelude(lua)?;
    setup.call(host)
}

pub(super) fn optional_entry(table: &Table, name: &str) -> Result<Option<Function>, SurfaceError> {
    match table
        .raw_get::<Value>(name)
        .map_err(|error| spawn_error("luau-load", &error))?
    {
        Value::Nil => Ok(None),
        Value::Function(function) => Ok(Some(function)),
        _ => Err(SurfaceError::Spawn(format!(
            "luau-load: `{name}` must be a function when present"
        ))),
    }
}

pub(super) fn spawn_error(prefix: &str, error: &Error) -> SurfaceError {
    SurfaceError::Spawn(format!("{prefix}: {}", bounded_display(error)))
}

pub(super) fn surface_error(failure: ScriptFailure) -> SurfaceError {
    SurfaceError::Spawn(format!("{}: {}", failure.code, failure.message))
}

pub(super) fn host_function<A, R, F>(
    lua: &Lua,
    state: &Arc<RunState>,
    callback: F,
) -> mlua::Result<Function>
where
    A: mlua::FromLuaMulti + 'static,
    R: mlua::IntoLuaMulti + 'static,
    F: Fn(&Lua, A, &RunState) -> mlua::Result<R> + Send + 'static,
{
    let state = Arc::clone(state);
    let fallback = lua.create_string("Luau host binding failed")?;
    lua.create_function(move |lua, args| Ok(host_call(&state, &fallback, &callback, lua, args)))
}

fn host_call<A, R, F>(
    state: &Arc<RunState>,
    fallback: &LuaString,
    callback: &F,
    lua: &Lua,
    args: A,
) -> MultiValue
where
    A: mlua::FromLuaMulti + 'static,
    R: mlua::IntoLuaMulti + 'static,
    F: Fn(&Lua, A, &RunState) -> mlua::Result<R>,
{
    if let Err(error) = state.check_lua(lua) {
        state.observe_error(&error);
        return failed_binding(fallback.clone());
    }
    match catch_unwind(AssertUnwindSafe(|| {
        let values = callback(lua, args, state)?.into_lua_multi(lua)?;
        state.check_lua(lua)?;
        Ok(values)
    })) {
        Ok(Ok(values)) => values,
        Ok(Err(error)) => {
            state.observe_error(&error);
            failed_binding(fallback.clone())
        }
        Err(_) => {
            state.internal_failure();
            failed_binding(fallback.clone())
        }
    }
}

fn failed_binding(message: LuaString) -> MultiValue {
    MultiValue::from_vec(vec![Value::Boolean(false), Value::String(message)])
}

fn freeze_api(api: &Table) -> mlua::Result<()> {
    for pair in api.clone().pairs::<Value, Value>() {
        let (_, value) = pair?;
        if let Value::Table(table) = value {
            table.set_readonly(true);
        }
    }
    api.set_readonly(true);
    Ok(())
}

fn retain_allowed_globals(lua: &Lua) -> mlua::Result<()> {
    let globals = lua.globals();
    let mut keys = Vec::new();
    for pair in globals.pairs::<Value, Value>() {
        keys.push(pair?.0);
    }
    for key in keys {
        let allowed = match &key {
            Value::String(name) => name
                .to_str()
                .ok()
                .is_some_and(|name| GLOBAL_ALLOWLIST.contains(&name.as_ref())),
            _ => false,
        };
        if !allowed {
            globals.raw_set(key, Value::Nil)?;
        }
    }
    Ok(())
}
