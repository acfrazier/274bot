#[cfg(feature = "test-hooks")]
use std::collections::HashSet;
#[cfg(feature = "test-hooks")]
use std::ffi::c_void;
use std::sync::atomic::Ordering;
use std::sync::Arc;

#[cfg(feature = "test-hooks")]
use mlua::Function;
use mlua::{Lua, MultiValue, Table, Value};

use api::script_contract::AbortReason;
use script::api_combat::CombatEnd;
use script::api_gather::GatherEnd;
#[cfg(feature = "test-hooks")]
use script::api_progress::ProgressPage;
use script::interact::InteractReq;
use script::native::request::NativeKind;
#[cfg(feature = "test-hooks")]
use script::native::seat::{SeatResult, SeatTerminal};
use script::native::seat_rows::SeatStartArgs;
#[cfg(feature = "test-hooks")]
use script::native::WalkCancelReason;
use script::surface::client::{SeatCompletion, WalkCompletion};

use super::constants::PHASE_TICK;
use super::state::RunState;
use super::support::bounded_display;
use super::vm::host_function;

#[cfg(feature = "test-hooks")]
pub(super) fn test_table(lua: &Lua, state: &Arc<RunState>) -> mlua::Result<Table> {
    let test = lua.create_table()?;
    test.set("advance", host_function(lua, state, advance_clock)?)?;
    test.set("realClock", host_function(lua, state, real_clock)?)?;
    test.set("awaitSeat", host_function(lua, state, await_seat)?)?;
    test.set("awaitWalk", host_function(lua, state, await_walk)?)?;
    test.set("awaitProgress", host_function(lua, state, await_progress)?)?;
    test.set("postStop", host_function(lua, state, post_stop)?)?;
    Ok(test)
}

/// The posted Stop request of a control thread, written at a known point of
/// the entry in flight. It is the product's own write through the handle
/// that the slot gives its host.
#[cfg(feature = "test-hooks")]
fn post_stop(_: &Lua, _: MultiValue, state: &RunState) -> mlua::Result<(bool, Option<String>)> {
    script::surface::StopRequest::post(state);
    Ok((true, Option::<String>::None))
}

#[cfg(feature = "test-hooks")]
impl super::surface::LuauSurfaceRun {
    /// Every value that script code can reach by name in this run: one
    /// `path<TAB>kind` row for each global and for each member of each table
    /// below the globals, at any depth, and each table once. A function is
    /// `native` (a function of the VM or of the VM library) or `luau` (a
    /// function of the prelude or of the script). The sandbox gives script
    /// code an empty global table that reads the frozen globals through its
    /// metatable, so both tables are read.
    ///
    /// Three more kinds of row close the paths that no name leads to:
    /// - a `<metatable>` row for each table that has a metatable, and for
    ///   each primitive type that has one, with that metatable's members;
    /// - `<string metatable>.__index is not string` when the index of the
    ///   metatable of strings is any table but the `string` library;
    /// - one `<iterator of …>` row for each library function that returns a
    ///   function for script code to call: `ipairs`, `utf8.codes` and
    ///   `string.gmatch`.
    pub fn sandbox_census_for_test(&self) -> Vec<String> {
        let mut rows = Vec::new();
        if let Some(vm) = self.vm.as_ref() {
            let lua = &vm.lua;
            let globals = lua.globals();
            let mut visited = HashSet::new();
            let frozen = globals.metatable().and_then(|metatable| {
                match metatable.raw_get::<Value>("__index") {
                    Ok(Value::Table(frozen)) => Some(frozen),
                    _ => None,
                }
            });
            if let Some(frozen) = frozen.as_ref() {
                census_table(frozen, "", &mut visited, &mut rows);
            }
            census_table(&globals, "", &mut visited, &mut rows);
            census_string_metatable(lua, frozen.as_ref(), &mut visited, &mut rows);
            census_primitive_metatables(lua, &mut visited, &mut rows);
            census_iterators(lua, frozen.as_ref(), &mut rows);
        }
        rows.sort();
        rows
    }
}

/// The members of the metatable of strings, and a row when its `__index` is
/// not the `string` library itself.
#[cfg(feature = "test-hooks")]
fn census_string_metatable(
    lua: &Lua,
    frozen: Option<&Table>,
    visited: &mut HashSet<*const c_void>,
    rows: &mut Vec<String>,
) {
    let Some(metatable) = lua.type_metatable::<mlua::LuaString>() else {
        return;
    };
    census_table(&metatable, "<string metatable>.", visited, rows);
    let library = frozen.and_then(|frozen| frozen.raw_get::<Value>("string").ok());
    let index = metatable.raw_get::<Value>("__index").ok();
    if !matches!(
        (library, index),
        (Some(Value::Table(library)), Some(Value::Table(index)))
            if library.to_pointer() == index.to_pointer()
    ) {
        rows.push("<string metatable>.__index is not string\terror".to_owned());
    }
}

/// A row, and the members, for each primitive type other than strings that
/// has a metatable.
#[cfg(feature = "test-hooks")]
fn census_primitive_metatables(
    lua: &Lua,
    visited: &mut HashSet<*const c_void>,
    rows: &mut Vec<String>,
) {
    for (label, present) in [
        ("boolean", lua.type_metatable::<bool>()),
        ("number", lua.type_metatable::<mlua::Number>()),
        ("lightuserdata", lua.type_metatable::<mlua::LightUserData>()),
        ("function", lua.type_metatable::<Function>()),
        ("thread", lua.type_metatable::<mlua::Thread>()),
    ] {
        if let Some(metatable) = present {
            rows.push(format!("<{label} metatable>\ttable"));
            census_table(&metatable, &format!("<{label} metatable>."), visited, rows);
        }
    }
}

/// One row for the iterator that each of `ipairs`, `utf8.codes` and
/// `string.gmatch` returns for an empty subject.
#[cfg(feature = "test-hooks")]
fn census_iterators(lua: &Lua, frozen: Option<&Table>, rows: &mut Vec<String>) {
    let empty = || Value::String(lua.create_string("").expect("an empty string"));
    let probes: [(&str, &[&str], Vec<Value>); 3] = [
        (
            "ipairs",
            &["ipairs"],
            vec![Value::Table(lua.create_table().expect("an empty table"))],
        ),
        ("utf8.codes", &["utf8", "codes"], vec![empty()]),
        (
            "string.gmatch",
            &["string", "gmatch"],
            vec![empty(), empty()],
        ),
    ];
    for (label, path, arguments) in probes {
        let kind = iterator_kind(frozen, path, arguments);
        rows.push(format!("<iterator of {label}>\t{kind}"));
    }
}

/// The kind of the first value that the library function at `path` returns
/// for `arguments`.
#[cfg(feature = "test-hooks")]
fn iterator_kind(frozen: Option<&Table>, path: &[&str], arguments: Vec<Value>) -> &'static str {
    let mut value = frozen.map_or(Value::Nil, |frozen| Value::Table(frozen.clone()));
    for step in path {
        value = match value {
            Value::Table(table) => table.raw_get::<Value>(*step).unwrap_or(Value::Nil),
            _ => Value::Nil,
        };
    }
    let Value::Function(function) = value else {
        return "error";
    };
    match function.call::<MultiValue>(MultiValue::from_iter(arguments)) {
        Ok(results) => results.front().map_or("error", value_kind),
        Err(_) => "error",
    }
}

#[cfg(feature = "test-hooks")]
fn value_kind(value: &Value) -> &'static str {
    match value {
        Value::Function(function) if function.info().what == "C" => "native",
        Value::Function(_) => "luau",
        other => other.type_name(),
    }
}

#[cfg(feature = "test-hooks")]
fn census_table(
    table: &Table,
    prefix: &str,
    visited: &mut HashSet<*const c_void>,
    rows: &mut Vec<String>,
) {
    if !visited.insert(table.to_pointer()) {
        return;
    }
    for pair in table.pairs::<Value, Value>() {
        let Ok((key, value)) = pair else {
            rows.push(format!("{prefix}<unreadable>\terror"));
            continue;
        };
        let name = match &key {
            Value::String(name) => name.to_string_lossy(),
            other => format!("<{}>", other.type_name()),
        };
        rows.push(format!("{prefix}{name}\t{}", value_kind(&value)));
        if let Value::Table(member) = &value {
            census_table(member, &format!("{prefix}{name}."), visited, rows);
        }
    }
    if let Some(metatable) = table.metatable() {
        rows.push(format!("{prefix}<metatable>\ttable"));
        census_table(&metatable, &format!("{prefix}<metatable>."), visited, rows);
    }
}

#[cfg(feature = "test-hooks")]
pub(super) fn mark_test_waiting(lua: &Lua, waiting: &Table) -> mlua::Result<()> {
    let test_waiting = lua.create_table()?;
    test_waiting.set("awaitSeat", true)?;
    test_waiting.set("awaitWalk", true)?;
    test_waiting.set("awaitProgress", true)?;
    waiting.set("__test", test_waiting)?;
    Ok(())
}

#[cfg(feature = "test-hooks")]
fn advance_clock(
    _: &Lua,
    values: MultiValue,
    state: &RunState,
) -> mlua::Result<(bool, Option<String>)> {
    match (values.len(), values.front()) {
        (1, Some(Value::Integer(milliseconds))) if *milliseconds >= 0 => {
            state.advance_test_clock((*milliseconds as u64).saturating_mul(1_000_000));
            Ok((true, Option::<String>::None))
        }
        (1, Some(Value::Number(milliseconds)))
            if milliseconds.is_finite() && *milliseconds >= 0.0 =>
        {
            let nanos = (*milliseconds * 1_000_000.0).min(u64::MAX as f64).round() as u64;
            state.advance_test_clock(nanos);
            Ok((true, Option::<String>::None))
        }
        _ => Ok((
            false,
            Some("test clock advance expects nonnegative milliseconds".to_owned()),
        )),
    }
}

#[cfg(feature = "test-hooks")]
fn real_clock(lua: &Lua, values: MultiValue, state: &RunState) -> mlua::Result<(bool, Value)> {
    if !values.is_empty() {
        return Ok((
            false,
            Value::String(lua.create_string("api.__test.realClock expects no arguments")?),
        ));
    }
    Ok((true, Value::Number(state.started.elapsed().as_secs_f64())))
}

#[cfg(feature = "test-hooks")]
fn await_seat(
    _: &Lua,
    values: MultiValue,
    state: &RunState,
) -> mlua::Result<(bool, Option<String>)> {
    if !values.is_empty() {
        return Ok((
            false,
            Some("api.__test.awaitSeat expects no arguments".to_owned()),
        ));
    }
    if state.phase() != PHASE_TICK {
        return Ok((
            false,
            Some("api.__test.awaitSeat is only available during tick".to_owned()),
        ));
    }
    let id = {
        let mut client = state.client_lock()?;
        match client.start_awaited(NativeKind::Prayer, SeatStartArgs::Empty, None) {
            Ok(id) => id,
            Err(error) => return Ok((false, Some(bounded_display(&error)))),
        }
    };
    arm_test_wait(state, id.get())
}

#[cfg(feature = "test-hooks")]
fn await_walk(
    _: &Lua,
    values: MultiValue,
    state: &RunState,
) -> mlua::Result<(bool, Option<String>)> {
    if !values.is_empty() {
        return Ok((
            false,
            Some("api.__test.awaitWalk expects no arguments".to_owned()),
        ));
    }
    if state.phase() != PHASE_TICK {
        return Ok((
            false,
            Some("api.__test.awaitWalk is only available during tick".to_owned()),
        ));
    }
    let request = InteractReq::Walk {
        x: 0,
        z: 0,
        level: 0,
        allow_teleports: false,
        allow_wilderness: false,
        allow_bank_fetch: false,
        allow_prereq_dialogue: None,
        allow_quest_start: None,
        request_id: 0,
        track_door_crossing: false,
        avoid: Vec::new(),
        cross: Vec::new(),
        allow_danger_zones: false,
    };
    let baseline = state
        .test_clocks
        .user_move_intent_seq
        .load(Ordering::Relaxed);
    let expected_generation = state
        .test_clocks
        .test_walk_generation
        .load(Ordering::Relaxed);
    let id = {
        let mut client = state.client_lock()?;
        match client.queue_walk_with_baseline_for_test(request, expected_generation, baseline) {
            Ok(id) => id,
            Err(error) => return Ok((false, Some(bounded_display(&error)))),
        }
    };
    arm_test_wait(state, id.get())
}

#[cfg(feature = "test-hooks")]
fn await_progress(
    _: &Lua,
    values: MultiValue,
    state: &RunState,
) -> mlua::Result<(bool, Option<String>)> {
    if !values.is_empty() {
        return Ok((
            false,
            Some("api.__test.awaitProgress expects no arguments".to_owned()),
        ));
    }
    if state.phase() != PHASE_TICK {
        return Ok((
            false,
            Some("api.__test.awaitProgress is only available during tick".to_owned()),
        ));
    }
    let args = SeatStartArgs::QuestProgress {
        name: "test-hook".to_owned(),
        journal_only: false,
    };
    let id = {
        let mut client = state.client_lock()?;
        match client.start_awaited(NativeKind::QuestProgress, args, None) {
            Ok(id) => id,
            Err(error) => return Ok((false, Some(bounded_display(&error)))),
        }
    };
    arm_test_wait(state, id.get())
}

#[cfg(feature = "test-hooks")]
fn arm_test_wait(state: &RunState, token: u64) -> mlua::Result<(bool, Option<String>)> {
    state.test_clocks.wait_token.store(token, Ordering::Relaxed);
    state
        .test_clocks
        .waiting_for_completion
        .store(true, Ordering::Relaxed);
    state.wait_armed.store(true, Ordering::Relaxed);
    Ok((true, Option::<String>::None))
}

#[cfg(feature = "test-hooks")]
pub(super) fn test_completion_table(
    lua: &Lua,
    completion: SeatCompletion,
    request_token: u64,
) -> mlua::Result<Table> {
    let result = lua.create_table()?;
    match completion {
        SeatCompletion::Terminal {
            result: terminal, ..
        } => fill_terminal(&result, terminal)?,
        SeatCompletion::Gather(end) => fill_gather(&result, end)?,
        SeatCompletion::Combat(end) => fill_combat(&result, end)?,
        SeatCompletion::Progress(page) => fill_progress(&result, page)?,
        SeatCompletion::Walk(walk) => fill_walk(&result, walk)?,
        SeatCompletion::NextTick => fill_next_tick(&result, request_token)?,
        SeatCompletion::Aborted { reason, .. } => fill_aborted(&result, request_token, reason)?,
    }
    Ok(result)
}

#[cfg(feature = "test-hooks")]
fn fill_terminal(result: &Table, terminal: SeatResult) -> mlua::Result<()> {
    result.set("kind", "terminal")?;
    result.set("token", terminal.id.get())?;
    result.set("sequence", terminal.seq)?;
    result.set("prior_parent", terminal.prior_parent.map(|id| id.get()))?;
    result.set("session", terminal.session.map(|id| id.get()))?;
    result.set("authority_revoked", terminal.authority_revoked)?;
    match terminal.outcome {
        SeatTerminal::Done => result.set("status", "done")?,
        SeatTerminal::Failed => result.set("status", "failed")?,
        SeatTerminal::Refused(reason) => {
            result.set("status", "refused")?;
            result.set("reason", format!("{reason:?}"))?;
        }
        SeatTerminal::Aborted(reason) => {
            result.set("status", "aborted")?;
            result.set("reason", format!("{reason:?}"))?;
        }
    }
    Ok(())
}

#[cfg(feature = "test-hooks")]
fn fill_gather(result: &Table, end: GatherEnd) -> mlua::Result<()> {
    result.set("kind", "gather")?;
    result.set("token", end.token())?;
    result.set("status", format!("{end:?}"))?;
    Ok(())
}

#[cfg(feature = "test-hooks")]
fn fill_combat(result: &Table, end: CombatEnd) -> mlua::Result<()> {
    result.set("kind", "combat")?;
    result.set("token", end.token())?;
    result.set("status", format!("{end:?}"))?;
    Ok(())
}

#[cfg(feature = "test-hooks")]
fn fill_progress(result: &Table, page: ProgressPage) -> mlua::Result<()> {
    result.set("token", page.token())?;
    match page {
        ProgressPage::Reading { .. } => {
            result.set("kind", "progress")?;
            result.set("status", "reading")?;
        }
        ProgressPage::Done { .. } => {
            result.set("kind", "progress")?;
            result.set("status", "done")?;
        }
        ProgressPage::Refused { reason, .. } => {
            result.set("kind", "progress")?;
            result.set("status", "refused")?;
            result.set("reason", reason.as_ref())?;
        }
        ProgressPage::JournalDone { result: page, .. } => {
            result.set("kind", "progress")?;
            result.set("status", "done")?;
            result.set("has_result", page.is_some())?;
        }
    }
    Ok(())
}

#[cfg(feature = "test-hooks")]
fn fill_walk(result: &Table, walk: WalkCompletion) -> mlua::Result<()> {
    result.set("kind", "walk")?;
    result.set("token", walk.id.get())?;
    result.set("status", if walk.failed { "failed" } else { "done" })?;
    result.set("generation", walk.generation)?;
    result.set("sequence", walk.sequence)?;
    result.set("failed", walk.failed)?;
    result.set("x", walk.x)?;
    result.set("z", walk.z)?;
    result.set("level", walk.level)?;
    result.set("radius", walk.radius)?;
    result.set("blocked", walk.blocked)?;
    result.set("no_path", walk.no_path)?;
    result.set("allow_teleports", walk.allow_teleports)?;
    result.set(
        "reason",
        match walk.cancel_reason {
            WalkCancelReason::None => "none",
            WalkCancelReason::UserInput => "user_input",
        },
    )?;
    Ok(())
}

#[cfg(feature = "test-hooks")]
fn fill_next_tick(result: &Table, request_token: u64) -> mlua::Result<()> {
    result.set("kind", "next_tick")?;
    result.set("token", request_token)?;
    result.set("status", "done")?;
    Ok(())
}

#[cfg(feature = "test-hooks")]
fn fill_aborted(result: &Table, request_token: u64, reason: AbortReason) -> mlua::Result<()> {
    result.set("kind", "aborted")?;
    result.set("token", request_token)?;
    result.set("status", "aborted")?;
    result.set("reason", format!("{reason:?}"))?;
    Ok(())
}
