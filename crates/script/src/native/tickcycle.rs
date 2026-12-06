//! Allocation-free state machine for one observed tick-timed gather cycle.

use std::num::NonZeroU64;

use api::interact::server_ordered::ServerOrderedDispatch;

const VERDICT_WINDOW: u8 = 12;
const VERDICT_MASK: u32 = (1 << (VERDICT_WINDOW * 2)) - 1;
const EVIDENCE_RETENTION: i8 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shape {
    Continuing,
    Ending,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RollSignal {
    Always,
    Never,
    Sometimes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AnimClass {
    Fletching,
    Skill,
    Roll,
    Cast,
    Null,
    Other,
}

mod policy;
pub use policy::*;
mod spec;
pub(crate) use spec::*;
mod evidence;
pub(crate) use evidence::*;
mod cycle;
pub(crate) use cycle::*;
mod armed;
mod drive;
mod phases;
mod receipts;
