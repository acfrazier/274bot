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
pub(crate) use banks::derive_banks_parsed;
pub use config_parse::{
    parse_door_config, parse_door_config_377, parse_door_config_ids, parse_door_open_ids,
    parse_passable_locs,
};
pub(crate) use encode::encode_with_atlas_and_compact;
pub use encode::{encode, encode_grid, encode_with_atlas, SidecarSections};
pub use mapsquare::{merge_squares, parse_mapsquare_jm2, Mapsquare};
pub use multiway::{produce_multiway_keys, produce_multiway_keys_from_path, MultiwayError};
pub use sidecars::{encode_canlight_sidecar, encode_flags_sidecar, encode_reach_sidecar};

pub(crate) use crate::mapsquare_snapshot::ParsedMapSquare;
pub(crate) use mapsquare::{
    mapsquare_coords, parse_loc_fields, parse_map_line, parse_npc_row, section, LocOnSquare, SQUARE,
};
