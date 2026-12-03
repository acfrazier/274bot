mod banks;
mod config_parse;
mod edges;
mod encode;
mod mapsquare;
mod multiway;
mod sidecars;
mod state;
mod zones;

pub use banks::derive_banks;
pub use config_parse::{
    parse_door_config, parse_door_config_377, parse_door_config_ids, parse_door_open_ids,
    parse_passable_locs,
};
pub use encode::{encode, encode_grid, encode_with_atlas, SidecarSections};
pub use mapsquare::{merge_squares, parse_mapsquare_jm2, Mapsquare};
pub use multiway::{produce_multiway_keys, produce_multiway_keys_from_path, MultiwayError};
pub use sidecars::{encode_canlight_sidecar, encode_flags_sidecar, encode_reach_sidecar};

#[cfg(test)]
pub(crate) use mapsquare::parse_mapsquare_text;
pub(crate) use mapsquare::{
    mapsquare_coords, parse_loc_fields, parse_map_line, parse_npc_row, section, SQUARE,
};

#[cfg(test)]
#[path = "pack_tests.rs"]
mod tests;
