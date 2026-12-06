//! Shared dialogue completion policy, independent of either driver.
//! Observation adapters and page scheduling remain owned by each driver.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogueOutcome {
    Completed,
    Failed,
}

impl DialogueOutcome {
    /// A closed chat alone does not prove combat interruption: the local
    /// health-bar window may be raised by self-damage, and it stays raised
    /// for 300 client cycles after a fight. The snapshot does not expose hit
    /// source, so require separate attacker evidence as well. Both drivers
    /// (the native Quester dialogue and the compat chat dialog) pass attacker
    /// evidence that includes an attack mark on the player after their own
    /// start (`api::snapshot::AttackMarks`): a content script that closes the
    /// chat at its end sends none.
    pub fn combat_interrupted(signal: CombatSignal) -> bool {
        !signal.chat_open && signal.in_combat && signal.attacker_evidence
    }
}

/// One observation's facts for [`DialogueOutcome::combat_interrupted`].
pub struct CombatSignal {
    pub chat_open: bool,
    pub in_combat: bool,
    pub attacker_evidence: bool,
}
