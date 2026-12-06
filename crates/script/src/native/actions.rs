use super::ledger::{
    BankDepositTrace, HostAction, HostActionDetail, HostCustody, HostEffect, PendingPick,
    PickChannel, PickReceipt,
};
use super::owner::Owner;
use super::*;
use crate::native_bank::{
    BankPickReceipt, BankPickRequest, ServicePickReceipt, ServicePickRequest,
};
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};

/// Add the stage's declared crossings to this step's. A non-empty set is the
/// script's request to cross danger zones on this walk. The host decides
/// permission (global override or this request) and keeps the survival check.
/// The food guard is armed for the whole walk.
fn apply_stage_cross(request: &mut WalkRequest, stage: Option<&[Arc<str>]>) {
    if let Some(stage) = stage {
        let duplicates = request
            .cross
            .iter()
            .enumerate()
            .filter(|(index, zone)| request.cross[..*index].contains(zone))
            .count();
        let missing = stage
            .iter()
            .filter(|zone| !request.cross.contains(zone))
            .count();
        if missing != 0 || duplicates != 0 {
            let mut cross = Vec::with_capacity(request.cross.len() - duplicates + missing);
            for zone in request.cross.iter().chain(stage) {
                if !cross.contains(zone) {
                    cross.push(Arc::clone(zone));
                }
            }
            request.cross = cross.into_boxed_slice();
        }
    }
    if !request.cross.is_empty() && !request.cure_guard {
        request.food_guard = true;
        request.allow.food = true;
    }
}

mod quiet;
mod emit;
mod picks;
mod walks;
mod interactions;
mod holds;
mod batch;
use batch::*;
