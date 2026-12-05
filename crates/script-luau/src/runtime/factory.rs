use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;

use api::identity::ExecutionId;
use mlua::thread::ThreadStatus;
use mlua::{Function, Lua, Thread, Value};

use crate::manifest::{begins_scenario_header, erase_manifest, SOURCE_LIMIT_BYTES};
#[cfg(feature = "scenario-luau")]
use crate::scenario::LuauScenarioExtension;
use script::native::recovery_hints::RecoveryHintsCell;
use script::surface::client::SeatClient;
#[cfg(feature = "scenario-luau")]
use script::surface::extension::{BoundedText, ExtensionEnd, ExtensionEndCause};
use script::surface::{SurfaceError, SurfaceFactory, SurfaceKind, SurfaceRun, SurfaceStart};

use super::card::LuauStartCard;
use super::execute::{execute_entry, EntryCall, EntryOutcome};
use super::state::RunState;
use super::support::{ActiveVm, PaintHook};
use super::surface::LuauSurfaceRun;
use super::vm::{optional_entry, sandboxed_vm, spawn_error, surface_error};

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
        let card_source = card_source(card)?;
        #[cfg(feature = "scenario-luau")]
        if let Some(extension) = scenario_extension.as_ref() {
            check_binding(extension, execution)?;
        }
        #[cfg(feature = "scenario-luau")]
        let mut scenario_guard = claim_dock(scenario_extension.as_ref())?;
        let state = build_run_state(start, execution);
        #[cfg(feature = "scenario-luau")]
        let (lua, vm_api) = sandboxed_vm(&state, scenario_extension.as_ref())?;
        #[cfg(not(feature = "scenario-luau"))]
        let (lua, vm_api) = sandboxed_vm(&state)?;
        let context = LoadContext {
            lua: &lua,
            state: &state,
            card_name: card.card_name.as_ref(),
            card_source: &card_source,
            paint_entry: &vm_api.paint_entry,
            #[cfg(feature = "scenario-luau")]
            scenario_extension: scenario_extension.as_ref(),
        };
        let loaded = load_script(&context)?;
        #[cfg(feature = "scenario-luau")]
        if let Some(guard) = scenario_guard.as_mut() {
            guard.disarm();
        }
        lua.gc_collect()
            .map_err(|error| spawn_error("luau-load", &error))?;
        let vm = ActiveVm {
            lua,
            api: vm_api.api,
            frame: vm_api.frame,
            fallback: vm_api.fallback,
            tick_function: loaded.tick_function,
            tick_thread: loaded.tick_thread,
            tick_needs_reset: false,
            tick_suspended: false,
            paint: loaded.paint,
            stop_function: loaded.on_stop,
            stop_thread: loaded.stop_thread,
        };
        finalize_spawn(
            vm,
            state,
            execution,
            #[cfg(feature = "scenario-luau")]
            scenario_extension,
        )
    }
}

fn build_run_state(start: &SurfaceStart, execution: ExecutionId) -> Arc<RunState> {
    Arc::new(RunState::new(
        Arc::new(start.settings_bag.as_deref().cloned().unwrap_or_default()),
        start.game_data.clone(),
        SeatClient::new(execution),
    ))
}

fn finalize_spawn(
    vm: ActiveVm,
    state: Arc<RunState>,
    execution: ExecutionId,
    #[cfg(feature = "scenario-luau")] scenario_extension: Option<LuauScenarioExtension>,
) -> Result<Box<dyn SurfaceRun>, SurfaceError> {
    Ok(build_run(
        vm,
        state,
        execution.generation().get(),
        #[cfg(feature = "scenario-luau")]
        scenario_extension,
    ))
}

fn card_source(card: &LuauStartCard) -> Result<Arc<str>, SurfaceError> {
    #[cfg(feature = "scenario-luau")]
    if card.scenario_extension.is_some() {
        let body = card.scenario_body.as_ref().ok_or_else(|| {
            SurfaceError::Spawn(
                "luau-scenario-header: Start has no prevalidated header-erased body".to_owned(),
            )
        })?;
        return Ok(Arc::clone(body.as_arc()));
    }
    #[cfg(feature = "scenario-luau")]
    if begins_scenario_header(&card.source) {
        return Err(SurfaceError::Spawn(
            "luau-load: scenario_header requires an explicit scenario Start".to_owned(),
        ));
    }
    #[cfg(not(feature = "scenario-luau"))]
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
    Ok(erase_manifest(&card.source)
        .map_err(|error| SurfaceError::Spawn(format!("luau-manifest: {error}")))?
        .map_or_else(|| Arc::clone(&card.source), Arc::<str>::from))
}

#[cfg(feature = "scenario-luau")]
fn check_binding(
    extension: &LuauScenarioExtension,
    execution: ExecutionId,
) -> Result<(), SurfaceError> {
    let run = execution.run();
    let binding = extension.binding();
    if binding.slot_incarnation != run.slot || binding.run_key != run.run {
        return Err(SurfaceError::Spawn(
            "luau-extension: RunBinding does not match the admitted execution".to_owned(),
        ));
    }
    Ok(())
}

#[cfg(feature = "scenario-luau")]
fn claim_dock(
    extension: Option<&LuauScenarioExtension>,
) -> Result<Option<ScenarioLoadGuard>, SurfaceError> {
    let Some(extension) = extension else {
        return Ok(None);
    };
    extension
        .dock()
        .claim(extension.binding())
        .map_err(|error| SurfaceError::Spawn(format!("luau-extension: {error}")))?;
    Ok(Some(ScenarioLoadGuard::new(extension.clone())))
}

struct LoadContext<'a> {
    lua: &'a Lua,
    state: &'a Arc<RunState>,
    card_name: &'a str,
    card_source: &'a Arc<str>,
    paint_entry: &'a Function,
    #[cfg(feature = "scenario-luau")]
    scenario_extension: Option<&'a LuauScenarioExtension>,
}

struct LoadedScript {
    tick_function: Function,
    tick_thread: Thread,
    paint: Option<PaintHook>,
    on_stop: Option<Function>,
    stop_thread: Option<Thread>,
}

fn load_script(context: &LoadContext<'_>) -> Result<LoadedScript, SurfaceError> {
    let bytecode = compile_card(context)?;
    let load_thread = spawn_load_thread(context, &bytecode)?;
    let loaded = run_load_entry(context, &load_thread)?;
    let loaded_script = build_loaded_script(context, loaded)?;
    drop(load_thread);
    Ok(loaded_script)
}

fn compile_card(context: &LoadContext<'_>) -> Result<Vec<u8>, SurfaceError> {
    let bytecode = super::compile_bytecode(context.card_source.as_bytes())?;
    if bytecode.first() != Some(&9) {
        return Err(SurfaceError::Spawn(format!(
            "luau-compile: compiler emitted bytecode version {:?}, expected 9",
            bytecode.first()
        )));
    }
    Ok(bytecode)
}

fn spawn_load_thread(context: &LoadContext<'_>, bytecode: &[u8]) -> Result<Thread, SurfaceError> {
    let load_function = context
        .lua
        .load(bytecode)
        .set_name(context.card_name)
        .set_mode(mlua::chunk::ChunkMode::Binary)
        .into_function()
        .map_err(|error| spawn_error("luau-compile", &error))?;
    context
        .lua
        .create_thread(load_function)
        .map_err(|error| spawn_error("luau-load", &error))
}

fn run_load_entry(context: &LoadContext<'_>, load_thread: &Thread) -> Result<Value, SurfaceError> {
    context.state.set_deadline(super::constants::LOAD_BUDGET);
    let loaded = execute_entry::<Value>(
        &EntryCall {
            lua: context.lua,
            state: context.state.as_ref(),
            thread: load_thread,
            phase: super::constants::PHASE_LOAD,
            allow_wait: false,
        },
        (),
    );
    context.state.clear_deadline();
    #[cfg(feature = "scenario-luau")]
    check_load_fault(context.scenario_extension)?;
    load_outcome(loaded, load_thread)
}

fn build_loaded_script(
    context: &LoadContext<'_>,
    loaded: Value,
) -> Result<LoadedScript, SurfaceError> {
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
    let tick_thread = context
        .lua
        .create_thread(tick_function.clone())
        .map_err(|error| spawn_error("luau-load", &error))?;
    let paint = build_paint_hook(context, on_paint)?;
    let stop_thread = on_stop
        .as_ref()
        .map(|function| context.lua.create_thread(function.clone()))
        .transpose()
        .map_err(|error| spawn_error("luau-load", &error))?;
    Ok(LoadedScript {
        tick_function,
        tick_thread,
        paint,
        on_stop,
        stop_thread,
    })
}

fn build_paint_hook(
    context: &LoadContext<'_>,
    on_paint: Option<Function>,
) -> Result<Option<PaintHook>, SurfaceError> {
    on_paint
        .map(|callback| PaintHook::new(context.lua, callback, context.paint_entry.clone()))
        .transpose()
        .map_err(|error| spawn_error("luau-load", &error))
}

#[cfg(feature = "scenario-luau")]
fn check_load_fault(
    scenario_extension: Option<&LuauScenarioExtension>,
) -> Result<(), SurfaceError> {
    let Some(extension) = scenario_extension else {
        return Ok(());
    };
    if let Some(fault) = extension.dock().fault() {
        return Err(SurfaceError::Spawn(format!(
            "luau-extension: {}",
            fault.detail
        )));
    }
    Ok(())
}

fn load_outcome(loaded: EntryOutcome<Value>, load_thread: &Thread) -> Result<Value, SurfaceError> {
    match loaded {
        EntryOutcome::Returned(value) if load_thread.status() == ThreadStatus::Finished => {
            Ok(value)
        }
        EntryOutcome::Returned(_) | EntryOutcome::Yielded => Err(SurfaceError::Spawn(
            "luau-load: the top-level load entry yielded".to_owned(),
        )),
        EntryOutcome::UserError(message) => {
            Err(SurfaceError::Spawn(format!("luau-load: {message}")))
        }
        EntryOutcome::SelfStop | EntryOutcome::InternalAfterSelfStop => Err(SurfaceError::Spawn(
            "luau-load: api.stop is not available while loading".to_owned(),
        )),
        EntryOutcome::Trip(failure) => Err(surface_error(failure)),
    }
}

fn build_run(
    vm: ActiveVm,
    state: Arc<RunState>,
    generation: u64,
    #[cfg(feature = "scenario-luau")] scenario_extension: Option<LuauScenarioExtension>,
) -> Box<dyn SurfaceRun> {
    Box::new(LuauSurfaceRun {
        vm: Some(vm),
        state,
        generation: std::sync::atomic::AtomicU64::new(generation),
        last_snapshot_facts: None,
        paint: None,
        #[cfg(feature = "scenario-luau")]
        scenario_extension,
    })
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
