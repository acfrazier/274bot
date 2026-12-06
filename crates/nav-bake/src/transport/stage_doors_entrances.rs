//! Loc entrances whose content performs a deterministic sequence of door
//! crossings and teleports. Every live-NPC lookup is universally quantified;
//! a possible refusal or different landing rejects that state alternative.
use super::*;

#[path = "stage_doors_entrances/edges.rs"]
mod edges;
#[path = "stage_doors_entrances/motion.rs"]
mod motion;
#[path = "stage_doors_entrances/reads.rs"]
mod reads;
#[path = "stage_doors_entrances/scenery.rs"]
mod scenery;
#[path = "stage_doors_entrances/stages.rs"]
mod stages;
#[path = "stage_doors_entrances/trajectory.rs"]
mod trajectory;

pub(super) use edges::edges;
pub(super) use motion::Inputs;
pub(super) use reads::preserves_completion;
pub(super) use scenery::scenery_tail;

// Bound the full item, NPC, quest-completion, and quest-stage product.
const MAX_ALTERNATIVES: usize = 65_536;
const MAX_READ_BLOCKS: usize = 64;
