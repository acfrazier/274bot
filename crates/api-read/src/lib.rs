//! Read-only host-data facade over `api`.
//!
//! Re-exports snapshots, static game-data catalogs, queries, and cooperative
//! work primitives without re-exporting `api::interact`, `api::settle`,
//! `api::prot`, or `api::test_support`. No live action or packet-sending
//! capability is reachable through this crate (read-only catalog getters such
//! as `SelectedGameData::server_ordered_catalog()` carry data facts only).
#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::disallowed_macros))]
#![warn(missing_docs)]

pub use api::{
    bank_memory, combination_lock, contains_ignore_ascii_case, cook_locations, crossing_dialogue,
    game_data, gather_methods, hostlog, identity, line_of_sight, named_banks, obj_names,
    prereq_knowledge, prereq_steps, query, quest_facts, quest_progress, selected, service_pick,
    shop_facts, snapshot, work, ItemDefView, LocDefView, LocDefs, LocalTile, ObjNames, WorldTile,
};
