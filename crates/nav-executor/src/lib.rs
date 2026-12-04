//! Pollable route execution over the planner's navigation data.
#![cfg_attr(not(test), deny(clippy::disallowed_macros))]

mod traveller;

pub use traveller::{
    BlockedWhy, CrossingPass, DoorCrossing, DoorCrossings, HopFailure, LegPhase, LocId,
    NpcHopBlockReason, RefusalMatch, TickCount, TransportRefusal, TravelEvent, TravelLegCallback,
    TravelOptions, TravelOutcome, TravelWaitReason, Traveller, WebCutFailure,
};
