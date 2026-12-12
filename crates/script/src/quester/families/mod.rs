//! Step families and predicate plans.

pub mod cast;
pub mod combat;
pub mod dialogue;
pub mod gather;
pub(in crate::quester) mod gather_tool;
mod herd;
pub mod item_arg;
mod npc_area;
pub mod partner;
pub mod progress_predicates;
pub mod prompt;
pub mod reach;
pub mod s2;
mod seek;
pub mod setting;
pub mod thieve;
pub mod timed_ground;

mod acquire;
mod acquire_run;
mod approach;
mod common;
mod dialogue_plan;
mod interact;
mod interact_poll;
mod interact_run;
mod observe;
mod predicate_chat;
mod predicate_player;
mod predicate_scene;
mod predicates;
mod registry;
mod talk;
mod use_on;
mod use_on_run;
mod use_on_step;
mod use_on_target;
mod wait;
mod walk;

pub(crate) use approach::{begin_approach_walk, settle_approach_walk, ApproachRecovery};
pub(crate) use interact_run::InteractRun;
pub(crate) use s2::begin_survival_loadout;
pub(crate) use use_on::UseOnAction;

pub use acquire::{AcquirePlan, CompiledAcquireStep, DEFAULT_ACQUIRE_MAX_RESTARTS};
pub use predicates::compile_predicate;
pub use registry::{handlers, predicate_handlers};
pub use talk::TalkReceipt;

pub(super) use common::{manual_movement_message, validate_tile, MANUAL_MOVEMENT_MESSAGE};

use approach::{loc_needs_approach, settle_walk, walk_attempt, walk_failure};
use common::{anchor_tile, offered, resolve_npc, resolve_obj, truth, AnchorArg, NoArgs};
use dialogue_plan::{
    compile_dialogue, compile_dialogue_options, DialogueDocument, DialogueOptionsDocument,
    LineRuleDocument,
};
use observe::inventory_count;
use use_on::{resolve_use_on_target, ResolvedUseOnTarget, UseOnPlan, UseOnTarget};
