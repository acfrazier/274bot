//! Shared world bake: local content inputs produce the whole-world collision,
//! transport graph, bank table, packed navigation data, and `.navflags`.
//! The offline `nav-pack` CLI and local-data builder use [`bake_world`] so
//! derivation remains in one place. Product builds only stage its payloads.

#[path = "loc_defs_377.rs"]
mod loc_defs_377;

#[path = "hunter_doors.rs"]
mod hunter_doors;

mod doors;
mod hunter_reach;
mod inputs;
mod stationary_melee;
mod stationary_ranged;
mod world;
mod zone_table;

/// Door loc configs under `content/scripts/doors/configs`.
pub const DOOR_CONFIGS: [&str; 3] = ["doors.loc", "doubledoors.loc", "opened_doors.loc"];

pub use inputs::{
    config_jag_for, content_inputs, BakeRequest, BakeSummary, BakedNav, ContentInputs,
};
pub use world::{bake_world, squares_baked};
