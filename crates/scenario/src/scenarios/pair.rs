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

pub(super) struct WitnessGateSpec {
    pub gate_name: &'static str,
    pub step_name: &'static str,
    pub evidence: &'static str,
    pub budget_ticks: u32,
    pub expect_msg: &'static str,
}

pub(super) fn witness_await_step(
    params: crate::named_predicates::NamedPredicateParams,
    spec: WitnessGateSpec,
    summary: Option<Box<dyn Fn() -> String + Send + Sync>>,
) -> Step {
    let gate = crate::named_predicates::NamedPredicateGate::bind(
        spec.gate_name,
        params,
        crate::named_predicates::PredicateAuthority::Table,
    )
    .expect(spec.expect_msg);
    Step {
        name: spec.step_name,
        kind: StepKind::Await {
            evidence: spec.evidence,
            ready: Box::new(move |snap| {
                gate.check(crate::named_predicates::PredicateContext::snapshot_only(
                    snap,
                ))
            }),
            summary,
        },
        wait: Wait {
            arm: Proof::Stat { id: 16, min: 0 },
            budget_ticks: spec.budget_ticks,
        },
    }
}

pub(crate) use clue::{clue_duel_3554_scenario, ClueFleetWitness};
pub(crate) use crafting::{
    flax_runner_scenario, mule_crafter_air_scenario, nature_crafter_air_scenario,
};
pub use duel::duel_arena_completed_duel_step;
pub(crate) use duel::{duel_arena_scenario, DuelRoundTrip};
pub(crate) use kq_scenario::jive_kq_four_scenario;
pub(crate) use kq_witness::KqFleetWitness;
pub(crate) use trade::script_trade_scenario;
