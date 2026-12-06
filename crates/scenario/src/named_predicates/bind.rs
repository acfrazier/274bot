//! Binding and admission of named predicate gates: authority enforcement and
//! per-family parameter validation.

use super::gate::{param_variant_name, BoundGateKind};
use super::params::{
    BankExactParams, NamedPredicateParams, QuestSeedExactParams, QuesterStartExactParams,
    RevisionLandingIdleParams, WorldSpeedChangedParams,
};
use super::quest_seed::validate_quest_seed_params;
use super::registry::{
    NamedPredicateDescriptor, NamedPredicateError, NamedPredicateKind, PredicateAuthority,
    MAX_WORLD_SPEED_MS, MIN_WORLD_SPEED_MS,
};
use std::borrow::Cow;

/// Enforce the authority rules that apply to every gate descriptor kind.
pub(super) fn enforce_gate_kind(
    descriptor: &NamedPredicateDescriptor,
    authority: PredicateAuthority,
) -> Result<(), NamedPredicateError> {
    match descriptor.kind {
        NamedPredicateKind::TerminalSummary => {
            return Err(NamedPredicateError::NonCallableSummary {
                name: descriptor.name,
                inventory_row: descriptor.inventory_row.unwrap_or(0),
            });
        }
        NamedPredicateKind::ArmingStep => {
            return Err(NamedPredicateError::ArmingStepNotAGate {
                name: descriptor.name,
            });
        }
        NamedPredicateKind::TableOnlyGate if authority != PredicateAuthority::Table => {
            return Err(NamedPredicateError::TableOnlyAuthorityRequired {
                name: descriptor.name,
            });
        }
        NamedPredicateKind::Gate
        | NamedPredicateKind::ProofAlias
        | NamedPredicateKind::TableOnlyGate => {}
    }
    Ok(())
}

/// Bind a gate kind from a descriptor name and parameter variant, family by family.
pub(super) fn bind_kind(
    descriptor: &NamedPredicateDescriptor,
    params: &NamedPredicateParams,
) -> Result<(Cow<'static, str>, BoundGateKind), NamedPredicateError> {
    if descriptor.name == "companions_prepared" {
        return bind_companions_prepared(descriptor, params);
    }
    let evidence: &'static str = match descriptor.default_evidence {
        Some(e) => e,
        // Every gate descriptor except `companions_prepared` carries its
        // canonical evidence string in the registry.
        None => {
            unreachable!("gate descriptors other than companions_prepared carry default_evidence")
        }
    };
    bind_clue_gate(descriptor, params, evidence)
        .or_else(|| bind_kq_gate(descriptor, params, evidence))
        .or_else(|| bind_gnome_gate(descriptor, params, evidence))
        .or_else(|| bind_validated_gate(descriptor, params, evidence))
        .or_else(|| bind_plain_gate(descriptor, params, evidence))
        .unwrap_or_else(|| {
            Err(invalid_params(
                descriptor,
                format!(
                    "mismatched parameter variant {}",
                    param_variant_name(params)
                ),
            ))
        })
}

/// Bind `companions_prepared`, whose evidence label is supplied per call.
fn bind_companions_prepared(
    descriptor: &NamedPredicateDescriptor,
    params: &NamedPredicateParams,
) -> Result<(Cow<'static, str>, BoundGateKind), NamedPredicateError> {
    match params {
        NamedPredicateParams::CompanionsPrepared(p) => {
            if p.evidence.trim().is_empty() {
                return Err(invalid_params(
                    descriptor,
                    "evidence label must be non-empty".into(),
                ));
            }
            Ok((
                p.evidence.clone(),
                BoundGateKind::CompanionsPrepared(p.clone()),
            ))
        }
        _ => Err(invalid_params(
            descriptor,
            format!(
                "mismatched parameter variant {}",
                param_variant_name(params)
            ),
        )),
    }
}

/// The Clue duel gate family.
fn bind_clue_gate(
    descriptor: &NamedPredicateDescriptor,
    params: &NamedPredicateParams,
    evidence: &'static str,
) -> Option<Result<(Cow<'static, str>, BoundGateKind), NamedPredicateError>> {
    match (descriptor.name, params) {
        ("clue_duel_identities", NamedPredicateParams::ClueWitness(w)) => Some(Ok((
            Cow::Borrowed(evidence),
            BoundGateKind::ClueDuelIdentities(w.clone()),
        ))),
        ("clue_duel_handshake", NamedPredicateParams::ClueWitness(w)) => Some(Ok((
            Cow::Borrowed(evidence),
            BoundGateKind::ClueDuelHandshake(w.clone()),
        ))),
        ("clue_duel_trail", NamedPredicateParams::ClueWitness(w)) => Some(Ok((
            Cow::Borrowed(evidence),
            BoundGateKind::ClueDuelTrail(w.clone()),
        ))),
        ("clue_duel_reward_banked", NamedPredicateParams::ClueWitness(w)) => Some(Ok((
            Cow::Borrowed(evidence),
            BoundGateKind::ClueDuelRewardBanked(w.clone()),
        ))),
        ("clue_duel_status_settled", NamedPredicateParams::ClueDuelStatusSettled(p)) => {
            if p.ticks == 0 {
                return Some(Err(invalid_params(
                    descriptor,
                    "ticks must be positive".into(),
                )));
            }
            Some(Ok((
                Cow::Borrowed(evidence),
                BoundGateKind::ClueDuelStatusSettled(p.clone()),
            )))
        }
        _ => None,
    }
}

/// Pair shared evidence with a freshly constructed gate kind.
fn witness_bound(
    evidence: &'static str,
    kind: BoundGateKind,
) -> Result<(Cow<'static, str>, BoundGateKind), NamedPredicateError> {
    Ok((Cow::Borrowed(evidence), kind))
}

/// The KQ fleet witness gates.
fn bind_kq_gate(
    descriptor: &NamedPredicateDescriptor,
    params: &NamedPredicateParams,
    evidence: &'static str,
) -> Option<Result<(Cow<'static, str>, BoundGateKind), NamedPredicateError>> {
    match (descriptor.name, params) {
        ("kq_identities", NamedPredicateParams::KqWitness(w)) => Some(witness_bound(
            evidence,
            BoundGateKind::KqIdentities(w.clone()),
        )),
        ("kq_first_descent", NamedPredicateParams::KqWitness(w)) => Some(witness_bound(
            evidence,
            BoundGateKind::KqFirstDescent(w.clone()),
        )),
        ("kq_first_combat", NamedPredicateParams::KqWitness(w)) => Some(witness_bound(
            evidence,
            BoundGateKind::KqFirstCombat(w.clone()),
        )),
        ("kq_first_kill_banked", NamedPredicateParams::KqWitness(w)) => Some(witness_bound(
            evidence,
            BoundGateKind::KqFirstKillBanked(w.clone()),
        )),
        ("kq_second_descent", NamedPredicateParams::KqWitness(w)) => Some(witness_bound(
            evidence,
            BoundGateKind::KqSecondDescent(w.clone()),
        )),
        ("kq_safe_complete", NamedPredicateParams::KqWitness(w)) => Some(witness_bound(
            evidence,
            BoundGateKind::KqSafeComplete(w.clone()),
        )),
        ("kq_finish_ready", NamedPredicateParams::KqWitness(w)) => Some(witness_bound(
            evidence,
            BoundGateKind::KqFinishReady(w.clone()),
        )),
        _ => None,
    }
}

/// The gnome radius witness gate.
fn bind_gnome_gate(
    descriptor: &NamedPredicateDescriptor,
    params: &NamedPredicateParams,
    evidence: &'static str,
) -> Option<Result<(Cow<'static, str>, BoundGateKind), NamedPredicateError>> {
    match (descriptor.name, params) {
        ("gnome_radius_respected", NamedPredicateParams::GnomeRadius(w)) => Some(witness_bound(
            evidence,
            BoundGateKind::GnomeRadiusRespected(w.clone()),
        )),
        _ => None,
    }
}

/// The snapshot-validated gates whose parameters carry expectation data.
fn bind_validated_gate(
    descriptor: &NamedPredicateDescriptor,
    params: &NamedPredicateParams,
    evidence: &'static str,
) -> Option<Result<(Cow<'static, str>, BoundGateKind), NamedPredicateError>> {
    match (descriptor.name, params) {
        ("quester_start_exact", NamedPredicateParams::QuesterStartExact(p)) => {
            Some(bind_quester_start(descriptor, p, evidence))
        }
        ("quest_seed_exact", NamedPredicateParams::QuestSeedExact(p)) => {
            Some(bind_quest_seed(descriptor, p, evidence))
        }
        ("standing_bank_closed", NamedPredicateParams::StandingBankClosed(p)) => Some(Ok((
            Cow::Borrowed(evidence),
            BoundGateKind::StandingBankClosed(*p),
        ))),
        ("bank_exact", NamedPredicateParams::BankExact(p)) => {
            Some(bind_bank_exact_gate(descriptor, p, evidence))
        }
        ("world_speed_changed", NamedPredicateParams::WorldSpeedChanged(p)) => {
            Some(bind_world_speed_gate(descriptor, p, evidence))
        }
        ("revision_landing_idle", NamedPredicateParams::RevisionLandingIdle(p)) => {
            Some(bind_revision_landing_gate(descriptor, p, evidence))
        }
        _ => None,
    }
}

/// Bind `quester_start_exact` after validating its seed expectations.
fn bind_quester_start(
    descriptor: &NamedPredicateDescriptor,
    p: &QuesterStartExactParams,
    evidence: &'static str,
) -> Result<(Cow<'static, str>, BoundGateKind), NamedPredicateError> {
    validate_quester_start_params(descriptor, p)?;
    Ok((
        Cow::Borrowed(evidence),
        BoundGateKind::QuesterStartExact(p.clone()),
    ))
}

/// Bind `quest_seed_exact` after validating its seed expectations.
fn bind_quest_seed(
    descriptor: &NamedPredicateDescriptor,
    p: &QuestSeedExactParams,
    evidence: &'static str,
) -> Result<(Cow<'static, str>, BoundGateKind), NamedPredicateError> {
    validate_quest_seed_params(p).map_err(|reason| invalid_params(descriptor, reason))?;
    Ok((
        Cow::Borrowed(evidence),
        BoundGateKind::QuestSeedExact(p.clone()),
    ))
}

/// Bind `bank_exact` after validating its expected-contents expectations.
fn bind_bank_exact_gate(
    descriptor: &NamedPredicateDescriptor,
    p: &BankExactParams,
    evidence: &'static str,
) -> Result<(Cow<'static, str>, BoundGateKind), NamedPredicateError> {
    validate_bank_exact_params(descriptor, p)?;
    Ok((Cow::Borrowed(evidence), BoundGateKind::BankExact(p.clone())))
}

/// Bind `world_speed_changed` after validating its speed expectation.
fn bind_world_speed_gate(
    descriptor: &NamedPredicateDescriptor,
    p: &WorldSpeedChangedParams,
    evidence: &'static str,
) -> Result<(Cow<'static, str>, BoundGateKind), NamedPredicateError> {
    validate_world_speed_params(descriptor, p)?;
    Ok((
        Cow::Borrowed(evidence),
        BoundGateKind::WorldSpeedChanged(p.clone()),
    ))
}

/// Bind `revision_landing_idle` after validating its accepted-tile expectation.
fn bind_revision_landing_gate(
    descriptor: &NamedPredicateDescriptor,
    p: &RevisionLandingIdleParams,
    evidence: &'static str,
) -> Result<(Cow<'static, str>, BoundGateKind), NamedPredicateError> {
    validate_revision_landing_params(descriptor, p)?;
    Ok((
        Cow::Borrowed(evidence),
        BoundGateKind::RevisionLandingIdle(p.clone()),
    ))
}

/// The gates that carry no parameter expectations to validate.
fn bind_plain_gate(
    descriptor: &NamedPredicateDescriptor,
    params: &NamedPredicateParams,
    evidence: &'static str,
) -> Option<Result<(Cow<'static, str>, BoundGateKind), NamedPredicateError>> {
    match (descriptor.name, params) {
        ("bank_closed", NamedPredicateParams::None) => {
            Some(Ok((Cow::Borrowed(evidence), BoundGateKind::BankClosed)))
        }
        ("duel_round_trip", NamedPredicateParams::DuelRoundTrip(w)) => Some(Ok((
            Cow::Borrowed(evidence),
            BoundGateKind::DuelRoundTrip(w.clone()),
        ))),
        _ => None,
    }
}

/// Build the invalid-parameters error for a descriptor.
fn invalid_params(descriptor: &NamedPredicateDescriptor, reason: String) -> NamedPredicateError {
    NamedPredicateError::InvalidParams {
        name: descriptor.name,
        reason,
    }
}

/// Validate the quester-start seed inventory and equipment expectations.
fn validate_quester_start_params(
    descriptor: &NamedPredicateDescriptor,
    p: &QuesterStartExactParams,
) -> Result<(), NamedPredicateError> {
    for (id, count) in &p.inventory {
        if *id < 0 || *count < 0 {
            return Err(invalid_params(
                descriptor,
                format!("inventory entry ({id}, {count}) must be non-negative"),
            ));
        }
    }
    for id in &p.equipment {
        if *id < 0 {
            return Err(invalid_params(
                descriptor,
                format!("equipment id {id} must be non-negative"),
            ));
        }
    }
    Ok(())
}

/// Validate the bank-exact expected-contents expectations.
fn validate_bank_exact_params(
    descriptor: &NamedPredicateDescriptor,
    p: &BankExactParams,
) -> Result<(), NamedPredicateError> {
    for (id, count) in &p.expected {
        if *id < 0 || *count <= 0 {
            return Err(invalid_params(
                descriptor,
                format!("bank entry ({id}, {count}) must have non-negative id and positive count"),
            ));
        }
    }
    Ok(())
}

/// Validate the world-speed expectation against the registry bounds.
fn validate_world_speed_params(
    descriptor: &NamedPredicateDescriptor,
    p: &WorldSpeedChangedParams,
) -> Result<(), NamedPredicateError> {
    if !(MIN_WORLD_SPEED_MS..=MAX_WORLD_SPEED_MS).contains(&p.expected_ms) {
        return Err(invalid_params(
            descriptor,
            format!(
                "expected_ms {} is outside {MIN_WORLD_SPEED_MS}..={MAX_WORLD_SPEED_MS}",
                p.expected_ms
            ),
        ));
    }
    Ok(())
}

/// Validate the revision-landing accepted-tile expectation.
fn validate_revision_landing_params(
    descriptor: &NamedPredicateDescriptor,
    p: &RevisionLandingIdleParams,
) -> Result<(), NamedPredicateError> {
    if p.accepted_tiles.is_empty() {
        return Err(invalid_params(
            descriptor,
            "accepted_tiles must not be empty".into(),
        ));
    }
    Ok(())
}
