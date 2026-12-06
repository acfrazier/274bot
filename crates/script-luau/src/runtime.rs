mod card;
mod constants;
mod dispatch;
mod execute;
mod factory;
mod failure;
mod format;
#[cfg(feature = "scenario-luau")]
mod scenario;
mod state;
mod state_client;
mod support;
mod surface;
mod surface_entries;
mod surface_run;
#[cfg(feature = "test-hooks")]
mod test_hooks;
mod vm;

use mlua::chunk::Compiler;
use mlua::{Function, Lua};
use script::surface::SurfaceError;

use self::constants::{DISABLED_BUILTINS, NO_FAST_CALL_LIBRARIES};
use crate::prelude::PRELUDE;
#[cfg(feature = "scenario-luau")]
use crate::prelude::SCENARIO_PRELUDE;

pub use card::LuauStartCard;
pub use factory::LuauSurfaceFactory;
pub(crate) use state::RunState;
pub use surface::LuauSurfaceRun;

pub(super) fn load_prelude(lua: &Lua) -> mlua::Result<Function> {
    lua.load(PRELUDE).eval()
}

#[cfg(feature = "scenario-luau")]
pub(super) fn load_scenario_prelude(lua: &Lua) -> mlua::Result<Function> {
    lua.load(SCENARIO_PRELUDE).eval()
}

pub(super) fn compile_bytecode(card_source: &[u8]) -> Result<Vec<u8>, SurfaceError> {
    let compiler = Compiler::new()
        .set_mutable_globals(
            ["pcall", "xpcall"]
                .iter()
                .chain(NO_FAST_CALL_LIBRARIES)
                .copied(),
        )
        .set_disabled_builtins(DISABLED_BUILTINS.iter().copied());
    compiler
        .compile(card_source)
        .map_err(|error| vm::spawn_error("luau-compile", &error))
}
