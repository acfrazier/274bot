//! Static map-service producer and generation inputs for nav baking.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use bank::{bind_params, resolve_loc_name, substitute};
use config::{pack_ids, NamedConfig};
use hunter::{index_script_blocks, push_hunter_proc_blocks};
use scripts::{ScriptBlock, ScriptBlockIndex, ScriptTree};

mod bank;
mod config;
mod hunter;
mod maps;
mod parse;
mod pois;
mod produce;
mod scripts;
mod strategy;

#[path = "hunter_loc_collision.rs"]
mod hunter_loc_collision;

pub(crate) use produce::produce_navpois_parsed;
pub use produce::{produce_navpois, ProduceRequest, ProducedPois};

pub(crate) use hunter::{collect_hunter_inputs_parsed, HunterBakeInputs, OpenableDoor};
pub(crate) use strategy::StepStrategy;
