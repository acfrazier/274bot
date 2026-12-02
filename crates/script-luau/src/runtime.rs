use crate::bindings::convert::{self, Args, Out, Refusal, MAX_ARGS};
use crate::bindings::{Call, Frame, Host, Kind, BINDINGS};
use crate::canvas::{self, CanvasArgs};
#[cfg(feature = "scenario-luau")]
use crate::manifest::ScenarioBody;
use crate::manifest::{begins_scenario_header, erase_manifest, SOURCE_LIMIT_BYTES};
#[cfg(feature = "scenario-luau")]
use crate::scenario::LuauScenarioExtension;
use crate::{prelude::PRELUDE, single_step};
use api::identity::ExecutionId;
use mlua::chunk::{ChunkMode, Compiler};
use mlua::thread::ThreadStatus;
use mlua::{Error, Function, Lua, LuaOptions, LuaString, MultiValue, StdLib, Table, Thread, Value};
use script::api_combat::CombatSessionRequest;
#[cfg(feature = "test-hooks")]
use script::api_progress::ProgressPage;
use script::bank::request::BankSeatArgs;
use script::canvas::CanvasRecorder;
use script::gatherer::GathererSettings;
use script::native::recovery_hints::RecoveryHintsCell;
use script::native::request::NativeKind;
#[cfg(feature = "test-hooks")]
use script::native::seat::SeatTerminal;
use script::native::seat_rows::{QueuedSeatBatch, SeatStartArgs};
use script::native::snapshot_source::{NativeFactsInput, SnapshotInput};
#[cfg(feature = "test-hooks")]
use script::native::WalkCancelReason;
use script::native::{ScriptFailure, SettingsBag};
use script::surface::client::{Awaited, SeatClient, SeatCompletion};
#[cfg(feature = "scenario-luau")]
use script::surface::extension::{
    BoundedText, ExtensionDock, ExtensionEnd, ExtensionEndCause, ExtensionEntry,
    ExtensionFaultCode, ExtensionHookFailure, ExtensionMode, ExtensionPayload, ExtensionValue,
    RunBinding, EXTENSION_MAX_BYTES, EXTENSION_MAX_DEPTH, EXTENSION_MAX_LEAVES,
    EXTENSION_MAX_TEXT_BYTES,
};
use script::surface::{
    InputDelivery, JournalWait, LentOutcome, PostedSnapshotFacts, RouteInspectIdentities,
    ScriptRuntimeContext, ScriptStopReceipt, StopCompletion, SurfaceCard, SurfaceError,
    SurfaceFactory, SurfaceFamily, SurfaceKind, SurfaceReady, SurfaceRun, SurfaceStart,
    SurfaceWake, TickOutcome,
};
use script::{
    interact::{InteractReq, QueuedInteract},
    paint::ScriptPaint,
};
use std::any::Any;
use std::collections::VecDeque;
use std::fmt::{self, Write as _};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{mpsc::Sender, Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const SOFT_MEMORY_LIMIT_BYTES: usize = 16 * 1024 * 1024;
const HARD_MEMORY_LIMIT_BYTES: usize = 17 * 1024 * 1024;
const DISPATCH_BUDGET: Duration = Duration::from_millis(600);
const LOAD_BUDGET: Duration = Duration::from_millis(50);
const HOOK_BUDGET: Duration = Duration::from_millis(50);
const NO_DEADLINE: u64 = u64::MAX;
const MEMORY_ERROR: &[u8] = b"not enough memory";
const LOST_ERROR: &str = "error in error handling";
const MAX_ERROR_BYTES: usize = 8 * 1024;
const MAX_LOG_LINE_BYTES: usize = 4 * 1024;
const MAX_LOG_LINES_PER_ENTRY: usize = 256;
const MAX_LOG_BYTES_PER_ENTRY: usize = 64 * 1024;
const MAX_LOG_QUEUE_LINES: usize = 1024;
const MAX_LOG_QUEUE_BYTES: usize = 256 * 1024;
const MAX_TICK_OUTCOMES: usize = 256;

const GLOBAL_ALLOWLIST: &[&str] = &[
    "api",
    "scenario",
    "assert",
    "bit32",
    "buffer",
    "error",
    "getmetatable",
    "ipairs",
    "math",
    "next",
    "pairs",
    "pcall",
    "print",
    "rawequal",
    "rawget",
    "rawlen",
    "rawset",
    "select",
    "setmetatable",
    "string",
    "table",
    "tonumber",
    "tostring",
    "type",
    "typeof",
    "utf8",
    "xpcall",
];

// The input-dependent base fast calls observed in the pinned Luau census, and
// `unpack`, which rule C1 step 5 removes. In a safe environment the VM runs a
// built-in fast call without a read of the global table, so each is switched
// off: its call reads the global, and `unpack` then raises. A source that
// writes one of these names makes it no built-in at all.
const DISABLED_BUILTINS: &[&str] = &[
    "assert",
    "getmetatable",
    "rawget",
    "rawlen",
    "rawset",
    "select",
    "setmetatable",
    "tonumber",
    "tostring",
    "unpack",
];

// Libraries with no fast call at all. The compiler emits a fast call of
// `lib.fn` while `lib` is an unwritten global, but it honors a disabled
// `lib.fn` only while `fn` is unwritten too (`luau0-src` 0.22.0+luau740,
// `Compiler/src/Builtins.cpp:53,415-424`). So `max = false` re-enabled the fast
// `math.max` past its N_v guard, and `create = 1` re-enabled `vector.create`,
// which is off the allow-list (review R1 of SLICE-L3-1125). A mutable library
// global is never a built-in object (`Builtins.cpp:46,53`), so each call of
// these libraries is an ordinary call with a check before it.
// - `math`, `bit32`, `string`, `table`: each has a fast call that is not
//   constant-time (`max`, `min`, `band`, `bor`, `btest`, `bxor`, `byte`,
//   `char`, `sub`, `insert`, `unpack`).
// - `vector`, `integer`: never loaded; `integer` fast calls also need a flag
//   that the crate does not set.
// `utf8` has no fast call. `buffer` has only constant-time fast calls.
const NO_FAST_CALL_LIBRARIES: &[&str] = &["bit32", "integer", "math", "string", "table", "vector"];

const LATCH_EMPTY: u8 = 0;
const LATCH_SELF_STOP: u8 = 1;
const LATCH_WATCHDOG: u8 = 2;
const LATCH_MEMORY: u8 = 3;
const LATCH_INTERNAL: u8 = 4;

const PHASE_SETUP: u8 = 0;
const PHASE_LOAD: u8 = 1;
const PHASE_TICK: u8 = 2;
const PHASE_PAINT: u8 = 3;
const PHASE_HOOK: u8 = 4;

/// Frozen source and card identity for one admitted Luau start.
#[derive(Debug)]
pub struct LuauStartCard {
    pub card_name: Arc<str>,
    pub source: Arc<str>,
    #[cfg(feature = "scenario-luau")]
    scenario_body: Option<ScenarioBody>,
    #[cfg(feature = "scenario-luau")]
    scenario_extension: Option<LuauScenarioExtension>,
}

impl LuauStartCard {
    pub fn new(card_name: impl Into<Arc<str>>, source: impl Into<Arc<str>>) -> Self {
        Self {
            card_name: card_name.into(),
            source: source.into(),
            #[cfg(feature = "scenario-luau")]
            scenario_body: None,
            #[cfg(feature = "scenario-luau")]
            scenario_extension: None,
        }
    }

    #[cfg(feature = "scenario-luau")]
    pub fn new_scenario(
        card_name: impl Into<Arc<str>>,
        source: ScenarioBody,
        extension: LuauScenarioExtension,
    ) -> Self {
        Self {
            card_name: card_name.into(),
            source: Arc::clone(source.as_arc()),
            scenario_body: Some(source),
            scenario_extension: Some(extension),
        }
    }
}

impl SurfaceCard for LuauStartCard {
    fn kind(&self) -> SurfaceKind {
        SurfaceKind::Luau
    }

    fn family(&self) -> Option<SurfaceFamily> {
        Some(SurfaceFamily::LuauV2)
    }
    fn extension_dock(&self) -> Option<&script::surface::extension::ExtensionDock> {
        #[cfg(feature = "scenario-luau")]
        {
            self.scenario_extension
                .as_ref()
                .map(|extension| extension.dock().as_ref())
        }
        #[cfg(not(feature = "scenario-luau"))]
        {
            None
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Creates one synchronous Luau run per admitted Start.
#[derive(Default)]
pub struct LuauSurfaceFactory;

impl SurfaceFactory for LuauSurfaceFactory {
    fn kind(&self) -> SurfaceKind {
        SurfaceKind::Luau
    }

    fn spawn(
        &self,
        start: &SurfaceStart,
        execution: ExecutionId,
        _recovery_hints: Arc<RecoveryHintsCell>,
        world_members: api::selected::Truth,
    ) -> Result<Box<dyn SurfaceRun>, SurfaceError> {
        self.spawn_with_state(start, execution, _recovery_hints, None, world_members)
    }

    fn spawn_with_state(
        &self,
        start: &SurfaceStart,
        execution: ExecutionId,
        _recovery_hints: Arc<RecoveryHintsCell>,
        _local_state: Option<Arc<script::local_state::SlotState>>,
        _world_members: api::selected::Truth,
    ) -> Result<Box<dyn SurfaceRun>, SurfaceError> {
        match catch_unwind(AssertUnwindSafe(|| self.spawn_inner(start, execution))) {
            Ok(result) => result,
            Err(_) => Err(SurfaceError::Spawn(
                "luau-internal: the VM failed while starting the script".to_owned(),
            )),
        }
    }
}

impl LuauSurfaceFactory {
    fn spawn_inner(
        &self,
        start: &SurfaceStart,
        execution: ExecutionId,
    ) -> Result<Box<dyn SurfaceRun>, SurfaceError> {
        let card = start
            .card
            .as_any()
            .downcast_ref::<LuauStartCard>()
            .ok_or(SurfaceError::ForeignCard(SurfaceKind::Luau))?;
        #[cfg(feature = "scenario-luau")]
        let scenario_extension = card.scenario_extension.clone();
        #[cfg(feature = "scenario-luau")]
        let card_source = if scenario_extension.is_some() {
            let body = card.scenario_body.as_ref().ok_or_else(|| {
                SurfaceError::Spawn(
                    "luau-scenario-header: Start has no prevalidated header-erased body".to_owned(),
                )
            })?;
            Arc::clone(body.as_arc())
        } else {
            if begins_scenario_header(&card.source) {
                return Err(SurfaceError::Spawn(
                    "luau-load: scenario_header requires an explicit scenario Start".to_owned(),
                ));
            }
            if card.source.len() > SOURCE_LIMIT_BYTES {
                return Err(SurfaceError::Spawn(format!(
                    "luau-load: source exceeds {SOURCE_LIMIT_BYTES} bytes"
                )));
            }
            erase_manifest(&card.source)
                .map_err(|error| SurfaceError::Spawn(format!("luau-manifest: {error}")))?
                .map_or_else(|| Arc::clone(&card.source), Arc::<str>::from)
        };
        #[cfg(not(feature = "scenario-luau"))]
        let card_source = {
            if begins_scenario_header(&card.source) {
                return Err(SurfaceError::Spawn(
                    "luau-load: scenario_header is reserved for the harness".to_owned(),
                ));
            }
            if card.source.len() > SOURCE_LIMIT_BYTES {
                return Err(SurfaceError::Spawn(format!(
                    "luau-load: source exceeds {SOURCE_LIMIT_BYTES} bytes"
                )));
            }
            erase_manifest(&card.source)
                .map_err(|error| SurfaceError::Spawn(format!("luau-manifest: {error}")))?
                .map_or_else(|| Arc::clone(&card.source), Arc::<str>::from)
        };
        #[cfg(feature = "scenario-luau")]
        if let Some(extension) = scenario_extension.as_ref() {
            let run = execution.run();
            let binding = extension.binding();
            if binding.slot_incarnation != run.slot || binding.run_key != run.run {
                return Err(SurfaceError::Spawn(
                    "luau-extension: RunBinding does not match the admitted execution".to_owned(),
                ));
            }
        }
        #[cfg(feature = "scenario-luau")]
        let mut scenario_guard = if let Some(extension) = scenario_extension.as_ref() {
            extension
                .dock()
                .claim(extension.binding())
                .map_err(|error| SurfaceError::Spawn(format!("luau-extension: {error}")))?;
            Some(ScenarioLoadGuard::new(extension.clone()))
        } else {
            None
        };

        let state = Arc::new(RunState::new(
            Arc::new(start.settings_bag.as_deref().cloned().unwrap_or_default()),
            start.game_data.clone(),
            SeatClient::new(execution),
        ));

        #[cfg(feature = "scenario-luau")]
        let (lua, vm_api) = sandboxed_vm(&state, scenario_extension.as_ref())?;
        #[cfg(not(feature = "scenario-luau"))]
        let (lua, vm_api) = sandboxed_vm(&state)?;
        let compiler = Compiler::new()
            .set_mutable_globals(
                ["pcall", "xpcall"]
                    .iter()
                    .chain(NO_FAST_CALL_LIBRARIES)
                    .copied(),
            )
            .set_disabled_builtins(DISABLED_BUILTINS.iter().copied());
        let bytecode = compiler
            .compile(card_source.as_bytes())
            .map_err(|error| spawn_error("luau-compile", &error))?;
        if bytecode.first() != Some(&9) {
            return Err(SurfaceError::Spawn(format!(
                "luau-compile: compiler emitted bytecode version {:?}, expected 9",
                bytecode.first()
            )));
        }
        let load_function = lua
            .load(&bytecode)
            .set_name(card.card_name.as_ref())
            .set_mode(ChunkMode::Binary)
            .into_function()
            .map_err(|error| spawn_error("luau-compile", &error))?;
        let load_thread = lua
            .create_thread(load_function)
            .map_err(|error| spawn_error("luau-load", &error))?;

        state.set_deadline(LOAD_BUDGET);
        let loaded = execute_entry::<Value>(&lua, &state, &load_thread, (), PHASE_LOAD, false);
        state.clear_deadline();
        #[cfg(feature = "scenario-luau")]
        if let Some(extension) = scenario_extension.as_ref() {
            if let Some(fault) = extension.dock().fault() {
                return Err(SurfaceError::Spawn(format!(
                    "luau-extension: {}",
                    fault.detail
                )));
            }
        }
        let loaded = match loaded {
            EntryOutcome::Returned(value) if load_thread.status() == ThreadStatus::Finished => {
                value
            }
            EntryOutcome::Returned(_) | EntryOutcome::Yielded => {
                return Err(SurfaceError::Spawn(
                    "luau-load: the top-level load entry yielded".to_owned(),
                ));
            }
            EntryOutcome::UserError(message) => {
                return Err(SurfaceError::Spawn(format!("luau-load: {message}")));
            }
            EntryOutcome::SelfStop | EntryOutcome::InternalAfterSelfStop => {
                return Err(SurfaceError::Spawn(
                    "luau-load: api.stop is not available while loading".to_owned(),
                ));
            }
            EntryOutcome::Trip(failure) => return Err(surface_error(failure)),
        };
        let entries = match loaded {
            Value::Table(table) => table,
            _ => {
                return Err(SurfaceError::Spawn(
                    "luau-load: source must return a table with a tick function".to_owned(),
                ));
            }
        };
        let tick_function = entries
            .raw_get::<Function>("tick")
            .map_err(|error| spawn_error("luau-load", &error))?;
        let on_paint = optional_entry(&entries, "onPaint")?;
        let on_stop = optional_entry(&entries, "onStop")?;
        let tick_thread = lua
            .create_thread(tick_function.clone())
            .map_err(|error| spawn_error("luau-load", &error))?;
        let paint = on_paint
            .map(|callback| PaintHook::new(&lua, callback, vm_api.paint_entry))
            .transpose()
            .map_err(|error| spawn_error("luau-load", &error))?;
        let stop_thread = on_stop
            .as_ref()
            .map(|function| lua.create_thread(function.clone()))
            .transpose()
            .map_err(|error| spawn_error("luau-load", &error))?;
        drop(load_thread);
        drop(entries);
        lua.gc_collect()
            .map_err(|error| spawn_error("luau-load", &error))?;

        let run = Box::new(LuauSurfaceRun {
            vm: Some(ActiveVm {
                lua,
                api: vm_api.api,
                frame: vm_api.frame,
                fallback: vm_api.fallback,
                tick_function,
                tick_thread,
                tick_needs_reset: false,
                tick_suspended: false,
                paint,
                stop_function: on_stop,
                stop_thread,
            }),
            state,
            generation: AtomicU64::new(execution.generation().get()),
            last_snapshot_facts: None,
            paint: None,
            #[cfg(feature = "scenario-luau")]
            scenario_extension,
        });
        #[cfg(feature = "scenario-luau")]
        if let Some(guard) = scenario_guard.as_mut() {
            guard.disarm();
        }
        Ok(run)
    }
}

#[cfg(feature = "scenario-luau")]
struct ScenarioLoadGuard {
    extension: LuauScenarioExtension,
    armed: bool,
}

#[cfg(feature = "scenario-luau")]
impl ScenarioLoadGuard {
    fn new(extension: LuauScenarioExtension) -> Self {
        Self {
            extension,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

#[cfg(feature = "scenario-luau")]
impl Drop for ScenarioLoadGuard {
    fn drop(&mut self) {
        if self.armed {
            let mut end =
                ExtensionEnd::new(self.extension.binding(), ExtensionEndCause::LoadFailed);
            end.vm_dropped = true;
            end.load_error = Some(BoundedText::new("scenario Load did not produce a run"));
            self.extension.dock().close(end);
        }
    }
}

/// Steps 1 to 6 of rule C1 (ADR 0023 item 10): the VM with its libraries,
/// its caps and watchdog, the prelude and the frozen API, the globals cut to
/// the allow-list, and the sandbox. No byte of the script has run yet.
fn sandboxed_vm(
    state: &Arc<RunState>,
    #[cfg(feature = "scenario-luau")] scenario_extension: Option<&LuauScenarioExtension>,
) -> Result<(Lua, VmApi), SurfaceError> {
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

    #[cfg(feature = "scenario-luau")]
    let vm_api = build_api(&lua, state, scenario_extension)
        .map_err(|error| spawn_error("luau-setup", &error))?;
    #[cfg(not(feature = "scenario-luau"))]
    let vm_api = build_api(&lua, state).map_err(|error| spawn_error("luau-setup", &error))?;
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
    retain_allowed_globals(&lua).map_err(|error| spawn_error("luau-setup", &error))?;
    lua.sandbox(true)
        .map_err(|error| spawn_error("luau-setup", &error))?;
    Ok((lua, vm_api))
}

fn optional_entry(table: &Table, name: &str) -> Result<Option<Function>, SurfaceError> {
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

fn spawn_error(prefix: &str, error: &Error) -> SurfaceError {
    SurfaceError::Spawn(format!("{prefix}: {}", bounded_display(error)))
}

fn surface_error(failure: ScriptFailure) -> SurfaceError {
    SurfaceError::Spawn(format!("{}: {}", failure.code, failure.message))
}

/// The API table and the two values that the run keeps to lend input.
struct VmApi {
    api: Table,
    /// The prelude reads slot 1: the scoped reader of a lending entry, or
    /// `false` outside one.
    frame: Table,
    fallback: LuaString,
    paint_entry: Function,
    #[cfg(feature = "scenario-luau")]
    scenario: Option<Table>,
}

fn build_api(
    lua: &Lua,
    state: &Arc<RunState>,
    #[cfg(feature = "scenario-luau")] scenario_extension: Option<&LuauScenarioExtension>,
) -> mlua::Result<VmApi> {
    let raw_next: Function = lua.globals().raw_get("next")?;
    lua.set_named_registry_value(convert::RAW_NEXT_KEY, raw_next)?;
    let host = lua.create_table()?;
    let fallback = lua.create_string("Luau host binding failed")?;
    host.set(
        "guard",
        host_function(lua, state, |lua, value: Value, state| {
            if let Value::String(message) = value {
                if message.as_bytes().as_ref() == MEMORY_ERROR {
                    state.trip(LATCH_MEMORY);
                }
            }
            match state.check_lua(lua) {
                Ok(()) => Ok((true, Option::<String>::None)),
                Err(error) => Ok((false, Some(bounded_display(&error)))),
            }
        })?,
    )?;
    host.set(
        "print",
        host_function(
            lua,
            state,
            |_, values: MultiValue, state| match convert::log_line(&values)
                .and_then(|line| state.log_line(line))
            {
                Ok(()) => Ok((true, Option::<String>::None)),
                Err(refusal) => Ok((false, Some(print_refusal(refusal)))),
            },
        )?,
    )?;
    host.set(
        "format",
        host_function(
            lua,
            state,
            |_, values: MultiValue, _| match validate_format_arguments(&values) {
                Ok(()) => Ok((true, Option::<String>::None)),
                Err(message) => Ok((false, Some(message.to_owned()))),
            },
        )?,
    )?;

    let bindings = lua.create_table()?;
    #[cfg(feature = "test-hooks")]
    {
        let test = lua.create_table()?;
        test.set(
            "advance",
            host_function(lua, state, |_, values: MultiValue, state| {
                match (values.len(), values.front()) {
                    (1, Some(Value::Integer(milliseconds))) if *milliseconds >= 0 => {
                        state.advance_test_clock((*milliseconds as u64).saturating_mul(1_000_000));
                        Ok((true, Option::<String>::None))
                    }
                    (1, Some(Value::Number(milliseconds)))
                        if milliseconds.is_finite() && *milliseconds >= 0.0 =>
                    {
                        let nanos =
                            (*milliseconds * 1_000_000.0).min(u64::MAX as f64).round() as u64;
                        state.advance_test_clock(nanos);
                        Ok((true, Option::<String>::None))
                    }
                    _ => Ok((
                        false,
                        Some("test clock advance expects nonnegative milliseconds".to_owned()),
                    )),
                }
            })?,
        )?;
        test.set(
            "realClock",
            host_function(lua, state, |lua, values: MultiValue, state| {
                if !values.is_empty() {
                    return Ok((
                        false,
                        Value::String(
                            lua.create_string("api.__test.realClock expects no arguments")?,
                        ),
                    ));
                }
                // Q8 must measure real elapsed time, not the virtual clock
                // advanced by the deterministic watchdog tests.
                Ok((true, Value::Number(state.started.elapsed().as_secs_f64())))
            })?,
        )?;
        test.set(
            "awaitSeat",
            host_function(lua, state, |_, values: MultiValue, state| {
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
                state.test_wait_token.store(id.get(), Ordering::Relaxed);
                state
                    .test_waiting_for_completion
                    .store(true, Ordering::Relaxed);
                state.wait_armed.store(true, Ordering::Relaxed);
                Ok((true, Option::<String>::None))
            })?,
        )?;
        test.set(
            "awaitWalk",
            host_function(lua, state, |_, values: MultiValue, state| {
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
                };
                let baseline = state.test_user_move_intent_seq.load(Ordering::Relaxed);
                let expected_generation = state.test_walk_generation.load(Ordering::Relaxed);
                let id = {
                    let mut client = state.client_lock()?;
                    match client.queue_walk_with_baseline_for_test(
                        request,
                        expected_generation,
                        baseline,
                    ) {
                        Ok(id) => id,
                        Err(error) => return Ok((false, Some(bounded_display(&error)))),
                    }
                };
                state.test_wait_token.store(id.get(), Ordering::Relaxed);
                state
                    .test_waiting_for_completion
                    .store(true, Ordering::Relaxed);
                state.wait_armed.store(true, Ordering::Relaxed);
                Ok((true, Option::<String>::None))
            })?,
        )?;
        test.set(
            "awaitProgress",
            host_function(lua, state, |_, values: MultiValue, state| {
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
                state.test_wait_token.store(id.get(), Ordering::Relaxed);
                state
                    .test_waiting_for_completion
                    .store(true, Ordering::Relaxed);
                state.wait_armed.store(true, Ordering::Relaxed);
                Ok((true, Option::<String>::None))
            })?,
        )?;
        bindings.set("__test", test)?;
    }

    let waiting = lua.create_table()?;
    register_bindings(lua, state, &fallback, &bindings, &waiting)?;
    #[cfg(feature = "test-hooks")]
    {
        let test_waiting = lua.create_table()?;
        test_waiting.set("awaitSeat", true)?;
        test_waiting.set("awaitWalk", true)?;
        test_waiting.set("awaitProgress", true)?;
        waiting.set("__test", test_waiting)?;
    }
    let frame = lua.create_table()?;
    frame.raw_set(1, false)?;
    let dispatch_state = Arc::clone(state);
    let dispatch_fallback = fallback.clone();
    host.set(
        "dispatch",
        lua.create_function(move |lua, args: DispatchArgs| {
            Ok(dispatch_row(
                lua,
                &dispatch_state,
                None,
                &dispatch_fallback,
                args,
            ))
        })?,
    )?;
    host.set("frame", frame.clone())?;
    host.set("bindings", bindings)?;
    host.set("waiting", waiting)?;
    let ordinary = |host: Table| -> mlua::Result<(Table, Function)> {
        let setup: Function = lua.load(PRELUDE).eval()?;
        setup.call(host)
    };
    #[cfg(feature = "scenario-luau")]
    let (api, paint_entry, scenario) = if let Some(extension) = scenario_extension {
        register_scenario_host(lua, state, extension, &host)?;
        let setup: Function = lua.load(crate::prelude::SCENARIO_PRELUDE).eval()?;
        setup.call(host)?
    } else {
        let (api, paint_entry) = ordinary(host)?;
        (api, paint_entry, None)
    };
    #[cfg(not(feature = "scenario-luau"))]
    let (api, paint_entry) = ordinary(host)?;
    Ok(VmApi {
        api,
        frame,
        fallback,
        paint_entry,
        #[cfg(feature = "scenario-luau")]
        scenario,
    })
}

/// The arguments of one indexed call: the row, the argument count, and
/// [`MAX_ARGS`] values. Fixed values, so a call allocates no argument list.
type DispatchArgs = (Value, Value, Value, Value, Value, Value, Value);
/// The status, then the value count and up to three values, or the message.
type DispatchReply = (bool, Value, Value, Value, Value);

const _: () = assert!(MAX_ARGS == 5, "DispatchArgs carries five values");

/// Put every row of [`BINDINGS`] in the binding tree that the prelude wraps.
/// An `Output` row is a function; every other row is its index, which the
/// prelude passes to the dispatcher of the entry.
fn register_bindings(
    lua: &Lua,
    state: &Arc<RunState>,
    fallback: &LuaString,
    bindings: &Table,
    waiting: &Table,
) -> mlua::Result<()> {
    for (index, row) in BINDINGS.iter().enumerate() {
        let (group, name) = match row.path.split_once('.') {
            Some((group, name)) => (Some(group), name),
            None => (None, row.path),
        };
        let leaf = match row.call {
            Call::Output(_) => Value::Function(output_function(lua, state, fallback, index)?),
            Call::Frame(_) | Call::Host(_) => Value::Number(index as f64),
        };
        group_table(lua, bindings, group)?.raw_set(name, leaf)?;
        if row.kind == Kind::Await {
            group_table(lua, waiting, group)?.raw_set(name, true)?;
        }
    }
    Ok(())
}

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
fn register_scenario_host(
    lua: &Lua,
    state: &Arc<RunState>,
    extension: &LuauScenarioExtension,
    host: &Table,
) -> mlua::Result<()> {
    let scenario = lua.create_table()?;
    scenario.raw_set("case", lua.create_string(extension.case_name())?)?;
    scenario.raw_set("role", lua.create_string(extension.role_name())?)?;
    let waiting = lua.create_table()?;
    let dock = Arc::clone(extension.dock());
    let binding = extension.binding();

    for namespace in extension.registry().namespaces() {
        let table = scenario_path_table(lua, &scenario, namespace.name)?;
        for constant in &namespace.constants {
            table.raw_set(constant.name, scenario_value_to_lua(lua, &constant.value)?)?;
        }
    }

    for declaration in extension.registry().functions() {
        let (parent, leaf) = scenario_path_parent(lua, &scenario, declaration.name)?;
        let callback_dock = Arc::clone(&dock);
        let name = declaration.name;
        let mode = declaration.mode;
        parent.raw_set(
            leaf,
            host_function(lua, state, move |lua, arguments: MultiValue, state| {
                call_scenario_extension(lua, state, &callback_dock, binding, name, mode, arguments)
            })?,
        )?;
        if matches!(
            declaration.mode,
            ExtensionMode::Await | ExtensionMode::Finish
        ) {
            scenario_path_parent(lua, &waiting, declaration.name)?
                .0
                .raw_set(leaf, true)?;
        }
    }

    let await_dock = Arc::clone(&dock);
    let await_callback = host_function(lua, state, move |_, arguments: MultiValue, state| {
        scenario_await(state, &await_dock, binding, arguments)
    })?;
    scenario.raw_set("await", await_callback)?;
    waiting.raw_set("await", true)?;

    let unknown_dock = Arc::clone(&dock);
    host.set(
        "scenario_unknown",
        host_function(lua, state, move |_, arguments: MultiValue, state| {
            let entry = scenario_entry(state.phase());
            let detail = match arguments.front() {
                Some(Value::String(path)) if path.as_bytes().len() <= EXTENSION_MAX_TEXT_BYTES => {
                    path.to_str()
                        .ok()
                        .map(|path| format!("unknown scenario function `{path}`"))
                        .unwrap_or_else(|| "unknown scenario function has invalid UTF-8".to_owned())
                }
                _ => "unknown scenario function".to_owned(),
            };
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
        })?,
    )?;
    host.set("scenario", scenario)?;
    host.set("scenario_waiting", waiting)?;
    Ok(())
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
fn scenario_value_to_lua(lua: &Lua, value: &ExtensionValue) -> mlua::Result<Value> {
    match value {
        ExtensionValue::Named(fields) => {
            let table = lua.create_table_with_capacity(0, fields.len())?;
            for (key, value) in fields {
                table.raw_set(key.as_str(), scenario_value_to_lua(lua, value)?)?;
            }
            table.set_readonly(true);
            Ok(Value::Table(table))
        }
        ExtensionValue::List(values) => {
            let table = lua.create_table_with_capacity(values.len(), 0)?;
            for (index, value) in values.iter().enumerate() {
                table.raw_set(index + 1, scenario_value_to_lua(lua, value)?)?;
            }
            table.set_readonly(true);
            Ok(Value::Table(table))
        }
        ExtensionValue::String(value) => Ok(Value::String(lua.create_string(value)?)),
        ExtensionValue::Boolean(value) => Ok(Value::Boolean(*value)),
        ExtensionValue::Integer(value) => Ok(Value::Integer(*value)),
        ExtensionValue::Number(value) => Ok(Value::Number(*value)),
    }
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
fn call_scenario_extension(
    lua: &Lua,
    state: &RunState,
    dock: &ExtensionDock,
    binding: RunBinding,
    name: &'static str,
    mode: ExtensionMode,
    values: MultiValue,
) -> mlua::Result<(bool, Value)> {
    let entry = scenario_entry(state.phase());
    let arguments = match scenario_arguments(values) {
        Ok(arguments) => arguments,
        Err(detail) => {
            dock.latch_fault(binding, None, entry, ExtensionFaultCode::Conversion, detail);
            return Ok((false, Value::String(lua.create_string(detail)?)));
        }
    };
    let sequence = match dock.stage(binding, entry, name, mode, arguments) {
        Ok(sequence) => sequence,
        Err(error) => {
            return Ok((false, Value::String(lua.create_string(error.to_string())?)));
        }
    };
    let result = match mode {
        ExtensionMode::Request => {
            let Ok(handle) = i64::try_from(sequence) else {
                dock.latch_fault(
                    binding,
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

#[cfg(feature = "scenario-luau")]
struct ScenarioValueBudget {
    bytes: usize,
    leaves: usize,
}

#[cfg(feature = "scenario-luau")]
impl ScenarioValueBudget {
    fn new() -> Self {
        Self {
            bytes: 2,
            leaves: 0,
        }
    }

    fn add_bytes(&mut self, bytes: usize) -> Result<(), &'static str> {
        self.bytes = self
            .bytes
            .checked_add(bytes)
            .filter(|bytes| *bytes <= EXTENSION_MAX_BYTES)
            .ok_or("scenario arguments exceed the encoded byte bound")?;
        Ok(())
    }

    fn add_leaf(&mut self, encoded_bytes: usize) -> Result<(), &'static str> {
        self.leaves = self
            .leaves
            .checked_add(1)
            .filter(|leaves| *leaves <= EXTENSION_MAX_LEAVES)
            .ok_or("scenario arguments exceed the scalar leaf bound")?;
        self.add_bytes(encoded_bytes)
    }
}

#[cfg(feature = "scenario-luau")]
fn scenario_arguments(values: MultiValue) -> Result<ExtensionValue, &'static str> {
    let mut budget = ScenarioValueBudget::new();
    let mut arguments = Vec::new();
    for value in values {
        if !arguments.is_empty() {
            budget.add_bytes(1)?;
        }
        arguments.push(scenario_argument(value, 1, &mut budget)?);
    }
    let arguments = ExtensionValue::List(arguments);
    arguments
        .validate_bounded()
        .map_err(|_| "scenario arguments exceed plain-value bounds")?;
    Ok(arguments)
}

#[cfg(feature = "scenario-luau")]
fn scenario_argument(
    value: Value,
    depth: usize,
    budget: &mut ScenarioValueBudget,
) -> Result<ExtensionValue, &'static str> {
    if depth > EXTENSION_MAX_DEPTH {
        return Err("scenario arguments exceed the nesting depth bound");
    }
    match value {
        Value::String(value) => {
            let bytes = value.as_bytes();
            let text = std::str::from_utf8(bytes.as_ref())
                .map_err(|_| "scenario string arguments must be valid UTF-8")?;
            budget.add_leaf(scenario_json_string_len(text))?;
            Ok(ExtensionValue::String(text.to_owned()))
        }
        Value::Boolean(value) => {
            budget.add_leaf(if value { 4 } else { 5 })?;
            Ok(ExtensionValue::Boolean(value))
        }
        Value::Integer(value) => {
            budget.add_leaf(scenario_integer_len(value))?;
            Ok(ExtensionValue::Integer(value))
        }
        Value::Number(value) if value.is_finite() => {
            budget.add_leaf(24)?;
            Ok(ExtensionValue::Number(value))
        }
        Value::Number(_) => Err("scenario number arguments must be finite"),
        Value::Table(table) => {
            budget.add_bytes(2)?;
            let mut kind = None;
            let mut named = Vec::new();
            let mut indexed = Vec::new();
            for (count, pair) in table.pairs::<Value, Value>().enumerate() {
                if count >= EXTENSION_MAX_LEAVES {
                    return Err("scenario arguments exceed the scalar leaf bound");
                }
                let (key, value) = pair.map_err(|_| "scenario argument table could not be read")?;
                if count > 0 {
                    budget.add_bytes(1)?;
                }
                match key {
                    Value::String(key) => {
                        if kind == Some(false) {
                            return Err("scenario tables cannot mix named and positional keys");
                        }
                        kind = Some(true);
                        let bytes = key.as_bytes();
                        let text = std::str::from_utf8(bytes.as_ref())
                            .map_err(|_| "scenario table keys must be valid UTF-8")?;
                        if text.len() > EXTENSION_MAX_TEXT_BYTES {
                            return Err("scenario table key exceeds the text bound");
                        }
                        budget.add_bytes(scenario_json_string_len(text).saturating_add(1))?;
                        let value = scenario_argument(value, depth + 1, budget)?;
                        named.push((text.to_owned(), value));
                    }
                    Value::Integer(index) if index > 0 => {
                        if kind == Some(true) {
                            return Err("scenario tables cannot mix named and positional keys");
                        }
                        kind = Some(false);
                        let index = usize::try_from(index)
                            .ok()
                            .filter(|index| *index <= EXTENSION_MAX_BYTES)
                            .ok_or("scenario positional table index exceeds the bound")?;
                        indexed.push((index, scenario_argument(value, depth + 1, budget)?));
                    }
                    _ => return Err("scenario tables need string or positive integer keys"),
                }
            }
            if kind == Some(false) {
                indexed.sort_unstable_by_key(|(index, _)| *index);
                let values = indexed
                    .into_iter()
                    .enumerate()
                    .map(|(offset, (index, value))| {
                        (index == offset + 1)
                            .then_some(value)
                            .ok_or("scenario positional tables must be dense")
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(ExtensionValue::List(values))
            } else {
                named.sort_unstable_by(|left, right| left.0.cmp(&right.0));
                Ok(ExtensionValue::Named(named))
            }
        }
        _ => Err("scenario arguments must be bounded plain values"),
    }
}

#[cfg(feature = "scenario-luau")]
fn scenario_integer_len(value: i64) -> usize {
    let mut magnitude = i128::from(value).abs();
    let mut digits = 1;
    while magnitude >= 10 {
        magnitude /= 10;
        digits += 1;
    }
    digits + usize::from(value < 0)
}

#[cfg(feature = "scenario-luau")]
fn scenario_json_string_len(value: &str) -> usize {
    let mut bytes = 2usize;
    for character in value.chars() {
        bytes = bytes.saturating_add(match character {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{08}' | '\u{0c}' => 2,
            character if character <= '\u{1f}' => 6,
            character => character.len_utf8(),
        });
    }
    bytes
}

/// The one function that gives an `Output` row to the VM. It returns a
/// status and never an error (ADR 0023 item 30).
fn output_function(
    lua: &Lua,
    state: &Arc<RunState>,
    fallback: &LuaString,
    index: usize,
) -> mlua::Result<Function> {
    let state = Arc::clone(state);
    let fallback = fallback.clone();
    lua.create_function(move |lua, values: MultiValue| {
        let row = &BINDINGS[index];
        let reply = invoke(lua, &state, || match row.call {
            Call::Output(write) => write(lua, Host::new(&state, None), &values),
            Call::Frame(_) | Call::Host(_) => Err(Refusal::Run("takes fixed arguments")),
        });
        Ok(match reply {
            Ok(_) => (true, Value::Nil),
            Err(refusal) => (
                false,
                refusal_value(lua, &state, row.path, refusal, &fallback),
            ),
        })
    })
}

/// The one call path of every indexed row. `frame` is `Some` only inside
/// the scope of a lending entry; this is the only function that knows how
/// the frame arrives (`design-r3.md` rule B8 item 3).
fn dispatch_row(
    lua: &Lua,
    state: &RunState,
    frame: Option<&Frame<'_>>,
    fallback: &LuaString,
    (index, count, first, second, third, fourth, fifth): DispatchArgs,
) -> DispatchReply {
    let Some(row) = prelude_count(&index).and_then(|index| BINDINGS.get(index)) else {
        state.internal_failure();
        return (
            false,
            Value::String(fallback.clone()),
            Value::Nil,
            Value::Nil,
            Value::Nil,
        );
    };
    let count = prelude_count(&count).unwrap_or(usize::MAX);
    let args = Args::new([first, second, third, fourth, fifth]);
    let reply = invoke(lua, state, || {
        if count > row.arity {
            return Err(Refusal::Arity(row.arity));
        }
        match row.call {
            Call::Frame(read) => {
                frame.map_or(Err(Refusal::NoInput), |frame| read(lua, frame, &args))
            }
            Call::Host(act) => act(lua, Host::new(state, frame), &args),
            Call::Output(_) => Err(Refusal::Run("takes no fixed arguments")),
        }
    });
    match reply {
        Ok(Out::Nothing) => (true, Value::Number(0.0), Value::Nil, Value::Nil, Value::Nil),
        Ok(Out::One(value)) => (true, Value::Number(1.0), value, Value::Nil, Value::Nil),
        Ok(Out::Three(first, second, third)) => (true, Value::Number(3.0), first, second, third),
        Err(refusal) => (
            false,
            refusal_value(lua, state, row.path, refusal, fallback),
            Value::Nil,
            Value::Nil,
            Value::Nil,
        ),
    }
}

/// A row index or an argument count that the prelude passed.
fn prelude_count(value: &Value) -> Option<usize> {
    match value {
        Value::Integer(number) => usize::try_from(*number).ok(),
        Value::Number(number) if number.is_finite() && number.fract() == 0.0 && *number >= 0.0 => {
            Some(*number as usize)
        }
        _ => None,
    }
}

/// Check the run before the body, and contain a panic of the body
/// (`design-r3.md` rule X11).
fn invoke(
    lua: &Lua,
    state: &RunState,
    body: impl FnOnce() -> Result<Out, Refusal>,
) -> Result<Out, Refusal> {
    state.check_lua(lua)?;
    match catch_unwind(AssertUnwindSafe(body)) {
        Ok(reply) => reply,
        Err(_) => {
            state.internal_failure();
            Err(Refusal::Run("failed inside the host"))
        }
    }
}

/// The Luau error value of a refusal. A VM error sets the latch when it
/// holds a refused allocation, and the script then gets the fixed text.
fn refusal_value(
    lua: &Lua,
    state: &RunState,
    path: &str,
    refusal: Refusal,
    fallback: &LuaString,
) -> Value {
    let message = match refusal {
        Refusal::Argument { argument, expected } => {
            format!("api.{path}: {argument} must be {expected}")
        }
        Refusal::TextTooLong {
            argument,
            max_bytes,
        } => {
            format!("api.{path}: {argument} exceeds {max_bytes} bytes")
        }
        Refusal::Arity(1) => format!("api.{path}: expects at most 1 argument"),
        Refusal::Arity(arity) => format!("api.{path}: expects at most {arity} arguments"),
        Refusal::NoInput => {
            format!("api.{path}: game input is lent only to tick and onPaint")
        }
        Refusal::Run(text) => format!("api.{path}: {text}"),
        Refusal::Detail(text) => format!("api.{path}: {text}"),
        Refusal::UnknownKey { context, key } => {
            format!("api.{path}: invalid-settings: unknown {context} key `{key}`")
        }
        Refusal::Seat(error) => format!("api.{path}: {error}"),
        Refusal::Vm(error) => {
            state.observe_callback_error(&error);
            return Value::String(fallback.clone());
        }
    };
    match lua.create_string(message) {
        Ok(message) => Value::String(message),
        Err(error) => {
            state.observe_callback_error(&error);
            Value::String(fallback.clone())
        }
    }
}

fn print_refusal(refusal: Refusal) -> String {
    match refusal {
        Refusal::Run(text) => text.to_owned(),
        other => format!("print: {other:?}"),
    }
}

#[cfg(feature = "test-hooks")]
fn test_completion_table(
    lua: &Lua,
    completion: SeatCompletion,
    request_token: u64,
) -> mlua::Result<Table> {
    let result = lua.create_table()?;
    match completion {
        SeatCompletion::Terminal {
            result: terminal, ..
        } => {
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
        }
        SeatCompletion::Gather(end) => {
            result.set("kind", "gather")?;
            result.set("token", end.token())?;
            result.set("status", format!("{end:?}"))?;
        }
        SeatCompletion::Combat(end) => {
            result.set("kind", "combat")?;
            result.set("token", end.token())?;
            result.set("status", format!("{end:?}"))?;
        }
        SeatCompletion::Progress(page) => {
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
        }
        SeatCompletion::Walk(walk) => {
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
        }
        SeatCompletion::NextTick => {
            result.set("kind", "next_tick")?;
            result.set("token", request_token)?;
            result.set("status", "done")?;
        }
        SeatCompletion::Aborted { reason, .. } => {
            result.set("kind", "aborted")?;
            result.set("token", request_token)?;
            result.set("status", "aborted")?;
            result.set("reason", format!("{reason:?}"))?;
        }
    }
    Ok(result)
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

fn host_function<A, R, F>(lua: &Lua, state: &Arc<RunState>, callback: F) -> mlua::Result<Function>
where
    A: mlua::FromLuaMulti + 'static,
    R: mlua::IntoLuaMulti + 'static,
    F: Fn(&Lua, A, &RunState) -> mlua::Result<R> + Send + 'static,
{
    let state = Arc::clone(state);
    let fallback = lua.create_string("Luau host binding failed")?;
    lua.create_function(move |lua, args| {
        if let Err(error) = state.check_lua(lua) {
            state.observe_callback_error(&error);
            return Ok(failed_binding(fallback.clone()));
        }
        match catch_unwind(AssertUnwindSafe(|| {
            callback(lua, args, &state).and_then(|value| value.into_lua_multi(lua))
        })) {
            Ok(Ok(values)) => Ok(values),
            Ok(Err(error)) => {
                state.observe_callback_error(&error);
                Ok(failed_binding(fallback.clone()))
            }
            Err(_) => {
                state.internal_failure();
                Ok(failed_binding(fallback.clone()))
            }
        }
    })
}

fn failed_binding(message: mlua::LuaString) -> MultiValue {
    MultiValue::from_vec(vec![Value::Boolean(false), Value::String(message)])
}

fn validate_format_arguments(values: &MultiValue) -> Result<(), &'static str> {
    let Some(Value::String(format)) = values.front() else {
        return Ok(());
    };
    let format = format.as_bytes();
    let format = format.as_ref();
    if format.len() > 1024 {
        return Err("string.format: format exceeds N_f (1024 bytes)");
    }

    let mut total = 0usize;
    let mut argument = 1usize;
    let mut index = 0usize;
    while index < format.len() {
        if format[index] != b'%' {
            index += 1;
            continue;
        }
        index += 1;
        let Some(&current) = format.get(index) else {
            break;
        };
        if current == b'%' {
            index += 1;
            continue;
        }
        if current == b'*' {
            if let Some(Value::String(value)) = values.get(argument) {
                total = total.saturating_add(value.as_bytes().len());
            }
            argument = argument.saturating_add(1);
            index += 1;
            if total > MAX_LOG_BYTES_PER_ENTRY * 4 {
                return Err("string.format: string arguments exceed N_a (262144 bytes)");
            }
            continue;
        }
        let mut current = current;
        while matches!(current, b'-' | b'+' | b' ' | b'#' | b'0') {
            index += 1;
            let Some(&next) = format.get(index) else {
                break;
            };
            current = next;
        }
        while current.is_ascii_digit() {
            index += 1;
            let Some(&next) = format.get(index) else {
                break;
            };
            current = next;
        }
        if current == b'.' {
            index += 1;
            let Some(&next) = format.get(index) else {
                break;
            };
            current = next;
            while current.is_ascii_digit() {
                index += 1;
                let Some(&next) = format.get(index) else {
                    break;
                };
                current = next;
            }
        }
        if current == b's' || current == b'q' {
            if let Some(Value::String(value)) = values.get(argument) {
                total = total.saturating_add(value.as_bytes().len());
            }
        }
        if index < format.len() {
            index += 1;
        }
        argument = argument.saturating_add(1);
        if total > MAX_LOG_BYTES_PER_ENTRY * 4 {
            return Err("string.format: string arguments exceed N_a (262144 bytes)");
        }
    }
    if total > MAX_LOG_BYTES_PER_ENTRY * 4 {
        return Err("string.format: string arguments exceed N_a (262144 bytes)");
    }
    Ok(())
}

pub(crate) struct RunState {
    started: Instant,
    phase: AtomicU8,
    latch: AtomicU8,
    deadline_ns: AtomicU64,
    sequence: AtomicU64,
    execution_active: AtomicBool,
    paused: AtomicBool,
    stopping: AtomicBool,
    vm_broken_after_self_stop: AtomicBool,
    current_tick: AtomicU64,
    wait_armed: AtomicBool,
    #[cfg(feature = "scenario-luau")]
    extension_wait_sequence: AtomicU64,
    #[cfg(feature = "scenario-luau")]
    extension_finish_pending: AtomicBool,
    failure: Mutex<Option<ScriptFailure>>,
    hook_failure: Mutex<Option<ScriptFailure>>,
    stop_receipt: Mutex<Option<ScriptStopReceipt>>,
    settings: Mutex<Arc<SettingsBag>>,
    logs: Mutex<LogBuffer>,
    game_data: Option<Arc<api::game_data::SelectedGameData>>,
    outcomes: Mutex<VecDeque<TickOutcome>>,
    client: Mutex<SeatClient>,
    #[cfg(feature = "test-hooks")]
    test_elapsed_ns: AtomicU64,
    #[cfg(feature = "test-hooks")]
    dispatch_budget_ns: AtomicU64,
    #[cfg(feature = "test-hooks")]
    test_waiting_for_completion: AtomicBool,
    #[cfg(feature = "test-hooks")]
    test_wait_token: AtomicU64,
    #[cfg(feature = "test-hooks")]
    test_user_move_intent_seq: AtomicU64,
    #[cfg(feature = "test-hooks")]
    test_walk_generation: AtomicU64,
}

impl RunState {
    pub(crate) fn game_data(&self) -> Option<&api::game_data::SelectedGameData> {
        self.game_data.as_deref()
    }

    fn new(
        settings: Arc<SettingsBag>,
        game_data: Option<Arc<api::game_data::SelectedGameData>>,
        client: SeatClient,
    ) -> Self {
        Self {
            started: Instant::now(),
            phase: AtomicU8::new(PHASE_SETUP),
            latch: AtomicU8::new(LATCH_EMPTY),
            deadline_ns: AtomicU64::new(NO_DEADLINE),
            sequence: AtomicU64::new(0),
            execution_active: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            vm_broken_after_self_stop: AtomicBool::new(false),
            current_tick: AtomicU64::new(0),
            wait_armed: AtomicBool::new(false),
            #[cfg(feature = "scenario-luau")]
            extension_wait_sequence: AtomicU64::new(0),
            #[cfg(feature = "scenario-luau")]
            extension_finish_pending: AtomicBool::new(false),
            failure: Mutex::new(None),
            hook_failure: Mutex::new(None),
            stop_receipt: Mutex::new(None),
            settings: Mutex::new(settings),
            game_data,
            logs: Mutex::new(LogBuffer::default()),
            outcomes: Mutex::new(VecDeque::new()),
            client: Mutex::new(client),
            #[cfg(feature = "test-hooks")]
            test_elapsed_ns: AtomicU64::new(0),
            #[cfg(feature = "test-hooks")]
            dispatch_budget_ns: AtomicU64::new(DISPATCH_BUDGET.as_nanos() as u64),
            #[cfg(feature = "test-hooks")]
            test_waiting_for_completion: AtomicBool::new(false),
            #[cfg(feature = "test-hooks")]
            test_wait_token: AtomicU64::new(0),
            #[cfg(feature = "test-hooks")]
            test_user_move_intent_seq: AtomicU64::new(0),
            #[cfg(feature = "test-hooks")]
            test_walk_generation: AtomicU64::new(0),
        }
    }

    fn phase(&self) -> u8 {
        self.phase.load(Ordering::Relaxed)
    }

    fn now_ns(&self) -> u64 {
        let elapsed = self.started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
        #[cfg(feature = "test-hooks")]
        {
            elapsed.saturating_add(self.test_elapsed_ns.load(Ordering::Relaxed))
        }
        #[cfg(not(feature = "test-hooks"))]
        {
            elapsed
        }
    }

    fn set_deadline(&self, budget: Duration) {
        let budget = budget.as_nanos().min(u64::MAX as u128) as u64;
        self.deadline_ns
            .store(self.now_ns().saturating_add(budget), Ordering::Relaxed);
    }

    fn set_dispatch_deadline(&self) {
        #[cfg(feature = "test-hooks")]
        let budget = Duration::from_nanos(self.dispatch_budget_ns.load(Ordering::Relaxed));
        #[cfg(not(feature = "test-hooks"))]
        let budget = DISPATCH_BUDGET;
        self.set_deadline(budget);
    }

    fn clear_deadline(&self) {
        self.deadline_ns.store(NO_DEADLINE, Ordering::Relaxed);
    }

    fn begin_entry(&self, phase: u8) {
        lock(&self.logs).begin_entry();
        self.phase.store(phase, Ordering::Relaxed);
        self.sequence.fetch_add(1, Ordering::Relaxed);
        self.execution_active.store(true, Ordering::Relaxed);
        self.wait_armed.store(false, Ordering::Relaxed);
    }

    fn end_entry(&self) {
        self.execution_active.store(false, Ordering::Relaxed);
        self.phase.store(PHASE_SETUP, Ordering::Relaxed);
    }

    fn check_lua(&self, lua: &Lua) -> mlua::Result<()> {
        let phase = self.phase();
        let latch = self.latch.load(Ordering::Relaxed);
        if latch == LATCH_WATCHDOG || latch == LATCH_MEMORY || latch == LATCH_INTERNAL {
            return Err(Error::runtime("Luau entry stopped"));
        }
        if phase == PHASE_HOOK && lock(&self.hook_failure).is_some() {
            return Err(Error::runtime("Luau onStop hook stopped"));
        }
        if latch == LATCH_SELF_STOP && phase != PHASE_HOOK {
            return Err(Error::runtime("Luau script stopped itself"));
        }

        let used = lua.used_memory();
        if used >= SOFT_MEMORY_LIMIT_BYTES {
            self.trip(LATCH_MEMORY);
            return Err(Error::runtime("Luau memory limit exceeded"));
        }
        let deadline = self.deadline_ns.load(Ordering::Relaxed);
        if deadline != NO_DEADLINE && self.now_ns() >= deadline {
            self.trip(LATCH_WATCHDOG);
            return Err(Error::runtime("Luau execution deadline exceeded"));
        }
        Ok(())
    }

    fn trip(&self, latch: u8) {
        if self.phase() == PHASE_HOOK {
            self.set_hook_failure(failure_for_latch(latch, PHASE_HOOK));
            return;
        }
        if self
            .latch
            .compare_exchange(LATCH_EMPTY, latch, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            *lock(&self.failure) = Some(failure_for_latch(latch, self.phase()));
        }
    }

    fn internal_failure(&self) {
        if self.phase() == PHASE_HOOK {
            self.set_hook_failure(internal_failure());
        } else if self.latch.load(Ordering::Relaxed) == LATCH_SELF_STOP {
            self.vm_broken_after_self_stop
                .store(true, Ordering::Relaxed);
            self.set_hook_failure(internal_failure());
        } else {
            self.trip(LATCH_INTERNAL);
        }
    }

    fn write_self_stop(&self, reason: String) {
        if self
            .latch
            .compare_exchange(
                LATCH_EMPTY,
                LATCH_SELF_STOP,
                Ordering::Relaxed,
                Ordering::Relaxed,
            )
            .is_ok()
        {
            *lock(&self.stop_receipt) = Some(ScriptStopReceipt {
                tick: self.current_tick.load(Ordering::Relaxed),
                reason,
                failure: None,
            });
        }
    }

    fn observe_callback_error(&self, error: &Error) {
        if error_has_memory(error) {
            self.trip(LATCH_MEMORY);
        } else if error_has_lost_refusal(error) {
            if self.phase() == PHASE_HOOK {
                self.set_hook_failure(ScriptFailure {
                    code: Arc::from("luau-internal"),
                    message: Arc::from("the VM lost an error while it handled another error"),
                });
            } else if self.latch.load(Ordering::Relaxed) == LATCH_SELF_STOP {
                self.vm_broken_after_self_stop
                    .store(true, Ordering::Relaxed);
                self.set_hook_failure(ScriptFailure {
                    code: Arc::from("luau-internal"),
                    message: Arc::from("the VM lost an error while it handled another error"),
                });
            } else {
                self.trip(LATCH_INTERNAL);
            }
        }
    }

    fn observe_resume_error(&self, error: &Error) {
        if error_has_memory(error) {
            self.trip(LATCH_MEMORY);
        }
    }

    fn set_hook_failure(&self, failure: ScriptFailure) {
        let mut current = lock(&self.hook_failure);
        if current.is_none() {
            *current = Some(failure);
        }
    }

    fn failure(&self) -> ScriptFailure {
        lock(&self.failure)
            .clone()
            .unwrap_or_else(|| failure_for_latch(self.latch.load(Ordering::Relaxed), self.phase()))
    }

    fn hook_failure(&self) -> Option<ScriptFailure> {
        lock(&self.hook_failure).clone()
    }

    fn client_lock(&self) -> mlua::Result<MutexGuard<'_, SeatClient>> {
        match self.client.lock() {
            Ok(client) => Ok(client),
            Err(poisoned) => {
                self.internal_failure();
                Ok(poisoned.into_inner())
            }
        }
    }

    fn push_log(&self, line: String) -> Result<(), &'static str> {
        lock(&self.logs).push(line)
    }

    /// `api.log` and `print`.
    pub(crate) fn log_line(&self, line: String) -> Result<(), Refusal> {
        self.push_log(line).map_err(Refusal::Run)
    }

    /// `api.stop`: write the self-stop latch. The call then ends its entry
    /// with an error, so no later statement of the entry runs.
    pub(crate) fn request_self_stop(&self, reason: String) -> Result<(), Refusal> {
        if !matches!(self.phase(), PHASE_TICK | PHASE_PAINT) {
            return Err(Refusal::Run("is only available during tick or paint"));
        }
        self.write_self_stop(reason);
        Err(Refusal::Run("Luau script stopped itself"))
    }

    /// `api.wait`: the seat client owes the next unheld game tick.
    pub(crate) fn await_next_tick(&self) -> Result<(), Refusal> {
        if self.phase() != PHASE_TICK {
            return Err(Refusal::Run("is only available during tick"));
        }
        self.client_lock()?.await_next_tick()?;
        self.wait_armed.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// One value of the posted settings bag.
    pub(crate) fn setting(&self, key: &str) -> Option<serde_json::Value> {
        lock(&self.settings).get(key).cloned()
    }

    /// `api.walk.*`: queue one walk row through the seat client with the
    /// route generation and the movement intent of the lent frame. The slot
    /// admits it through its seat, as for a JS v2 walk op.
    pub(crate) fn await_walk(
        &self,
        request: InteractReq,
        frame: Option<&Frame<'_>>,
    ) -> Result<(), Refusal> {
        if self.phase() != PHASE_TICK {
            return Err(Refusal::Run("is only available during tick"));
        }
        let frame = frame.ok_or(Refusal::NoInput)?;
        self.client_lock()?.queue_walk(
            request,
            frame.native.walk_outcome_generation,
            frame.input,
        )?;
        self.wait_armed.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// Starts a typed bank operation through the native seat.
    pub(crate) fn await_bank(
        &self,
        args: BankSeatArgs,
        frame: Option<&Frame<'_>>,
    ) -> Result<(), Refusal> {
        if self.phase() != PHASE_TICK {
            return Err(Refusal::Run("is only available during tick"));
        }
        let _ = frame.ok_or(Refusal::NoInput)?;
        args.validate(NativeKind::BankPlan)
            .map_err(|_| Refusal::Run("native bank request is invalid"))?;
        self.client_lock()?
            .start_awaited(NativeKind::BankPlan, SeatStartArgs::Bank(args), None)?;
        self.wait_armed.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// Queues one typed entity interaction through the native seat.
    pub(crate) fn queue_interaction(
        &self,
        request: InteractReq,
        frame: Option<&Frame<'_>>,
    ) -> Result<(), Refusal> {
        if self.phase() != PHASE_TICK {
            return Err(Refusal::Run("is only available during tick"));
        }
        let _ = frame.ok_or(Refusal::NoInput)?;
        self.client_lock()?.queue_interaction(request)?;
        Ok(())
    }

    /// Starts one native combat session fight through the native seat.
    pub(crate) fn await_combat(
        &self,
        request: CombatSessionRequest,
        frame: Option<&Frame<'_>>,
    ) -> Result<(), Refusal> {
        if self.phase() != PHASE_TICK {
            return Err(Refusal::Run("is only available during tick"));
        }
        let _ = frame.ok_or(Refusal::NoInput)?;
        request
            .check()
            .map_err(|error| Refusal::Detail(error.to_string()))?;
        self.client_lock()?.start_awaited(
            NativeKind::Combat,
            SeatStartArgs::Combat(request),
            None,
        )?;
        self.wait_armed.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// Starts one native Gatherer session through the native seat.
    pub(crate) fn await_gather(
        &self,
        settings: SettingsBag,
        frame: Option<&Frame<'_>>,
    ) -> Result<(), Refusal> {
        if self.phase() != PHASE_TICK {
            return Err(Refusal::Run("is only available during tick"));
        }
        let _ = frame.ok_or(Refusal::NoInput)?;
        GathererSettings::from_bag(&settings)
            .map_err(|error| Refusal::Detail(script::api_gather::settings_refusal(error)))?;
        self.client_lock()?.start_awaited(
            NativeKind::Gather,
            SeatStartArgs::Gather(settings),
            None,
        )?;
        self.wait_armed.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// Starts one owned quest progress read through the native seat.
    pub(crate) fn await_quest_progress(
        &self,
        name: String,
        frame: Option<&Frame<'_>>,
    ) -> Result<(), Refusal> {
        if self.phase() != PHASE_TICK {
            return Err(Refusal::Run("is only available during tick"));
        }
        let _ = frame.ok_or(Refusal::NoInput)?;
        self.client_lock()?.start_awaited(
            NativeKind::QuestProgress,
            SeatStartArgs::QuestProgress {
                name,
                journal_only: false,
            },
            None,
        )?;
        self.wait_armed.store(true, Ordering::Relaxed);
        Ok(())
    }

    fn drain_logs(&self) -> Vec<String> {
        lock(&self.logs).drain()
    }

    fn push_outcome(&self, outcome: TickOutcome) {
        let mut outcomes = lock(&self.outcomes);
        if outcomes.len() == MAX_TICK_OUTCOMES {
            outcomes.pop_front();
        }
        outcomes.push_back(outcome);
    }

    fn drain_outcomes(&self) -> Vec<TickOutcome> {
        lock(&self.outcomes).drain(..).collect()
    }

    fn set_settings(&self, settings: &SettingsBag) {
        *lock(&self.settings) = Arc::new(settings.clone());
    }

    #[cfg(feature = "test-hooks")]
    fn advance_test_clock(&self, nanos: u64) {
        let _ =
            self.test_elapsed_ns
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                    Some(current.saturating_add(nanos))
                });
    }
}

#[derive(Default)]
struct LogBuffer {
    lines: VecDeque<String>,
    queue_bytes: usize,
    entry_lines: usize,
    entry_bytes: usize,
}

impl LogBuffer {
    fn begin_entry(&mut self) {
        self.entry_lines = 0;
        self.entry_bytes = 0;
    }

    fn push(&mut self, line: String) -> Result<(), &'static str> {
        let bytes = line.len();
        if bytes > MAX_LOG_LINE_BYTES {
            return Err("log line exceeds 4096 bytes");
        }
        if self.entry_lines >= MAX_LOG_LINES_PER_ENTRY
            || self.entry_bytes.saturating_add(bytes) > MAX_LOG_BYTES_PER_ENTRY
        {
            return Err("log budget exceeds 256 lines or 65536 bytes per entry");
        }
        if self.lines.len() >= MAX_LOG_QUEUE_LINES
            || self.queue_bytes.saturating_add(bytes) > MAX_LOG_QUEUE_BYTES
        {
            return Err("log queue exceeds 1024 lines or 262144 bytes");
        }
        self.queue_bytes += bytes;
        self.entry_bytes += bytes;
        self.entry_lines += 1;
        self.lines.push_back(line);
        Ok(())
    }

    fn drain(&mut self) -> Vec<String> {
        self.queue_bytes = 0;
        self.lines.drain(..).collect()
    }
}

fn failure_for_latch(latch: u8, phase: u8) -> ScriptFailure {
    match latch {
        LATCH_WATCHDOG => ScriptFailure {
            code: Arc::from("luau-watchdog"),
            message: Arc::from(match phase {
                PHASE_HOOK => "onStop did not finish within 50 ms",
                PHASE_LOAD => "the load entry did not finish within 50 ms",
                _ => "the script did not yield within 600 ms",
            }),
        },
        LATCH_MEMORY => ScriptFailure {
            code: Arc::from("luau-memory"),
            message: Arc::from(match phase {
                PHASE_HOOK => "onStop used more than 16 MiB",
                PHASE_LOAD => "the load entry used more than 16 MiB",
                _ => "the script used more than 16 MiB",
            }),
        },
        _ => internal_failure(),
    }
}

fn internal_failure() -> ScriptFailure {
    ScriptFailure {
        code: Arc::from("luau-internal"),
        message: Arc::from("the VM lost an error while it handled another error"),
    }
}

fn failure_from_error(code: &'static str, message: String) -> ScriptFailure {
    ScriptFailure {
        code: Arc::from(code),
        message: Arc::from(message),
    }
}

fn error_has_memory(error: &Error) -> bool {
    match error {
        Error::MemoryError(_) => true,
        Error::CallbackError { cause, .. } => error_has_memory(cause),
        _ => false,
    }
}

fn error_has_lost_refusal(error: &Error) -> bool {
    match error {
        Error::RuntimeError(message) => message == LOST_ERROR,
        Error::CallbackError { cause, .. } => error_has_lost_refusal(cause),
        _ => false,
    }
}

fn bounded_display(value: &impl fmt::Display) -> String {
    let mut output = BoundedDisplay::new(MAX_ERROR_BYTES);
    let _ = write!(&mut output, "{value}");
    output.finish()
}

struct BoundedDisplay {
    value: String,
    max: usize,
    truncated: bool,
}

impl BoundedDisplay {
    fn new(max: usize) -> Self {
        Self {
            value: String::with_capacity(max.min(256)),
            max,
            truncated: false,
        }
    }

    fn finish(mut self) -> String {
        if self.truncated {
            const SUFFIX: &str = "…";
            while self.value.len() + SUFFIX.len() > self.max {
                self.value.pop();
            }
            self.value.push_str(SUFFIX);
        }
        self.value
    }
}

impl fmt::Write for BoundedDisplay {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        if self.truncated {
            return Ok(());
        }
        let remaining = self.max.saturating_sub(self.value.len());
        if text.len() <= remaining {
            self.value.push_str(text);
            return Ok(());
        }
        let mut end = remaining;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        self.value.push_str(&text[..end]);
        self.truncated = true;
        Ok(())
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct ActiveVm {
    lua: Lua,
    api: Table,
    frame: Table,
    fallback: LuaString,
    tick_function: Function,
    tick_thread: Thread,
    tick_needs_reset: bool,
    tick_suspended: bool,
    paint: Option<PaintHook>,
    stop_function: Option<Function>,
    stop_thread: Option<Thread>,
}

struct PaintHook {
    callback: Function,
    entry: Function,
    thread: Thread,
    needs_reset: bool,
    recorder: CanvasRecorder,
}

impl PaintHook {
    fn new(lua: &Lua, callback: Function, entry: Function) -> mlua::Result<Self> {
        let thread = lua.create_thread(entry.clone())?;
        Ok(Self {
            callback,
            entry,
            thread,
            needs_reset: false,
            recorder: CanvasRecorder::default(),
        })
    }
}

/// One Luau VM. Every entry is entered synchronously by `Thread::resume`.
pub struct LuauSurfaceRun {
    vm: Option<ActiveVm>,
    state: Arc<RunState>,
    generation: AtomicU64,
    last_snapshot_facts: Option<PostedSnapshotFacts>,
    paint: Option<Arc<ScriptPaint>>,
    #[cfg(feature = "scenario-luau")]
    scenario_extension: Option<LuauScenarioExtension>,
}

impl LuauSurfaceRun {
    #[cfg(feature = "test-hooks")]
    pub fn set_dispatch_budget_for_test(&self, budget: Duration) {
        self.state.dispatch_budget_ns.store(
            budget.as_nanos().min(u64::MAX as u128) as u64,
            Ordering::Relaxed,
        );
    }

    fn reset_thread(&self, thread: &Thread, function: &Function) -> bool {
        match thread.reset(function.clone()) {
            Ok(()) => true,
            Err(error) => {
                self.state.observe_resume_error(&error);
                self.state.internal_failure();
                false
            }
        }
    }

    fn settled_tick(&self, tick: u64) -> Option<TickOutcome> {
        if self
            .state
            .client_lock()
            .is_ok_and(|mut client| client.loop_settled().is_ok())
        {
            Some(TickOutcome::Success {
                tick,
                generation: self.generation.load(Ordering::Relaxed),
            })
        } else {
            self.state.internal_failure();
            None
        }
    }

    fn run_tick(&mut self, vm: &mut ActiveVm, tick: u64) -> Option<TickOutcome> {
        if vm.tick_needs_reset && !self.reset_thread(&vm.tick_thread, &vm.tick_function) {
            return None;
        }
        vm.tick_needs_reset = false;
        self.state.wait_armed.store(false, Ordering::Relaxed);
        match execute_entry::<MultiValue>(
            &vm.lua,
            &self.state,
            &vm.tick_thread,
            vm.api.clone(),
            PHASE_TICK,
            true,
        ) {
            EntryOutcome::Returned(_) => {
                vm.tick_suspended = false;
                vm.tick_needs_reset = true;
                self.settled_tick(tick)
            }
            EntryOutcome::Yielded => {
                vm.tick_suspended = true;
                None
            }
            EntryOutcome::UserError(message) => {
                vm.tick_suspended = false;
                vm.tick_needs_reset = true;
                Some(TickOutcome::Error {
                    tick,
                    generation: self.generation.load(Ordering::Relaxed),
                    message,
                })
            }
            EntryOutcome::SelfStop
            | EntryOutcome::Trip(_)
            | EntryOutcome::InternalAfterSelfStop => {
                vm.tick_suspended = false;
                None
            }
        }
    }

    fn resume_tick<A: mlua::IntoLuaMulti>(
        &mut self,
        vm: &mut ActiveVm,
        tick: u64,
        args: A,
    ) -> Option<TickOutcome> {
        self.state.wait_armed.store(false, Ordering::Relaxed);
        match execute_entry::<MultiValue>(
            &vm.lua,
            &self.state,
            &vm.tick_thread,
            args,
            PHASE_TICK,
            true,
        ) {
            EntryOutcome::Returned(_) => {
                vm.tick_suspended = false;
                vm.tick_needs_reset = true;
                self.settled_tick(tick)
            }
            EntryOutcome::Yielded => {
                vm.tick_suspended = true;
                None
            }
            EntryOutcome::UserError(message) => {
                vm.tick_suspended = false;
                vm.tick_needs_reset = true;
                Some(TickOutcome::Error {
                    tick,
                    generation: self.generation.load(Ordering::Relaxed),
                    message,
                })
            }
            EntryOutcome::SelfStop
            | EntryOutcome::Trip(_)
            | EntryOutcome::InternalAfterSelfStop => {
                vm.tick_suspended = false;
                None
            }
        }
    }

    fn run_paint(&mut self, vm: &mut ActiveVm, tick: u64) -> Option<TickOutcome> {
        let paint = vm.paint.as_mut()?;
        if paint.needs_reset && !self.reset_thread(&paint.thread, &paint.entry) {
            return None;
        }
        paint.needs_reset = true;
        paint.recorder.reset();

        let state = &self.state;
        let fallback = &vm.fallback;
        let outcome = vm.lua.scope(|scope| {
            let recorder = &mut paint.recorder;
            let dispatch = scope.create_function_mut(move |lua, args: CanvasArgs| {
                let result = catch_unwind(AssertUnwindSafe(|| {
                    state.check_lua(lua)?;
                    canvas::record(lua, recorder, args)
                }));
                let message = match result {
                    Ok(Ok(value)) => return Ok((true, value)),
                    Ok(Err(error)) => {
                        state.observe_callback_error(&error);
                        match error {
                            Error::RuntimeError(message) => message,
                            _ => bounded_display(&error),
                        }
                    }
                    Err(_) => {
                        state.internal_failure();
                        return Ok((false, Value::String(fallback.clone())));
                    }
                };
                // ADR 0023 item 30: report status, never a callback error.
                let value = lua.create_string(message).unwrap_or_else(|error| {
                    state.observe_callback_error(&error);
                    fallback.clone()
                });
                Ok((false, Value::String(value)))
            })?;
            let lease = vm.lua.create_table_with_capacity(1, 0)?;
            lease.raw_set(1, dispatch)?;
            let result = execute_entry::<()>(
                &vm.lua,
                state,
                &paint.thread,
                (paint.callback.clone(), lease.clone()),
                PHASE_PAINT,
                false,
            );
            // Escaped contexts refuse in Lua before calling an expired Rust
            // function. The scope invalidates the function itself as well.
            lease.raw_set(1, false)?;
            Ok(result)
        });
        let taken = paint.recorder.take();
        let error = match outcome {
            Ok(EntryOutcome::Returned(())) => None,
            Ok(EntryOutcome::Yielded) => Some("onPaint yielded outside api.wait".to_owned()),
            Ok(EntryOutcome::UserError(message)) => Some(format!("onPaint: {message}")),
            Ok(
                EntryOutcome::SelfStop
                | EntryOutcome::Trip(_)
                | EntryOutcome::InternalAfterSelfStop,
            ) => return None,
            Err(error) => {
                self.conversion_failed(&error);
                return None;
            }
        };
        let diagnostic = taken.fail.or(error.as_deref());
        self.paint = if let Some(message) = diagnostic {
            Some(Arc::new(ScriptPaint {
                title: Some("onPaint".into()),
                accent: Some("#ff5555".into()),
                lines: vec![message.to_owned()],
                ..ScriptPaint::default()
            }))
        } else if taken.overflow || taken.ops.is_empty() {
            None
        } else {
            Some(Arc::new(ScriptPaint {
                canvas: taken.ops,
                ..ScriptPaint::default()
            }))
        };
        error.map(|message| TickOutcome::Error {
            tick,
            generation: self.generation.load(Ordering::Relaxed),
            message,
        })
    }

    /// The entries of one dispatch, inside the lending scope: the resume of
    /// an awaited binding, then a new `tick`, then `onPaint` (rules X4-X6).
    /// `Err` means that the run failed and drops its VM.
    fn run_entries(
        &mut self,
        vm: &mut ActiveVm,
        snap_tick: u64,
        is_game_tick: bool,
        held: bool,
        resume_ready: bool,
    ) -> Result<Option<TickOutcome>, ()> {
        let mut outcome = None;
        let mut resumed_wait = false;
        #[cfg(feature = "scenario-luau")]
        let mut tick_entered = false;
        if resume_ready {
            #[cfg(feature = "scenario-luau")]
            if let Some(completion) = self.take_scenario_completion()? {
                resumed_wait = true;
                tick_entered = true;
                let value = match completion {
                    ExtensionPayload::Unit => Value::Nil,
                    ExtensionPayload::Boolean(value) => Value::Boolean(value),
                };
                outcome = self.resume_tick(vm, snap_tick, value);
            }
            if !resumed_wait {
                let (awaited, completion) = self
                    .state
                    .client_lock()
                    .ok()
                    .map(|mut client| (client.awaiting(), client.take_completion()))
                    .unwrap_or((None, None));
                if let Some(completion) = completion {
                    resumed_wait = true;
                    #[cfg(feature = "scenario-luau")]
                    {
                        tick_entered = true;
                    }
                    let value = self.resume_value(&vm.lua, awaited, completion)?;
                    outcome = self.resume_tick(vm, snap_tick, value);
                }
            }
        }
        if is_game_tick && !held && !vm.tick_suspended && !resumed_wait {
            #[cfg(feature = "scenario-luau")]
            {
                tick_entered = true;
            }
            outcome = self.run_tick(vm, snap_tick);
        }
        #[cfg(feature = "scenario-luau")]
        if tick_entered {
            if let Some(extension) = self.scenario_extension.as_ref() {
                // LD2 V08: an uncaught scenario Tick error fixes failure. The
                // durable fault survives the discarded staging and later ticks.
                if let Some(TickOutcome::Error { message, .. }) = &outcome {
                    extension.dock().latch_fault(
                        extension.binding(),
                        None,
                        ExtensionEntry::Tick,
                        ExtensionFaultCode::UncaughtError,
                        message,
                    );
                }
                let accepted = !matches!(&outcome, Some(TickOutcome::Error { .. }))
                    && self.state.latch.load(Ordering::Relaxed) == LATCH_EMPTY
                    && extension.dock().fault().is_none();
                if extension
                    .dock()
                    .finish_dispatch(extension.binding(), accepted)
                    .is_err()
                {
                    self.state
                        .extension_wait_sequence
                        .store(0, Ordering::Relaxed);
                    self.state
                        .extension_finish_pending
                        .store(false, Ordering::Relaxed);
                    self.state.internal_failure();
                    return Err(());
                }
                if accepted {
                    self.state
                        .extension_finish_pending
                        .store(extension.dock().is_finished(), Ordering::Relaxed);
                } else {
                    self.state
                        .extension_wait_sequence
                        .store(0, Ordering::Relaxed);
                    self.state
                        .extension_finish_pending
                        .store(false, Ordering::Relaxed);
                }
                if extension.dock().fault().is_some() {
                    self.state
                        .extension_finish_pending
                        .store(false, Ordering::Relaxed);
                    self.state.internal_failure();
                    return Err(());
                }
            }
        }
        if is_game_tick && self.state.latch.load(Ordering::Relaxed) == LATCH_EMPTY {
            #[cfg(feature = "scenario-luau")]
            let finishing = self.state.extension_finish_pending.load(Ordering::Relaxed);
            #[cfg(not(feature = "scenario-luau"))]
            let finishing = false;
            if !finishing {
                if let Some(paint_outcome) = self.run_paint(vm, snap_tick) {
                    outcome = Some(match outcome {
                        Some(TickOutcome::Error {
                            tick,
                            generation,
                            message,
                        }) => TickOutcome::Error {
                            tick,
                            generation,
                            message: bounded_string(format!("{message}; {paint_outcome:?}")),
                        },
                        _ => paint_outcome,
                    });
                }
            }
        }
        Ok(outcome)
    }

    #[cfg(feature = "scenario-luau")]
    fn take_scenario_completion(&self) -> Result<Option<ExtensionPayload>, ()> {
        let Some(extension) = self.scenario_extension.as_ref() else {
            return Ok(None);
        };
        let sequence = self.state.extension_wait_sequence.load(Ordering::Relaxed);
        if sequence == 0
            || !extension
                .dock()
                .completion_ready(extension.binding(), sequence)
        {
            return Ok(None);
        }
        let payload = match extension
            .dock()
            .take_completion(extension.binding(), sequence)
        {
            Ok(Some(payload)) => payload,
            Ok(None) | Err(_) => {
                self.state.internal_failure();
                return Err(());
            }
        };
        self.state
            .extension_wait_sequence
            .store(0, Ordering::Relaxed);
        Ok(Some(payload))
    }
    /// The value that the awaited binding returns when its wait resumes.
    fn resume_value(
        &self,
        lua: &Lua,
        awaited: Option<Awaited>,
        completion: SeatCompletion,
    ) -> Result<Value, ()> {
        #[cfg(feature = "test-hooks")]
        if self
            .state
            .test_waiting_for_completion
            .swap(false, Ordering::Relaxed)
        {
            let request_token = self.state.test_wait_token.swap(0, Ordering::Relaxed);
            return test_completion_table(lua, completion, request_token)
                .map(Value::Table)
                .map_err(|error| self.conversion_failed(&error));
        }
        convert::completion(lua, awaited, &completion)
            .map_err(|error| self.conversion_failed(&error))
    }

    fn conversion_failed(&self, error: &Error) {
        self.state.observe_callback_error(error);
        self.state.internal_failure();
    }

    fn dispatch_inner(
        &mut self,
        wake: SurfaceWake,
        snap_tick: u64,
        _input_identity: u64,
        input: &SnapshotInput<'_>,
        native: &NativeFactsInput<'_>,
    ) -> LentOutcome {
        let Some(mut vm) = self.vm.take() else {
            return LentOutcome::Refused;
        };
        #[cfg(feature = "scenario-luau")]
        if self
            .scenario_extension
            .as_ref()
            .is_some_and(|extension| extension.dock().is_finished())
        {
            self.vm = Some(vm);
            return LentOutcome::Accepted;
        }
        self.state.current_tick.store(snap_tick, Ordering::Relaxed);
        #[cfg(feature = "test-hooks")]
        {
            self.state
                .test_user_move_intent_seq
                .store(input.user_move_intent_seq, Ordering::Relaxed);
            self.state
                .test_walk_generation
                .store(native.walk_outcome_generation, Ordering::Relaxed);
        }
        self.state.set_dispatch_deadline();
        let facts = PostedSnapshotFacts {
            withdraw_x_result_seq: input.withdraw_x_result_seq,
            bank_op_result_seq: input.bank_op_result_seq,
            walk_outcome_seq: native.walk_outcome_seq,
            bank_selection: native.bank_selection,
            route_inspect: RouteInspectIdentities {
                latest: (
                    native.route_inspect.latest.seq,
                    native.route_inspect.latest.generation,
                    native.route_inspect.latest.request_id,
                ),
                prev: (
                    native.route_inspect.prev.seq,
                    native.route_inspect.prev.generation,
                    native.route_inspect.prev.request_id,
                ),
                replaced_id: native.route_inspect.replaced_id,
                replaced_prev_id: native.route_inspect.replaced_prev_id,
                refused: [
                    native.route_inspect.refused_id,
                    native.route_inspect.refused_id_2,
                    native.route_inspect.refused_id_3,
                ],
            },
        };
        self.last_snapshot_facts = Some(facts);

        let (release_floor, is_game_tick, held) = match wake {
            SurfaceWake::Tick { held } => (0, true, held),
            SurfaceWake::Evidence => (0, false, false),
            SurfaceWake::SeatPage { release_floor } => (release_floor, false, false),
        };
        {
            let mut client = match self.state.client_lock() {
                Ok(client) => client,
                Err(_) => {
                    self.vm = Some(vm);
                    return LentOutcome::Failed(self.state.failure());
                }
            };
            client.accept_delivery(input, native, release_floor, is_game_tick && !held);
        }

        // A dispatch that enters no entry opens no scope and lends nothing.
        let seat_completion_ready = self
            .state
            .client_lock()
            .is_ok_and(|client| client.completion_ready());
        #[cfg(feature = "scenario-luau")]
        let extension_completion_ready =
            self.scenario_extension.as_ref().is_some_and(|extension| {
                let sequence = self.state.extension_wait_sequence.load(Ordering::Relaxed);
                sequence != 0
                    && extension
                        .dock()
                        .completion_ready(extension.binding(), sequence)
            });
        #[cfg(not(feature = "scenario-luau"))]
        let extension_completion_ready = false;
        let resume_ready =
            vm.tick_suspended && !held && (seat_completion_ready || extension_completion_ready);
        let starts_tick = is_game_tick && !held && !vm.tick_suspended;
        let paints = is_game_tick && vm.paint.is_some();
        let mut outcome = None;
        if resume_ready || starts_tick || paints {
            // ADR 0023 item 2: the entries of this dispatch read the lent
            // frame through one scoped reader. The scope ends before the
            // dispatch returns, so no binding keeps a borrow.
            let frame = Frame { input, native };
            let lua = vm.lua.clone();
            let state = Arc::clone(&self.state);
            let fallback = vm.fallback.clone();
            let lent = lua.scope(|scope| {
                let reader = scope.create_function(move |lua, args: DispatchArgs| {
                    Ok(dispatch_row(lua, &state, Some(&frame), &fallback, args))
                })?;
                vm.frame.raw_set(1, reader)?;
                let entered =
                    self.run_entries(&mut vm, snap_tick, is_game_tick, held, resume_ready);
                vm.frame.raw_set(1, false)?;
                Ok(entered)
            });
            match lent {
                Ok(Ok(entered)) => outcome = entered,
                Ok(Err(())) => {
                    self.vm = None;
                    return LentOutcome::Failed(self.state.failure());
                }
                Err(error) => {
                    self.state.observe_callback_error(&error);
                    self.state.internal_failure();
                    self.vm = None;
                    return LentOutcome::Failed(self.state.failure());
                }
            }
        }
        self.state.clear_deadline();
        self.state.execution_active.store(false, Ordering::Relaxed);
        self.state.phase.store(PHASE_SETUP, Ordering::Relaxed);

        let latch = self.state.latch.load(Ordering::Relaxed);
        if latch == LATCH_WATCHDOG || latch == LATCH_MEMORY || latch == LATCH_INTERNAL {
            self.vm = None;
            return LentOutcome::Failed(self.state.failure());
        }
        if self.state.vm_broken_after_self_stop.load(Ordering::Relaxed) {
            self.vm = None;
            return LentOutcome::Accepted;
        }
        if latch == LATCH_SELF_STOP {
            self.vm = Some(vm);
            return LentOutcome::Accepted;
        }
        #[cfg(feature = "scenario-luau")]
        if self
            .scenario_extension
            .as_ref()
            .is_some_and(|extension| extension.dock().fault().is_some())
        {
            self.state.internal_failure();
            self.vm = None;
            return LentOutcome::Failed(self.state.failure());
        }
        #[cfg(feature = "scenario-luau")]
        if self.state.extension_finish_pending.load(Ordering::Relaxed) {
            self.vm = Some(vm);
            return LentOutcome::Accepted;
        }
        if let Some(outcome) = outcome {
            self.state.push_outcome(outcome);
        }
        self.vm = Some(vm);
        LentOutcome::Accepted
    }

    fn stop_inner(&mut self) -> StopCompletion {
        self.state.stopping.store(true, Ordering::Relaxed);
        let mut hook_failure = self.state.hook_failure();
        if self.state.vm_broken_after_self_stop.load(Ordering::Relaxed) {
            hook_failure.get_or_insert_with(internal_failure);
        } else if self.state.latch.load(Ordering::Relaxed) == LATCH_EMPTY
            || self.state.latch.load(Ordering::Relaxed) == LATCH_SELF_STOP
        {
            if let Some(vm) = self.vm.as_mut() {
                if let (Some(_function), Some(thread)) = (&vm.stop_function, &vm.stop_thread) {
                    let reason = lock(&self.state.stop_receipt)
                        .as_ref()
                        .map_or_else(|| "stopped".to_owned(), |receipt| receipt.reason.clone());
                    self.state.set_deadline(HOOK_BUDGET);
                    match execute_entry::<MultiValue>(
                        &vm.lua,
                        &self.state,
                        thread,
                        reason,
                        PHASE_HOOK,
                        false,
                    ) {
                        EntryOutcome::Returned(_) => {}
                        EntryOutcome::Trip(failure) => hook_failure = Some(failure),
                        EntryOutcome::UserError(message) => {
                            hook_failure = Some(failure_from_error(
                                "luau-script",
                                bounded_string(format!("onStop: {message}")),
                            ));
                        }
                        EntryOutcome::Yielded => {
                            hook_failure = Some(failure_from_error(
                                "luau-script",
                                "onStop yielded outside a waiting binding".to_owned(),
                            ));
                        }
                        EntryOutcome::SelfStop | EntryOutcome::InternalAfterSelfStop => {
                            hook_failure = Some(internal_failure());
                        }
                    }
                    self.state.clear_deadline();
                }
            }
        }
        self.vm = None;
        let extension_end = self.close_scenario_dock(hook_failure.as_ref());
        StopCompletion {
            logs: self.state.drain_logs(),
            hook_failure,
            extension_end,
        }
    }

    #[cfg(feature = "scenario-luau")]
    fn close_scenario_dock(&self, hook_failure: Option<&ScriptFailure>) -> Option<ExtensionEnd> {
        let extension = self.scenario_extension.as_ref()?;
        let dock = extension.dock();
        let latch = self.state.latch.load(Ordering::Relaxed);
        let finished =
            self.state.extension_finish_pending.load(Ordering::Relaxed) || dock.is_finished();
        let failed = matches!(latch, LATCH_WATCHDOG | LATCH_MEMORY | LATCH_INTERNAL)
            || (finished && (dock.fault().is_some() || hook_failure.is_some()));
        let cause = if failed {
            ExtensionEndCause::Failed
        } else if finished {
            ExtensionEndCause::Completed
        } else if dock.is_revoked() {
            ExtensionEndCause::Cancelled
        } else {
            ExtensionEndCause::Stopped
        };
        let mut end = ExtensionEnd::new(extension.binding(), cause);
        end.vm_dropped = true;
        end.hook_failure = hook_failure.map(|failure| {
            ExtensionHookFailure::new(failure.code.as_ref(), failure.message.as_ref())
        });
        dock.close(end);
        dock.end()
    }

    #[cfg(not(feature = "scenario-luau"))]
    fn close_scenario_dock(
        &self,
        _hook_failure: Option<&ScriptFailure>,
    ) -> Option<script::surface::extension::ExtensionEnd> {
        None
    }
}

enum EntryOutcome<T> {
    Returned(T),
    Yielded,
    UserError(String),
    SelfStop,
    Trip(ScriptFailure),
    InternalAfterSelfStop,
}

fn execute_entry<R: mlua::FromLuaMulti>(
    lua: &Lua,
    state: &RunState,
    thread: &Thread,
    args: impl mlua::IntoLuaMulti,
    phase: u8,
    allow_wait: bool,
) -> EntryOutcome<R> {
    state.begin_entry(phase);
    let before = state.check_lua(lua);
    let resumed = match before {
        Ok(()) => thread.resume::<R>(args),
        Err(error) => Err(error),
    };
    if let Err(error) = &resumed {
        state.observe_resume_error(error);
    }
    let after = state.check_lua(lua);
    let status = thread.status();
    state.end_entry();

    if let Some(failure) = state.hook_failure() {
        if phase == PHASE_HOOK {
            return EntryOutcome::Trip(failure);
        }
    }
    let latch = state.latch.load(Ordering::Relaxed);
    if latch == LATCH_WATCHDOG || latch == LATCH_MEMORY || latch == LATCH_INTERNAL {
        return EntryOutcome::Trip(state.failure());
    }
    if state.vm_broken_after_self_stop.load(Ordering::Relaxed) {
        return EntryOutcome::InternalAfterSelfStop;
    }
    if latch == LATCH_SELF_STOP && phase != PHASE_HOOK {
        return EntryOutcome::SelfStop;
    }
    if let Err(error) = after {
        state.observe_resume_error(&error);
        let latch = state.latch.load(Ordering::Relaxed);
        if latch != LATCH_EMPTY && latch != LATCH_SELF_STOP {
            return EntryOutcome::Trip(state.failure());
        }
        if phase == PHASE_HOOK {
            if let Some(failure) = state.hook_failure() {
                return EntryOutcome::Trip(failure);
            }
        }
    }
    match resumed {
        Err(error) => EntryOutcome::UserError(bounded_display(&error)),
        Ok(value) if status == ThreadStatus::Finished => EntryOutcome::Returned(value),
        Ok(_)
            if status == ThreadStatus::Resumable
                && allow_wait
                && state.wait_armed.load(Ordering::Relaxed) =>
        {
            EntryOutcome::Yielded
        }
        Ok(_) if status == ThreadStatus::Resumable => {
            EntryOutcome::UserError("entry yielded outside api.wait".to_owned())
        }
        Ok(_) => {
            EntryOutcome::UserError("entry did not finish in a valid coroutine state".to_owned())
        }
    }
}

fn bounded_string(value: String) -> String {
    if value.len() <= MAX_ERROR_BYTES {
        return value;
    }
    let mut end = MAX_ERROR_BYTES.saturating_sub(3);
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    let mut bounded = value[..end].to_owned();
    bounded.push('…');
    bounded
}

impl SurfaceRun for LuauSurfaceRun {
    fn input_delivery(&self) -> InputDelivery {
        InputDelivery::Lent
    }

    fn dispatch_lent(
        &mut self,
        wake: SurfaceWake,
        snap_tick: u64,
        input_identity: u64,
        input: &SnapshotInput<'_>,
        native: NativeFactsInput<'_>,
    ) -> LentOutcome {
        if self.vm.is_none()
            || self.state.paused.load(Ordering::Relaxed)
            || self.state.stopping.load(Ordering::Relaxed)
            || self.state.latch.load(Ordering::Relaxed) != LATCH_EMPTY
        {
            return LentOutcome::Refused;
        }
        match catch_unwind(AssertUnwindSafe(|| {
            self.dispatch_inner(wake, snap_tick, input_identity, input, &native)
        })) {
            Ok(outcome) => outcome,
            Err(_) => {
                self.state.internal_failure();
                if self.state.latch.load(Ordering::Relaxed) == LATCH_SELF_STOP {
                    self.vm = None;
                    LentOutcome::Accepted
                } else {
                    self.vm = None;
                    LentOutcome::Failed(self.state.failure())
                }
            }
        }
    }

    fn poll_ready(&self) -> SurfaceReady {
        SurfaceReady::Ready
    }

    fn generation(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }

    fn bind_runtime_context(&mut self, _context: Arc<ScriptRuntimeContext>) {}

    fn execution_active(&self) -> bool {
        self.state.execution_active.load(Ordering::Relaxed)
    }

    fn execution_sequence(&self) -> (u64, bool) {
        (
            self.state.sequence.load(Ordering::Relaxed),
            self.state.execution_active.load(Ordering::Relaxed),
        )
    }

    fn align_execution(&self, execution: ExecutionId) {
        if let Ok(mut client) = self.state.client_lock() {
            client.align_execution(execution);
        }
    }

    fn reset_session_work(&mut self, execution: Option<ExecutionId>) -> u64 {
        self.last_snapshot_facts = None;
        let generation = self.state.client_lock().map_or_else(
            |_| self.generation.load(Ordering::Relaxed),
            |mut client| client.reset(execution),
        );
        self.generation.store(generation, Ordering::Relaxed);
        generation
    }

    fn reconnect_session_work(&mut self, execution: Option<ExecutionId>) -> u64 {
        self.last_snapshot_facts = None;
        let generation = self.state.client_lock().map_or_else(
            |_| self.generation.load(Ordering::Relaxed),
            |mut client| client.reconnect(execution),
        );
        self.generation.store(generation, Ordering::Relaxed);
        generation
    }

    fn pause(&self) {
        self.state.paused.store(true, Ordering::Relaxed);
    }

    fn resume(&self) {
        self.state.paused.store(false, Ordering::Relaxed);
    }

    fn stop(self: Box<Self>, done: Sender<StopCompletion>) {
        let mut run = *self;
        let completion = match catch_unwind(AssertUnwindSafe(|| run.stop_inner())) {
            Ok(completion) => completion,
            Err(_) => {
                let hook_failure = internal_failure();
                run.vm = None;
                let extension_end = run.close_scenario_dock(Some(&hook_failure));
                StopCompletion {
                    logs: run.state.drain_logs(),
                    hook_failure: Some(hook_failure),
                    extension_end,
                }
            }
        };
        let _ = done.send(completion);
    }

    fn stopped(&self) -> bool {
        self.state.stopping.load(Ordering::Relaxed)
            || self.state.latch.load(Ordering::Relaxed) != LATCH_EMPTY
    }

    fn script_stop_receipt(&self) -> Option<ScriptStopReceipt> {
        lock(&self.state.stop_receipt).clone()
    }

    fn take_script_cut(&self) -> bool {
        false
    }

    fn post_snapshot_delta(
        &mut self,
        _input: &SnapshotInput<'_>,
        _native: NativeFactsInput<'_>,
        _force_banks: bool,
    ) -> bool {
        false
    }

    fn post_snapshot_wake(
        &mut self,
        _input: &SnapshotInput<'_>,
        _native: NativeFactsInput<'_>,
        _force_banks: bool,
        _preserve_inv: bool,
    ) -> bool {
        false
    }

    fn posted_snapshot_facts(&self) -> Option<PostedSnapshotFacts> {
        self.last_snapshot_facts
    }

    fn post_channel_events(&self, _events: &[InteractReq]) -> bool {
        false
    }

    fn post_settings_bag(&self, bag: &SettingsBag) {
        self.state.set_settings(bag);
    }

    fn post_loadouts(&self, _loadouts: &[api::loadout::Loadout]) {}

    fn on_game_tick_at(&self, _snap_tick: u64, _input_identity: u64) {}

    fn on_snapshot_change_at(&self, _snap_tick: u64, _input_identity: u64) {}

    fn on_seat_page_at(&self, _snap_tick: u64, _input_identity: u64, _release_floor: u64) -> bool {
        false
    }

    fn drain_interacts_stamped(&self) -> Vec<QueuedInteract> {
        Vec::new()
    }

    fn restore_interacts_stamped(&self, _drained: Vec<QueuedInteract>) {}

    fn drain_seat_batches(&self) -> Vec<QueuedSeatBatch> {
        self.state
            .client_lock()
            .map_or_else(|_| Vec::new(), |mut client| client.drain_seat_batches())
    }

    fn restore_seat_batches(&self, drained: Vec<QueuedSeatBatch>) {
        if let Ok(mut client) = self.state.client_lock() {
            client.restore_seat_batches(drained);
        }
    }

    fn drain_lifecycle(&self) -> Vec<InteractReq> {
        self.state
            .client_lock()
            .map_or_else(|_| Vec::new(), |mut client| client.drain_lifecycle())
    }

    fn drain_tick_outcomes(&self) -> Vec<TickOutcome> {
        self.state.drain_outcomes()
    }

    fn discard_mouse_interacts(&self) {}

    fn rearm_host_discarded_walk(&self, token: u64) {
        if let Ok(mut client) = self.state.client_lock() {
            let _ = client.rearm_host_discarded_walk(token);
        }
    }

    fn request_recovery_anchor(&self) {}

    fn live_walking_operation(&self) -> bool {
        self.state
            .client_lock()
            .is_ok_and(|client| client.live_walking_operation())
    }

    fn note_manual_walk_takeover(&self, user_move_intent_seq: u64) {
        if let Ok(mut client) = self.state.client_lock() {
            client.note_manual_walk_takeover(user_move_intent_seq);
        }
    }

    fn paint(&self) -> Option<Arc<ScriptPaint>> {
        self.paint.clone()
    }

    fn paint_click(&self, _id: &str) {}

    fn paint_select(&self, _key: &str, _name: &str) {}

    fn journal_paint_hidden(&self, _now: Instant) -> bool {
        false
    }

    fn journal_wait(&self, _now: Instant) -> Option<JournalWait> {
        None
    }

    fn expired_hold_owners(&self, _now: Instant) -> [Option<api::identity::RequestId>; 2] {
        [None, None]
    }

    fn probe(&self, _expr: &str) -> Result<serde_json::Value, SurfaceError> {
        Err(SurfaceError::Probe("not supported".to_owned()))
    }

    fn drain_logs(&self) -> Vec<String> {
        self.state.drain_logs()
    }

    fn ignored_randoms(&self) -> Vec<String> {
        Vec::new()
    }

    fn ignores_random(&self, _name: &str) -> bool {
        false
    }

    fn memory_metrics(&self) -> Option<serde_json::Value> {
        self.vm.as_ref().map(|vm| {
            serde_json::json!({
                "used_bytes": vm.lua.used_memory(),
                "soft_limit_bytes": SOFT_MEMORY_LIMIT_BYTES,
                "hard_limit_bytes": HARD_MEMORY_LIMIT_BYTES,
            })
        })
    }

    fn memory_progress(&self) -> serde_json::Value {
        self.memory_metrics()
            .unwrap_or_else(|| serde_json::json!({"available": false}))
    }

    #[cfg(feature = "test-hooks")]
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    #[cfg(feature = "test-hooks")]
    fn seat_batch_backlog(&self) -> usize {
        self.state
            .client_lock()
            .map_or(0, |client| client.queued_batch_count())
    }

    #[cfg(feature = "test-hooks")]
    fn held_fold_len(&self) -> usize {
        self.state
            .client_lock()
            .map_or(0, |client| client.held_fold_len())
    }
}

/// Test 1 of rule C1 (`LUAU-DESIGN-1114/design-r3.md` 3.4; plan slice L3): the
/// census of every name and table that the sandbox of a new run exposes. A
/// script has no `_G`, so the census reads the VM from Rust, on the VM that
/// `spawn` builds.
#[cfg(test)]
mod sandbox_census {
    use std::collections::{BTreeSet, HashSet};

    use api::selected::RunKey;

    use super::*;

    /// ADR 0023 item 10, in its four parts. Written out here, and not read
    /// from `GLOBAL_ALLOWLIST`, so that a new global fails this census.
    const ADR_GLOBALS: &[&[&str]] = &[
        &["api"],
        &["math", "string", "table", "bit32", "utf8", "buffer"],
        &[
            "assert",
            "error",
            "getmetatable",
            "setmetatable",
            "ipairs",
            "pairs",
            "next",
            "select",
            "tonumber",
            "tostring",
            "type",
            "typeof",
            "rawequal",
            "rawget",
            "rawset",
            "rawlen",
        ],
        &["pcall", "xpcall", "print"],
    ];

    /// The closed field list of each library (ADR 0023 items 10, 26 and 28).
    /// A field that the pinned Luau lacks may be absent; no other field may
    /// be present. `string.pack`, `string.unpack`, `string.packsize`,
    /// `table.foreach` and `table.foreachi` are not on these lists.
    const LIBRARY_FIELDS: &[(&str, &[&str])] = &[
        (
            "math",
            &[
                "abs",
                "acos",
                "asin",
                "atan2",
                "atan",
                "ceil",
                "cosh",
                "cos",
                "deg",
                "exp",
                "floor",
                "fmod",
                "frexp",
                "ldexp",
                "log10",
                "log",
                "max",
                "min",
                "modf",
                "pow",
                "rad",
                "random",
                "randomseed",
                "sinh",
                "sin",
                "sqrt",
                "tanh",
                "tan",
                "noise",
                "clamp",
                "sign",
                "round",
                "map",
                "lerp",
                "isnan",
                "isinf",
                "isfinite",
                "pi",
                "huge",
                "nan",
                "e",
                "phi",
                "sqrt2",
                "tau",
            ],
        ),
        (
            "bit32",
            &[
                "arshift", "band", "bnot", "bor", "bxor", "btest", "extract", "lrotate", "lshift",
                "replace", "rrotate", "rshift", "countlz", "countrz", "byteswap",
            ],
        ),
        (
            "string",
            &[
                "byte", "char", "find", "format", "gmatch", "gsub", "len", "lower", "match", "rep",
                "reverse", "sub", "upper", "split",
            ],
        ),
        (
            "table",
            &[
                "concat", "getn", "maxn", "insert", "remove", "sort", "pack", "unpack", "move",
                "create", "find", "clear", "freeze", "isfrozen", "clone",
            ],
        ),
        (
            "utf8",
            &["offset", "codepoint", "char", "len", "codes", "charpattern"],
        ),
        (
            "buffer",
            &[
                "create",
                "fromstring",
                "tostring",
                "readi8",
                "readu8",
                "readi16",
                "readu16",
                "readi32",
                "readu32",
                "readf32",
                "readf64",
                "writei8",
                "writeu8",
                "writei16",
                "writeu16",
                "writei32",
                "writeu32",
                "writef32",
                "writef64",
                "readstring",
                "writestring",
                "len",
                "copy",
                "fill",
                "readbits",
                "writebits",
                "readinteger",
                "writeinteger",
            ],
        ),
    ];

    fn new_vm() -> (Lua, VmApi) {
        let state = Arc::new(RunState::new(
            Arc::default(),
            None,
            SeatClient::new(ExecutionId::first(RunKey {
                slot: 1,
                run: 1,
                session: 1,
            })),
        ));
        match sandboxed_vm(
            &state,
            #[cfg(feature = "scenario-luau")]
            None,
        ) {
            Ok(vm) => vm,
            Err(error) => panic!("the sandboxed VM builds: {error:?}"),
        }
    }

    fn string_keys(table: &Table) -> BTreeSet<String> {
        table
            .pairs::<Value, Value>()
            .map(|pair| match pair.expect("a table entry reads").0 {
                Value::String(key) => key.to_string_lossy(),
                other => panic!("a table key that is not a string: {other:?}"),
            })
            .collect()
    }

    /// The table that the script reads its globals through: the sandbox
    /// gives the script an empty environment whose `__index` is the frozen
    /// global table.
    fn frozen_globals(lua: &Lua) -> Table {
        let environment = lua.globals();
        assert!(
            environment.is_empty(),
            "the script environment starts empty: {:?}",
            string_keys(&environment)
        );
        let proxy = environment
            .metatable()
            .expect("the sandbox environment has a metatable");
        assert!(proxy.is_readonly(), "the environment metatable is frozen");
        assert_eq!(string_keys(&proxy), BTreeSet::from(["__index".to_owned()]));
        let globals: Table = proxy.raw_get("__index").expect("the frozen global table");
        assert!(globals.is_readonly(), "the global table is frozen");
        globals
    }

    /// Every table that a value of `table` reaches is frozen, has no
    /// metatable, and holds only functions, tables, numbers and strings: no
    /// thread, userdata or other handle into the host.
    fn assert_frozen_tree(path: &str, table: &Table, seen: &mut HashSet<usize>) {
        if !seen.insert(table.to_pointer() as usize) {
            return;
        }
        assert!(table.is_readonly(), "`{path}` is not frozen");
        assert!(table.metatable().is_none(), "`{path}` has a metatable");
        for pair in table.pairs::<Value, Value>() {
            let (key, value) = pair.expect("a table entry reads");
            let Value::String(key) = key else {
                panic!("`{path}` has a key that is not a string: {key:?}");
            };
            let child = format!("{path}.{}", key.to_string_lossy());
            match value {
                Value::Table(inner) => assert_frozen_tree(&child, &inner, seen),
                Value::Function(_) | Value::Integer(_) | Value::Number(_) | Value::String(_) => {}
                other => panic!("`{child}` holds {}", other.type_name()),
            }
        }
    }

    #[test]
    fn the_global_table_holds_only_the_adr_allow_list() {
        let (lua, _api) = new_vm();
        let globals = frozen_globals(&lua);
        let expected = ADR_GLOBALS
            .iter()
            .flat_map(|part| part.iter().map(|name| (*name).to_owned()))
            .collect::<BTreeSet<_>>();
        assert_eq!(string_keys(&globals), expected);
    }

    #[test]
    fn every_reachable_table_is_frozen_and_holds_no_host_handle() {
        let (lua, _api) = new_vm();
        let globals = frozen_globals(&lua);
        let mut seen = HashSet::new();
        assert_frozen_tree("_G", &globals, &mut seen);

        // The string metatable is the one built-in metatable; its `__index`
        // is the frozen `string` library. Other primitive types have none.
        let strings = lua
            .type_metatable::<LuaString>()
            .expect("strings have a metatable");
        assert!(strings.is_readonly(), "the string metatable is frozen");
        assert_eq!(
            string_keys(&strings),
            BTreeSet::from(["__index".to_owned()])
        );
        let index: Table = strings.raw_get("__index").expect("string __index");
        let library: Table = globals.raw_get("string").expect("the string library");
        assert_eq!(index.to_pointer(), library.to_pointer());
        assert!(lua.type_metatable::<Function>().is_none());
        assert!(lua.type_metatable::<Thread>().is_none());
        assert!(lua.type_metatable::<bool>().is_none());
        assert!(lua.type_metatable::<mlua::Number>().is_none());
        assert!(lua.type_metatable::<mlua::LightUserData>().is_none());
    }

    #[test]
    fn each_library_holds_only_its_closed_field_list() {
        let (lua, _api) = new_vm();
        let globals = frozen_globals(&lua);
        for (name, fields) in LIBRARY_FIELDS {
            let library: Table = globals.raw_get(*name).expect("the library is present");
            let allowed = fields
                .iter()
                .map(|field| (*field).to_owned())
                .collect::<BTreeSet<_>>();
            let extra = string_keys(&library)
                .difference(&allowed)
                .cloned()
                .collect::<Vec<_>>();
            assert!(
                extra.is_empty(),
                "`{name}` holds fields off its list: {extra:?}"
            );
        }
    }

    #[test]
    fn the_api_table_holds_exactly_the_binding_table() {
        let (lua, api) = new_vm();
        let globals = frozen_globals(&lua);
        let global_api: Table = globals.raw_get("api").expect("the api global");
        assert_eq!(global_api.to_pointer(), api.api.to_pointer());

        let mut members = BTreeSet::new();
        for pair in global_api.pairs::<LuaString, Value>() {
            let (key, value) = pair.expect("an api entry reads");
            let key = key.to_string_lossy();
            match value {
                Value::Function(_) => {
                    members.insert(key);
                }
                Value::Table(group) => {
                    for pair in group.pairs::<LuaString, Value>() {
                        let (name, value) = pair.expect("an api group entry reads");
                        let path = format!("{key}.{}", name.to_string_lossy());
                        assert!(
                            matches!(value, Value::Function(_)),
                            "`api.{path}` is not a function"
                        );
                        members.insert(path);
                    }
                }
                other => panic!("`api.{key}` holds {}", other.type_name()),
            }
        }
        // The integration seams of `test-hooks` add `api.__test`; a product
        // build has none.
        if cfg!(feature = "test-hooks") {
            members.retain(|path| !path.starts_with("__test."));
        }
        let expected = BINDINGS
            .iter()
            .map(|row| row.path.to_owned())
            .collect::<BTreeSet<_>>();
        assert_eq!(members, expected);
    }
}
