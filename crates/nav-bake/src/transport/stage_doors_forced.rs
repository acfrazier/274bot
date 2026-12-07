//! Deterministic loc motion: requirement-gated, or ungated when the forced
//! walk crosses a barrier the router cannot. The statement parser and gate
//! interpreter are shared with stage doors; no loc-name geometry table exists.
use super::*;
use api_read::query::loc_approach::LocApproach;

#[path = "stage_doors_entrances.rs"]
mod entrances;
#[path = "stage_doors_obstacles.rs"]
pub(super) mod obstacles;

#[path = "stage_doors_forced/dialogue.rs"]
mod dialogue;
#[path = "stage_doors_forced/edges.rs"]
mod edges;
#[path = "stage_doors_forced/facts.rs"]
mod facts;
#[path = "stage_doors_forced/gates.rs"]
mod gates;
#[path = "stage_doors_forced/motion.rs"]
mod motion;
#[path = "stage_doors_forced/motion_commands.rs"]
mod motion_commands;
#[path = "stage_doors_forced/motion_values.rs"]
mod motion_values;
#[path = "stage_doors_forced/movement.rs"]
mod movement;
#[path = "stage_doors_forced/tools.rs"]
mod tools;

pub(super) use edges::forced_move_edges;
pub(super) use edges::reachable_calls;
pub(super) use edges::EntranceArgs;
pub(super) use edges::EntranceInputs;
pub(super) use facts::Facts;
pub(super) use facts::LocFacts;
pub(super) use gates::End;
pub(super) use motion::Motion;
pub(super) use movement::proc_block;
pub(super) use tools::Tool;
