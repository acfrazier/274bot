//! Named Rust predicate registry and evaluators for Section 7.6 inventory rows
//! and the non-registry `duel_round_trip` helper.
//!
//! Each callable predicate is addressed by exact `&str` name with structured
//! parameters (no caller closures). Lookup and dispatch fail closed on unknown
//! names, non-callable terminal summaries, arming steps used as gates, missing
//! table authority, or invalid parameters.

mod bind;
mod gate;
mod params;
mod quest_seed;
mod registry;
mod witness;

pub use gate::*;
pub use params::*;
pub use quest_seed::*;
pub use registry::*;
