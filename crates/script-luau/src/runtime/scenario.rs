use std::sync::atomic::Ordering;
use std::sync::Arc;

use mlua::{Error, Lua, MultiValue, Table, Value};

use crate::scenario::LuauScenarioExtension;
use script::surface::extension::{
    ExtensionDock, ExtensionEntry, ExtensionFaultCode, ExtensionFunction, ExtensionMode,
    ExtensionValue, RunBinding, EXTENSION_MAX_TEXT_BYTES,
};

use super::constants::{PHASE_HOOK, PHASE_LOAD, PHASE_PAINT, PHASE_TICK};
use super::state::RunState;
use super::vm::host_function;

mod codec;

use self::codec::scenario_arguments;

#[cfg(feature = "scenario-luau")]
pub(super) fn register_scenario_host(
    lua: &Lua,
    state: &Arc<RunState>,
    extension: &LuauScenarioExtension,
    host: &Table,
) -> mlua::Result<()> {
    let scenario = lua.create_table()?;
    scenario.raw_set("case", lua.create_string(extension.case_name())?)?;
    scenario.raw_set("role", lua.create_string(extension.role_name())?)?;
    let waiting = lua.create_table()?;
    let context = ScenarioHost {
        lua,
        state,
        extension,
        dock: Arc::clone(extension.dock()),
        binding: extension.binding(),
    };
    context.register_constants(&scenario)?;
    context.register_functions(&scenario, &waiting)?;
    context.register_await(&scenario, &waiting)?;
    context.register_unknown(host)?;
    host.set("scenario", scenario)?;
    host.set("scenario_waiting", waiting)?;
    Ok(())
}

#[cfg(feature = "scenario-luau")]
struct ScenarioHost<'a> {
    lua: &'a Lua,
    state: &'a Arc<RunState>,
    extension: &'a LuauScenarioExtension,
    dock: Arc<ExtensionDock>,
    binding: RunBinding,
}

#[cfg(feature = "scenario-luau")]
impl ScenarioHost<'_> {
    fn register_constants(&self, scenario: &Table) -> mlua::Result<()> {
        for namespace in self.extension.registry().namespaces() {
            let table = scenario_path_table(self.lua, scenario, namespace.name)?;
            for constant in &namespace.constants {
                table.raw_set(
                    constant.name,
                    scenario_value_to_lua(self.lua, &constant.value)?,
                )?;
            }
        }
        Ok(())
    }

    fn register_functions(&self, scenario: &Table, waiting: &Table) -> mlua::Result<()> {
        for declaration in self.extension.registry().functions() {
            self.register_function(declaration, scenario, waiting)?;
        }
        Ok(())
    }

    fn register_function(
        &self,
        declaration: &ExtensionFunction,
        scenario: &Table,
        waiting: &Table,
    ) -> mlua::Result<()> {
        let (parent, leaf) = scenario_path_parent(self.lua, scenario, declaration.name)?;
        let callback_dock = Arc::clone(&self.dock);
        let binding = self.binding;
        let name = declaration.name;
        let mode = declaration.mode;
        parent.raw_set(
            leaf,
            host_function(
                self.lua,
                self.state,
                move |lua, arguments: MultiValue, state| {
                    call_scenario_extension(
                        lua,
                        state,
                        &ScenarioCall {
                            dock: Arc::clone(&callback_dock),
                            binding,
                            name,
                            mode,
                        },
                        arguments,
                    )
                },
            )?,
        )?;
        if matches!(
            declaration.mode,
            ExtensionMode::Await | ExtensionMode::Finish
        ) {
            scenario_path_parent(self.lua, waiting, declaration.name)?
                .0
                .raw_set(leaf, true)?;
        }
        Ok(())
    }

    fn register_await(&self, scenario: &Table, waiting: &Table) -> mlua::Result<()> {
        let await_dock = Arc::clone(&self.dock);
        let binding = self.binding;
        let await_callback = host_function(
            self.lua,
            self.state,
            move |_, arguments: MultiValue, state| {
                scenario_await(state, &await_dock, binding, arguments)
            },
        )?;
        scenario.raw_set("await", await_callback)?;
        waiting.raw_set("await", true)?;
        Ok(())
    }

    fn register_unknown(&self, host: &Table) -> mlua::Result<()> {
        let unknown_dock = Arc::clone(&self.dock);
        let binding = self.binding;
        host.set(
            "scenario_unknown",
            host_function(
                self.lua,
                self.state,
                move |_, arguments: MultiValue, state| {
                    let entry = scenario_entry(state.phase());
                    let detail = unknown_detail(&arguments);
                    unknown_dock.latch_fault(
                        binding,
                        None,
                        entry,
                        ExtensionFaultCode::UnknownFunction,
                        &detail,
                    );
                    Ok((
                        false,
                        Some("unknown scenario extension function".to_owned()),
                    ))
                },
            )?,
        )?;
        Ok(())
    }
}

#[cfg(feature = "scenario-luau")]
fn unknown_detail(arguments: &MultiValue) -> String {
    match arguments.front() {
        Some(Value::String(path)) if path.as_bytes().len() <= EXTENSION_MAX_TEXT_BYTES => path
            .to_str()
            .ok()
            .map(|path| format!("unknown scenario function `{path}`"))
            .unwrap_or_else(|| "unknown scenario function has invalid UTF-8".to_owned()),
        _ => "unknown scenario function".to_owned(),
    }
}

#[cfg(feature = "scenario-luau")]
fn scenario_path_parent<'a>(
    lua: &Lua,
    tree: &Table,
    path: &'a str,
) -> mlua::Result<(Table, &'a str)> {
    let (parent, leaf) = path.rsplit_once('.').unwrap_or(("", path));
    let mut table = tree.clone();
    for component in parent.split('.').filter(|component| !component.is_empty()) {
        table = group_table(lua, &table, Some(component))?;
    }
    Ok((table, leaf))
}

#[cfg(feature = "scenario-luau")]
fn scenario_path_table(lua: &Lua, tree: &Table, path: &str) -> mlua::Result<Table> {
    let (parent, leaf) = scenario_path_parent(lua, tree, path)?;
    match parent.raw_get::<Value>(leaf)? {
        Value::Table(table) => Ok(table),
        Value::Nil => {
            let table = lua.create_table()?;
            parent.raw_set(leaf, table.clone())?;
            Ok(table)
        }
        _ => Err(Error::RuntimeError(
            "scenario extension namespace conflicts with a value".to_owned(),
        )),
    }
}

#[cfg(feature = "scenario-luau")]
fn group_table(lua: &Lua, tree: &Table, group: Option<&str>) -> mlua::Result<Table> {
    let Some(group) = group else {
        return Ok(tree.clone());
    };
    match tree.raw_get::<Value>(group)? {
        Value::Table(table) => Ok(table),
        _ => {
            let table = lua.create_table()?;
            tree.raw_set(group, table.clone())?;
            Ok(table)
        }
    }
}

#[cfg(feature = "scenario-luau")]
fn scenario_value_to_lua(lua: &Lua, value: &ExtensionValue) -> mlua::Result<Value> {
    match value {
        ExtensionValue::Named(fields) => named_table(lua, fields),
        ExtensionValue::List(values) => list_table(lua, values),
        ExtensionValue::String(value) => Ok(Value::String(lua.create_string(value)?)),
        ExtensionValue::Boolean(value) => Ok(Value::Boolean(*value)),
        ExtensionValue::Integer(value) => Ok(Value::Integer(*value)),
        ExtensionValue::Number(value) => Ok(Value::Number(*value)),
    }
}

#[cfg(feature = "scenario-luau")]
fn named_table(lua: &Lua, fields: &[(String, ExtensionValue)]) -> mlua::Result<Value> {
    let table = lua.create_table_with_capacity(0, fields.len())?;
    for (key, value) in fields {
        table.raw_set(key.as_str(), scenario_value_to_lua(lua, value)?)?;
    }
    table.set_readonly(true);
    Ok(Value::Table(table))
}

#[cfg(feature = "scenario-luau")]
fn list_table(lua: &Lua, values: &[ExtensionValue]) -> mlua::Result<Value> {
    let table = lua.create_table_with_capacity(values.len(), 0)?;
    for (index, value) in values.iter().enumerate() {
        table.raw_set(index + 1, scenario_value_to_lua(lua, value)?)?;
    }
    table.set_readonly(true);
    Ok(Value::Table(table))
}

#[cfg(feature = "scenario-luau")]
fn scenario_entry(phase: u8) -> ExtensionEntry {
    match phase {
        PHASE_LOAD => ExtensionEntry::Load,
        PHASE_TICK => ExtensionEntry::Tick,
        PHASE_PAINT => ExtensionEntry::Paint,
        PHASE_HOOK => ExtensionEntry::Hook,
        _ => ExtensionEntry::Setup,
    }
}

#[cfg(feature = "scenario-luau")]
struct ScenarioCall {
    dock: Arc<ExtensionDock>,
    binding: RunBinding,
    name: &'static str,
    mode: ExtensionMode,
}

#[cfg(feature = "scenario-luau")]
fn call_scenario_extension(
    lua: &Lua,
    state: &RunState,
    call: &ScenarioCall,
    values: MultiValue,
) -> mlua::Result<(bool, Value)> {
    let entry = scenario_entry(state.phase());
    let arguments = match scenario_arguments(values) {
        Ok(arguments) => arguments,
        Err(detail) => {
            call.dock.latch_fault(
                call.binding,
                None,
                entry,
                ExtensionFaultCode::Conversion,
                detail,
            );
            return Ok((false, Value::String(lua.create_string(detail)?)));
        }
    };
    let sequence = match call
        .dock
        .stage(call.binding, entry, call.name, call.mode, arguments)
    {
        Ok(sequence) => sequence,
        Err(error) => {
            return Ok((false, Value::String(lua.create_string(error.to_string())?)));
        }
    };
    let result = match call.mode {
        ExtensionMode::Request => {
            let Ok(handle) = i64::try_from(sequence) else {
                call.dock.latch_fault(
                    call.binding,
                    Some(sequence),
                    entry,
                    ExtensionFaultCode::Protocol,
                    "request sequence cannot be represented as a Luau integer",
                );
                return Ok((
                    false,
                    Value::String(lua.create_string("scenario request sequence exhausted")?),
                ));
            };
            Value::Integer(handle)
        }
        ExtensionMode::Await => {
            state
                .extension_wait_sequence
                .store(sequence, Ordering::Relaxed);
            state.wait_armed.store(true, Ordering::Relaxed);
            Value::Nil
        }
        ExtensionMode::Finish => {
            state
                .extension_finish_pending
                .store(true, Ordering::Relaxed);
            state.wait_armed.store(true, Ordering::Relaxed);
            Value::Nil
        }
    };
    Ok((true, result))
}

#[cfg(feature = "scenario-luau")]
fn scenario_await(
    state: &RunState,
    dock: &ExtensionDock,
    binding: RunBinding,
    values: MultiValue,
) -> mlua::Result<(bool, Option<String>)> {
    let entry = scenario_entry(state.phase());
    if entry != ExtensionEntry::Tick {
        dock.latch_fault(
            binding,
            None,
            entry,
            ExtensionFaultCode::WrongEntry,
            "scenario.await is allowed only during Tick",
        );
        return Ok((
            false,
            Some("scenario.await is allowed only during Tick".to_owned()),
        ));
    }
    let sequence = match (values.len(), values.front()) {
        (1, Some(Value::Integer(sequence))) if *sequence > 0 => *sequence as u64,
        _ => {
            dock.latch_fault(
                binding,
                None,
                entry,
                ExtensionFaultCode::Conversion,
                "scenario.await expects one positive request handle",
            );
            return Ok((
                false,
                Some("scenario.await expects one positive request handle".to_owned()),
            ));
        }
    };
    if let Err(error) = dock.begin_await(binding, sequence) {
        dock.latch_fault(
            binding,
            Some(sequence),
            entry,
            ExtensionFaultCode::Protocol,
            &error.to_string(),
        );
        return Ok((false, Some(error.to_string())));
    }
    state
        .extension_wait_sequence
        .store(sequence, Ordering::Relaxed);
    state.wait_armed.store(true, Ordering::Relaxed);
    Ok((true, None))
}
