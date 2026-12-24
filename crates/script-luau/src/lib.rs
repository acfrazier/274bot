//! The Luau script surface (ADR 0016, Decision item 1).
//!
//! A surface crate binds `script`, the native core, to one script runtime and
//! holds no machine. This crate is the wiring of that surface. It has no VM,
//! no thread and no process-wide state: a VM exists only inside a run, and a
//! run exists only after the spawn of an admitted Start of a Luau card.
//! `tests/startup_state.rs` keeps it so.
#![deny(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::disallowed_macros))]

mod bindings;
mod canvas;
pub mod l2;
pub mod manifest;
mod prelude;
mod runtime;
#[cfg(feature = "scenario-luau")]
mod scenario;
#[expect(
    unsafe_code,
    reason = "the Luau single-step FFI is isolated in this module"
)]
mod single_step;
pub mod verify;

pub use bindings::{api_members, ApiMember, Kind};
pub use manifest::{read_manifest, LuauManifest, ManifestError, ManifestReason};
#[cfg(feature = "scenario-luau")]
pub use manifest::{
    read_scenario_header, scenario_source, ScenarioBody, ScenarioHeaderError,
    ScenarioHeaderErrorKind, ScenarioSource,
};
pub use runtime::{LuauStartCard, LuauSurfaceFactory, LuauSurfaceRun};
#[cfg(feature = "scenario-luau")]
pub use scenario::{ExtensionRegistry, ExtensionRegistryError, LuauScenarioExtension};

const _: fn() = || {
    fn assert_send<T: Send>() {}
    assert_send::<mlua::Lua>();
};
