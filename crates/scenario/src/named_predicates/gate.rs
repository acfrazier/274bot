//! Binding, admission and evaluation dispatch of named predicate gates and
//! arming steps.

use super::bind::{bind_kind, enforce_gate_kind};
use super::params::{
    BankExactParams, ClueDuelStatusSettledParams, ClueFleetWitnessHandle, CompanionsPreparedParams,
    DuelRoundTripHandle, GnomeRadiusWitnessHandle, KqFleetWitnessHandle, NamedPredicateParams,
    PredicateContext, PredicateVerdict, QuestSeedExactParams, QuesterStartExactParams,
    RevisionLandingIdleParams, StandingBankClosedParams, WorldSpeedChangedParams,
};
use super::quest_seed::{
    eval_bank_closed, eval_bank_exact, eval_companions_prepared, eval_quest_seed_exact,
    eval_quester_start_exact, eval_revision_landing_idle, eval_standing_bank_closed,
    eval_world_speed_changed,
};
use super::registry::{
    lookup, NamedPredicateDescriptor, NamedPredicateError, NamedPredicateKind, PredicateAuthority,
};
use super::witness::{
    eval_clue_duel_handshake, eval_clue_duel_identities, eval_clue_duel_reward_banked,
    eval_clue_duel_status_settled, eval_clue_duel_trail, eval_duel_round_trip,
    eval_gnome_radius_respected, eval_kq_finish_ready, eval_kq_first_combat, eval_kq_first_descent,
    eval_kq_first_kill_banked, eval_kq_identities, eval_kq_safe_complete, eval_kq_second_descent,
};
use std::borrow::Cow;

#[derive(Debug, Clone)]
pub(super) enum BoundGateKind {
    CompanionsPrepared(CompanionsPreparedParams),
    QuesterStartExact(QuesterStartExactParams),
    ClueDuelIdentities(ClueFleetWitnessHandle),
    ClueDuelHandshake(ClueFleetWitnessHandle),
    ClueDuelTrail(ClueFleetWitnessHandle),
    ClueDuelRewardBanked(ClueFleetWitnessHandle),
    BankClosed,
    ClueDuelStatusSettled(ClueDuelStatusSettledParams),
    KqIdentities(KqFleetWitnessHandle),
    KqFirstDescent(KqFleetWitnessHandle),
    KqFirstCombat(KqFleetWitnessHandle),
    KqFirstKillBanked(KqFleetWitnessHandle),
    KqSecondDescent(KqFleetWitnessHandle),
    KqSafeComplete(KqFleetWitnessHandle),
    KqFinishReady(KqFleetWitnessHandle),
    GnomeRadiusRespected(GnomeRadiusWitnessHandle),
    QuestSeedExact(QuestSeedExactParams),
    StandingBankClosed(StandingBankClosedParams),
    BankExact(BankExactParams),
    WorldSpeedChanged(WorldSpeedChangedParams),
    RevisionLandingIdle(RevisionLandingIdleParams),
    DuelRoundTrip(DuelRoundTripHandle),
}

/// A validated, bound callable named predicate gate.
#[derive(Debug, Clone)]
pub struct NamedPredicateGate {
    descriptor: NamedPredicateDescriptor,
    evidence: Cow<'static, str>,
    kind: BoundGateKind,
}

impl NamedPredicateGate {
    /// Resolve `name`, enforce authority and kind rules, and validate `params`.
    pub fn bind(
        name: &str,
        params: NamedPredicateParams,
        authority: PredicateAuthority,
    ) -> Result<Self, NamedPredicateError> {
        let descriptor = lookup(name)?;
        enforce_gate_kind(&descriptor, authority)?;
        let (evidence, kind) = bind_kind(&descriptor, &params)?;
        Ok(Self {
            descriptor,
            evidence,
            kind,
        })
    }

    pub fn descriptor(&self) -> NamedPredicateDescriptor {
        self.descriptor
    }

    pub fn name(&self) -> &'static str {
        self.descriptor.name
    }

    pub fn evidence(&self) -> &str {
        self.evidence.as_ref()
    }

    /// Evaluate the bound gate against `ctx`, returning `Pass` or a descriptive `Fail`.
    pub fn evaluate(&self, ctx: PredicateContext<'_>) -> PredicateVerdict {
        eval_clue_gate(&self.kind, ctx)
            .or_else(|| eval_witness_gate(&self.kind, ctx))
            .or_else(|| eval_validated_gate(&self.kind, ctx))
            .unwrap_or_else(|| eval_plain_gate(&self.kind, ctx))
    }

    /// Convenience boolean wrapper over [`Self::evaluate`].
    pub fn check(&self, ctx: PredicateContext<'_>) -> bool {
        self.evaluate(ctx).is_pass()
    }
}

/// Evaluate the Clue duel gates, when `kind` is one of them.
fn eval_clue_gate(kind: &BoundGateKind, ctx: PredicateContext<'_>) -> Option<PredicateVerdict> {
    match kind {
        BoundGateKind::ClueDuelIdentities(w) => Some(eval_clue_duel_identities(w, ctx)),
        BoundGateKind::ClueDuelHandshake(w) => Some(eval_clue_duel_handshake(w, ctx)),
        BoundGateKind::ClueDuelTrail(w) => Some(eval_clue_duel_trail(w, ctx)),
        BoundGateKind::ClueDuelRewardBanked(w) => Some(eval_clue_duel_reward_banked(w, ctx)),
        BoundGateKind::ClueDuelStatusSettled(p) => Some(eval_clue_duel_status_settled(p, ctx)),
        _ => None,
    }
}

/// Evaluate the KQ fleet and gnome radius witness gates, when `kind` is one.
fn eval_witness_gate(kind: &BoundGateKind, ctx: PredicateContext<'_>) -> Option<PredicateVerdict> {
    match kind {
        BoundGateKind::KqIdentities(w) => Some(eval_kq_identities(w, ctx)),
        BoundGateKind::KqFirstDescent(w) => Some(eval_kq_first_descent(w, ctx)),
        BoundGateKind::KqFirstCombat(w) => Some(eval_kq_first_combat(w, ctx)),
        BoundGateKind::KqFirstKillBanked(w) => Some(eval_kq_first_kill_banked(w, ctx)),
        BoundGateKind::KqSecondDescent(w) => Some(eval_kq_second_descent(w, ctx)),
        BoundGateKind::KqSafeComplete(w) => Some(eval_kq_safe_complete(w, ctx)),
        BoundGateKind::KqFinishReady(w) => Some(eval_kq_finish_ready(w, ctx)),
        BoundGateKind::GnomeRadiusRespected(w) => Some(eval_gnome_radius_respected(w, ctx)),
        _ => None,
    }
}

/// Evaluate the snapshot-validated gates, when `kind` is one of them.
fn eval_validated_gate(
    kind: &BoundGateKind,
    ctx: PredicateContext<'_>,
) -> Option<PredicateVerdict> {
    match kind {
        BoundGateKind::CompanionsPrepared(p) => Some(eval_companions_prepared(p)),
        BoundGateKind::QuesterStartExact(p) => Some(eval_quester_start_exact(p, ctx.snapshot)),
        BoundGateKind::QuestSeedExact(p) => Some(eval_quest_seed_exact(ctx.snapshot, p)),
        BoundGateKind::StandingBankClosed(p) => Some(eval_standing_bank_closed(ctx.snapshot, p)),
        BoundGateKind::BankExact(p) => Some(eval_bank_exact(ctx.snapshot, p)),
        BoundGateKind::WorldSpeedChanged(p) => Some(eval_world_speed_changed(ctx.snapshot, p)),
        BoundGateKind::RevisionLandingIdle(p) => Some(eval_revision_landing_idle(ctx, p)),
        _ => None,
    }
}

/// Evaluate the gates that need no validation dispatch: bank closed and duel round trip.
fn eval_plain_gate(kind: &BoundGateKind, ctx: PredicateContext<'_>) -> PredicateVerdict {
    match kind {
        BoundGateKind::BankClosed => eval_bank_closed(ctx.snapshot),
        BoundGateKind::DuelRoundTrip(w) => eval_duel_round_trip(w, ctx),
        _ => unreachable!("eval_plain_gate covers the two remaining gate kinds"),
    }
}

/// Bind and evaluate a callable named predicate gate in one call.
pub fn evaluate_by_name(
    name: &str,
    params: NamedPredicateParams,
    authority: PredicateAuthority,
    ctx: PredicateContext<'_>,
) -> Result<PredicateVerdict, NamedPredicateError> {
    let gate = NamedPredicateGate::bind(name, params, authority)?;
    Ok(gate.evaluate(ctx))
}

#[derive(Debug, Clone)]
enum BoundArmingKind {
    KqArmed(KqFleetWitnessHandle),
}

/// A validated, bound named arming step (row 11: `kq_armed`).
#[derive(Debug, Clone)]
pub struct NamedArmingStep {
    descriptor: NamedPredicateDescriptor,
    kind: BoundArmingKind,
}

impl NamedArmingStep {
    /// Resolve `name` as an arming step, failing closed on gates, summaries, or unknown names.
    pub fn bind(name: &str, params: NamedPredicateParams) -> Result<Self, NamedPredicateError> {
        let descriptor = lookup(name)?;
        match descriptor.kind {
            NamedPredicateKind::TerminalSummary => {
                return Err(NamedPredicateError::NonCallableSummary {
                    name: descriptor.name,
                    inventory_row: descriptor.inventory_row.unwrap_or(0),
                });
            }
            NamedPredicateKind::ArmingStep => {}
            other => {
                return Err(NamedPredicateError::NotAnArmingStep {
                    name: descriptor.name,
                    kind: other,
                });
            }
        }
        let kind = match (descriptor.name, params) {
            ("kq_armed", NamedPredicateParams::KqWitness(w)) => BoundArmingKind::KqArmed(w),
            (_, wrong) => {
                return Err(NamedPredicateError::InvalidParams {
                    name: descriptor.name,
                    reason: format!(
                        "mismatched parameter variant {}",
                        param_variant_name(&wrong)
                    ),
                });
            }
        };
        Ok(Self { descriptor, kind })
    }

    pub fn descriptor(&self) -> NamedPredicateDescriptor {
        self.descriptor
    }

    pub fn name(&self) -> &'static str {
        self.descriptor.name
    }

    /// Execute the arming transition.
    pub fn arm(&self) {
        match &self.kind {
            BoundArmingKind::KqArmed(witness) => witness.start(),
        }
    }
}

/// Bind and execute a named arming step in one call.
pub fn execute_arming_by_name(
    name: &str,
    params: NamedPredicateParams,
) -> Result<(), NamedPredicateError> {
    let step = NamedArmingStep::bind(name, params)?;
    step.arm();
    Ok(())
}

pub(super) fn param_variant_name(params: &NamedPredicateParams) -> &'static str {
    param_variant_name_head(params).unwrap_or_else(|| param_variant_name_tail(params))
}

/// The first seven parameter variants' names, when `params` is one of them.
fn param_variant_name_head(params: &NamedPredicateParams) -> Option<&'static str> {
    match params {
        NamedPredicateParams::None => Some("None"),
        NamedPredicateParams::CompanionsPrepared(_) => Some("CompanionsPrepared"),
        NamedPredicateParams::QuesterStartExact(_) => Some("QuesterStartExact"),
        NamedPredicateParams::ClueWitness(_) => Some("ClueWitness"),
        NamedPredicateParams::ClueDuelStatusSettled(_) => Some("ClueDuelStatusSettled"),
        NamedPredicateParams::KqWitness(_) => Some("KqWitness"),
        NamedPredicateParams::GnomeRadius(_) => Some("GnomeRadius"),
        _ => None,
    }
}

/// The remaining parameter variants' names.
fn param_variant_name_tail(params: &NamedPredicateParams) -> &'static str {
    match params {
        NamedPredicateParams::QuestSeedExact(_) => "QuestSeedExact",
        NamedPredicateParams::StandingBankClosed(_) => "StandingBankClosed",
        NamedPredicateParams::BankExact(_) => "BankExact",
        NamedPredicateParams::WorldSpeedChanged(_) => "WorldSpeedChanged",
        NamedPredicateParams::RevisionLandingIdle(_) => "RevisionLandingIdle",
        NamedPredicateParams::DuelRoundTrip(_) => "DuelRoundTrip",
        // `param_variant_name_head` already names the first seven variants.
        NamedPredicateParams::None
        | NamedPredicateParams::CompanionsPrepared(_)
        | NamedPredicateParams::QuesterStartExact(_)
        | NamedPredicateParams::ClueWitness(_)
        | NamedPredicateParams::ClueDuelStatusSettled(_)
        | NamedPredicateParams::KqWitness(_)
        | NamedPredicateParams::GnomeRadius(_) => {
            unreachable!("param_variant_name_head names the first seven variants")
        }
    }
}
