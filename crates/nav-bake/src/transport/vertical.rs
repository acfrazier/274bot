//! Ladder, stair and trapdoor producers (m8aq `resolvePlacements` port).
use super::rs2_syntax::{parse_body, Expr, Stmt};
use super::*;

#[path = "vertical_377.rs"]
mod revision_377;
pub(super) use revision_377::supplemental_edges_377;

mod climb;
mod ladders;
mod model;
mod resolve;
mod script;
mod trapdoors;

use climb::*;
use model::*;
use resolve::*;
use script::*;

pub(super) use ladders::{ladder_stair_edges, scripted_climb_edges};
pub(super) use trapdoors::trapdoor_edges;
