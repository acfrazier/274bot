//! The static named-predicate registry: kinds, descriptors, errors and lookup.

use crate::scenarios::production::GNOME_RADIUS_WITNESS_EVIDENCE;
use std::fmt;

/// Canonical evidence string for the FlaxRunner companion barrier (row 1).
pub const EVIDENCE_FLAX_COMPANIONS_PREPARED: &str =
    "flax_spinner_relogged_and_prepared_before_start";
/// Canonical evidence string for the ClueDuel helper barrier (row 1).
pub const EVIDENCE_CLUE_COMPANIONS_PREPARED: &str = "clue_helper_prepared_before_start";
/// Canonical evidence string for the JiveKQ companions barrier (row 1).
pub const EVIDENCE_KQ_COMPANIONS_PREPARED: &str = "kq_companions_prepared_before_start";

/// Canonical evidence string for `quester_start_exact` (row 2).
pub const EVIDENCE_QUESTER_START_EXACT: &str =
    "exact qualification stats, carried items, worn kit and stand";
/// Canonical evidence string for `clue_duel_identities` (row 3).
pub const EVIDENCE_CLUE_DUEL_IDENTITIES: &str = "clue_duel_two_distinct_visible_accounts";
/// Canonical evidence string for `clue_duel_handshake` (row 4).
pub const EVIDENCE_CLUE_DUEL_HANDSHAKE: &str = "clue_duel_both_offer_confirm_rules_1024_pen";
/// Canonical evidence string for `clue_duel_trail` (row 5).
pub const EVIDENCE_CLUE_DUEL_TRAIL: &str = "clue_3554_casket_forfeit_helper_reset_reward";
/// Canonical evidence string for `clue_duel_reward_banked` (row 6).
pub const EVIDENCE_CLUE_DUEL_REWARD_BANKED: &str = "clue_reward_bank_delta_and_both_hp_unchanged";
/// Canonical evidence string for `bank_closed` (row 7).
pub const EVIDENCE_BANK_CLOSED: &str = "bank_closed";
/// Canonical evidence string for `clue_duel_status_settled` (row 8).
pub const EVIDENCE_CLUE_DUEL_STATUS_SETTLED: &str = "clue_solver_next_status_after_close";
/// Default settle window for `clue_duel_status_settled` (row 8).
pub const DEFAULT_CLUE_DUEL_STATUS_TICKS: u32 = 3;

/// Canonical evidence string for `kq_identities` (row 10).
pub const EVIDENCE_KQ_IDENTITIES: &str = "kq_four_distinct_account_sessions";
/// Canonical evidence string for `kq_first_descent` (row 12).
pub const EVIDENCE_KQ_FIRST_DESCENT: &str = "kq_pass_paths_packs_peer_hold_two_ropes_first_descent";
/// Canonical evidence string for `kq_first_combat` (row 13).
pub const EVIDENCE_KQ_FIRST_COMBAT: &str = "kq_both_forms_four_xp_food_resume_cardinal_formation";
/// Canonical evidence string for `kq_first_kill_banked` (row 14).
pub const EVIDENCE_KQ_FIRST_KILL_BANKED: &str = "kq_kill_first_fresh_bank_return";
/// Canonical evidence string for `kq_second_descent` (row 15).
pub const EVIDENCE_KQ_SECOND_DESCENT: &str = "kq_four_fresh_banks_second_descent_respawn_xp";
/// Canonical evidence string for `kq_safe_complete` (row 16).
pub const EVIDENCE_KQ_SAFE_COMPLETE: &str =
    "kq_escape_restock_second_kill_four_survivors_safely_banked";
/// Canonical evidence string for `kq_finish_ready` (row 17).
pub const EVIDENCE_KQ_FINISH_READY: &str = "kq_safe_finish_fleet_stopped_companion_banks_closed";

/// Canonical evidence string for `gnome_radius_respected` (row 19).
pub const EVIDENCE_GNOME_RADIUS_RESPECTED: &str = GNOME_RADIUS_WITNESS_EVIDENCE;
/// Canonical evidence string for `quest_seed_exact` (row 20).
pub const EVIDENCE_QUEST_SEED_EXACT: &str =
    "exact quest-watch seed: stats, inventory, worn kit, stand, quest colours and quest points";
/// Canonical evidence string for `standing_bank_closed` (row 21).
pub const EVIDENCE_STANDING_BANK_CLOSED: &str =
    "quest-watch seed start tile and closed bank before logout";
/// Canonical evidence string for `bank_exact` (row 22).
pub const EVIDENCE_BANK_EXACT: &str = "exact quest-watch seed bank contents";
/// Canonical evidence string for `world_speed_changed` (row 23).
pub const EVIDENCE_WORLD_SPEED_CHANGED: &str = "fresh exact system-chat world speed confirmation";
/// Canonical evidence string for `revision_landing_idle` (row 24).
pub const EVIDENCE_REVISION_LANDING_IDLE: &str = "revision_landing_idle";
/// Canonical evidence string for the extra `duel_round_trip` helper.
pub const EVIDENCE_DUEL_ROUND_TRIP: &str = "duel_arena_pen_entered_and_lobby_returned";
/// Minimum legal world tick speed in milliseconds for `world_speed_changed`.
pub const MIN_WORLD_SPEED_MS: u32 = 50;
/// Maximum legal world tick speed in milliseconds for `world_speed_changed`.
pub const MAX_WORLD_SPEED_MS: u32 = 5000;

/// Semantic kind of an entry in the named-predicate registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamedPredicateKind {
    /// Standard callable pass/fail gate (admitted under Script or Table authority).
    Gate,
    /// Callable pass/fail alias over an existing `Proof` variant (`bank_closed`).
    ProofAlias,
    /// Named arming step (`kq_armed`): executes an arm transition, not a pass/fail gate.
    ArmingStep,
    /// Table-only pass/fail gate (`world_speed_changed`): refused without Table authority.
    TableOnlyGate,
    /// Rust `terminal_summary` hook (Clue/KQ family summaries): never script-selectable.
    TerminalSummary,
}

/// Caller authority when binding or evaluating a named predicate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PredicateAuthority {
    /// Script-selectable context (refuses table-only predicates and terminal summaries).
    Script,
    /// Rust table-scenario context (admits table-only predicates; still refuses summaries).
    Table,
}

/// Static registry entry for one Section 7.6 inventory row (or `duel_round_trip`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NamedPredicateDescriptor {
    /// Exact canonical lookup name.
    pub name: &'static str,
    /// Section 7.6 inventory row (`None` for the non-registry `duel_round_trip` helper).
    pub inventory_row: Option<u8>,
    /// Semantic kind governing lookup and call admission.
    pub kind: NamedPredicateKind,
    /// Canonical evidence string when not supplied per call.
    pub default_evidence: Option<&'static str>,
}

/// Complete static registry covering all 24 Section 7.6 inventory rows plus `duel_round_trip`.
pub const NAMED_PREDICATES: &[NamedPredicateDescriptor] = &[
    NamedPredicateDescriptor {
        name: "companions_prepared",
        inventory_row: Some(1),
        kind: NamedPredicateKind::Gate,
        default_evidence: None,
    },
    NamedPredicateDescriptor {
        name: "quester_start_exact",
        inventory_row: Some(2),
        kind: NamedPredicateKind::Gate,
        default_evidence: Some(EVIDENCE_QUESTER_START_EXACT),
    },
    NamedPredicateDescriptor {
        name: "clue_duel_identities",
        inventory_row: Some(3),
        kind: NamedPredicateKind::Gate,
        default_evidence: Some(EVIDENCE_CLUE_DUEL_IDENTITIES),
    },
    NamedPredicateDescriptor {
        name: "clue_duel_handshake",
        inventory_row: Some(4),
        kind: NamedPredicateKind::Gate,
        default_evidence: Some(EVIDENCE_CLUE_DUEL_HANDSHAKE),
    },
    NamedPredicateDescriptor {
        name: "clue_duel_trail",
        inventory_row: Some(5),
        kind: NamedPredicateKind::Gate,
        default_evidence: Some(EVIDENCE_CLUE_DUEL_TRAIL),
    },
    NamedPredicateDescriptor {
        name: "clue_duel_reward_banked",
        inventory_row: Some(6),
        kind: NamedPredicateKind::Gate,
        default_evidence: Some(EVIDENCE_CLUE_DUEL_REWARD_BANKED),
    },
    NamedPredicateDescriptor {
        name: "bank_closed",
        inventory_row: Some(7),
        kind: NamedPredicateKind::ProofAlias,
        default_evidence: Some(EVIDENCE_BANK_CLOSED),
    },
    NamedPredicateDescriptor {
        name: "clue_duel_status_settled",
        inventory_row: Some(8),
        kind: NamedPredicateKind::Gate,
        default_evidence: Some(EVIDENCE_CLUE_DUEL_STATUS_SETTLED),
    },
    NamedPredicateDescriptor {
        name: "clue_family_summary",
        inventory_row: Some(9),
        kind: NamedPredicateKind::TerminalSummary,
        default_evidence: None,
    },
    NamedPredicateDescriptor {
        name: "kq_identities",
        inventory_row: Some(10),
        kind: NamedPredicateKind::Gate,
        default_evidence: Some(EVIDENCE_KQ_IDENTITIES),
    },
    NamedPredicateDescriptor {
        name: "kq_armed",
        inventory_row: Some(11),
        kind: NamedPredicateKind::ArmingStep,
        default_evidence: None,
    },
    NamedPredicateDescriptor {
        name: "kq_first_descent",
        inventory_row: Some(12),
        kind: NamedPredicateKind::Gate,
        default_evidence: Some(EVIDENCE_KQ_FIRST_DESCENT),
    },
    NamedPredicateDescriptor {
        name: "kq_first_combat",
        inventory_row: Some(13),
        kind: NamedPredicateKind::Gate,
        default_evidence: Some(EVIDENCE_KQ_FIRST_COMBAT),
    },
    NamedPredicateDescriptor {
        name: "kq_first_kill_banked",
        inventory_row: Some(14),
        kind: NamedPredicateKind::Gate,
        default_evidence: Some(EVIDENCE_KQ_FIRST_KILL_BANKED),
    },
    NamedPredicateDescriptor {
        name: "kq_second_descent",
        inventory_row: Some(15),
        kind: NamedPredicateKind::Gate,
        default_evidence: Some(EVIDENCE_KQ_SECOND_DESCENT),
    },
    NamedPredicateDescriptor {
        name: "kq_safe_complete",
        inventory_row: Some(16),
        kind: NamedPredicateKind::Gate,
        default_evidence: Some(EVIDENCE_KQ_SAFE_COMPLETE),
    },
    NamedPredicateDescriptor {
        name: "kq_finish_ready",
        inventory_row: Some(17),
        kind: NamedPredicateKind::Gate,
        default_evidence: Some(EVIDENCE_KQ_FINISH_READY),
    },
    NamedPredicateDescriptor {
        name: "kq_family_summary",
        inventory_row: Some(18),
        kind: NamedPredicateKind::TerminalSummary,
        default_evidence: None,
    },
    NamedPredicateDescriptor {
        name: "gnome_radius_respected",
        inventory_row: Some(19),
        kind: NamedPredicateKind::Gate,
        default_evidence: Some(EVIDENCE_GNOME_RADIUS_RESPECTED),
    },
    NamedPredicateDescriptor {
        name: "quest_seed_exact",
        inventory_row: Some(20),
        kind: NamedPredicateKind::Gate,
        default_evidence: Some(EVIDENCE_QUEST_SEED_EXACT),
    },
    NamedPredicateDescriptor {
        name: "standing_bank_closed",
        inventory_row: Some(21),
        kind: NamedPredicateKind::Gate,
        default_evidence: Some(EVIDENCE_STANDING_BANK_CLOSED),
    },
    NamedPredicateDescriptor {
        name: "bank_exact",
        inventory_row: Some(22),
        kind: NamedPredicateKind::Gate,
        default_evidence: Some(EVIDENCE_BANK_EXACT),
    },
    NamedPredicateDescriptor {
        name: "world_speed_changed",
        inventory_row: Some(23),
        kind: NamedPredicateKind::TableOnlyGate,
        default_evidence: Some(EVIDENCE_WORLD_SPEED_CHANGED),
    },
    NamedPredicateDescriptor {
        name: "revision_landing_idle",
        inventory_row: Some(24),
        kind: NamedPredicateKind::Gate,
        default_evidence: Some(EVIDENCE_REVISION_LANDING_IDLE),
    },
    NamedPredicateDescriptor {
        name: "duel_round_trip",
        inventory_row: None,
        kind: NamedPredicateKind::Gate,
        default_evidence: Some(EVIDENCE_DUEL_ROUND_TRIP),
    },
];

/// Fail-closed error returned when looking up, binding, or executing a named predicate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NamedPredicateError {
    /// Exact name does not match any registered predicate.
    UnknownPredicate { name: String },
    /// Clue or KQ family summary is a Rust `terminal_summary` hook, not a callable predicate.
    NonCallableSummary {
        name: &'static str,
        inventory_row: u8,
    },
    /// Named arming step (`kq_armed`) was requested as a pass/fail gate.
    ArmingStepNotAGate { name: &'static str },
    /// Non-arming registry entry was passed to the arming-step binder.
    NotAnArmingStep {
        name: &'static str,
        kind: NamedPredicateKind,
    },
    /// Table-only gate (`world_speed_changed`) was requested without Table authority.
    TableOnlyAuthorityRequired { name: &'static str },
    /// Missing, wrong-variant, or invalid structured parameters.
    InvalidParams { name: &'static str, reason: String },
}

impl fmt::Display for NamedPredicateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownPredicate { name } => write!(f, "unknown named predicate {name:?}"),
            Self::NonCallableSummary {
                name,
                inventory_row,
            } => write!(
                f,
                "predicate {name:?} (row {inventory_row}) is a Rust terminal_summary hook and is not script-selectable"
            ),
            Self::ArmingStepNotAGate { name } => write!(
                f,
                "predicate {name:?} is a named arming step, not a pass/fail gate"
            ),
            Self::NotAnArmingStep { name, kind } => write!(
                f,
                "predicate {name:?} has kind {kind:?} and is not an arming step"
            ),
            Self::TableOnlyAuthorityRequired { name } => write!(
                f,
                "predicate {name:?} is table-only and requires PredicateAuthority::Table"
            ),
            Self::InvalidParams { name, reason } => {
                write!(f, "invalid parameters for {name:?}: {reason}")
            }
        }
    }
}

impl std::error::Error for NamedPredicateError {}
/// Return all 25 static descriptors (24 inventory rows + `duel_round_trip`).
pub fn all_descriptors() -> &'static [NamedPredicateDescriptor] {
    NAMED_PREDICATES
}

/// Look up a descriptor by exact canonical name. Fails closed on unknown names.
pub fn lookup(name: &str) -> Result<NamedPredicateDescriptor, NamedPredicateError> {
    NAMED_PREDICATES
        .iter()
        .copied()
        .find(|descriptor| descriptor.name == name)
        .ok_or_else(|| NamedPredicateError::UnknownPredicate {
            name: name.to_owned(),
        })
}
