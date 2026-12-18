//! The script vocabulary the front ends name (T3.3): the run state, where
//! a card came from and how it runs, the loader shape and failure stage, a
//! compiled card's id, a picker choice and a card's setting definition.
//! The `script` crate's types stay behind these; conversions are
//! crate-private.

mod cards;
#[cfg(any(feature = "js", feature = "luau"))]
mod load_failure;
mod schema;
mod setting;
mod states;
mod status;

#[cfg(feature = "js")]
pub use cards::LoadedCard;
pub use cards::{CompiledCardId, ScriptChoice};
#[cfg(any(feature = "js", feature = "luau"))]
pub use load_failure::LoadFailureView;
pub use schema::{OwnedSchema, SchemaRef};
pub use setting::{format_setting_value, OptionsSource, ParamType, SettingView};
#[cfg(feature = "js")]
pub use states::LoadShape;
#[cfg(any(feature = "js", feature = "luau"))]
pub use states::LoadStage;
pub use states::{source_badge, CardRuntime, CardSource, ScriptRunState};
pub use status::StatusView;
