mod clue;
mod companion;
mod crafting;
mod duel;
mod kq_scenario;
mod kq_witness;
mod snapshot;
mod trade;
mod travel;

use super::production::*;
use crate::*;
use std::sync::{Arc, Mutex};

pub(super) use travel::{follow_step, nav_kit_steps, tele_step};

/// The companions-prepared barrier type shared by the pair scenarios and
/// the named-predicate gate that waits on it.
type PairPrepBarrier = crate::named_predicates::CompanionPrepBarrier;

// The pair module's public surface.
pub(crate) use clue::{clue_duel_3554_scenario, ClueFleetWitness};
pub(crate) use crafting::{
    flax_runner_scenario, mule_crafter_air_scenario, nature_crafter_air_scenario,
};
pub use duel::duel_arena_completed_duel_step;
pub(crate) use duel::{duel_arena_scenario, DuelRoundTrip};
pub(crate) use kq_scenario::jive_kq_four_scenario;
pub(crate) use kq_witness::KqFleetWitness;
pub(crate) use trade::script_trade_scenario;
