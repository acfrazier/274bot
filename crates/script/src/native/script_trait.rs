//! The native script trait and its settings, flow and failure vocabulary.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsApply {
    Applied,
    PendingBoundary,
    RestartRequired,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    Operator,
    Replaced,
    Completed,
    Error,
    Removed,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interrupt {
    Pause,
    Resume,
    Hold(bool),
    SessionEnded,
    SessionReady,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptFlow {
    Continue,
    Blocked(ScriptFailure),
    Complete,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptFailure {
    pub code: Arc<str>,
    pub message: Arc<str>,
}

pub trait Script: Send {
    /// Visible per-account pairing intent; the Play broker never starts another slot.
    fn pair_settings(&self) -> Option<crate::quester::pair::PairSettings> {
        None
    }
    /// Paired Path currently active; no binding while queued, unpaired or finished.
    fn pair_binding(&self) -> Option<crate::quester::pair::PairBinding<'_>> {
        None
    }
    fn tick(&mut self, cx: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure>;
    fn configure(&mut self, _next: Arc<PreparedConfig>) -> Result<SettingsApply, ConfigError> {
        Err(ConfigError::new(
            "",
            "configuration-unsupported",
            "this instance has no configuration receiver",
        ))
    }
    /// Request one colour-first journal read at the next safe step boundary.
    fn read_journal(&mut self) -> Result<(), ScriptFailure> {
        Err(ScriptFailure {
            code: "read-journal-unsupported".into(),
            message: "this card does not read quest journals".into(),
        })
    }
    fn interrupt(&mut self, _event: Interrupt) {}
    /// Accepted Combat raises still owed when the host retires this fight.
    fn prayer_cleanup(&self) -> crate::combat::RaisedPrayers {
        crate::combat::RaisedPrayers::empty()
    }
    /// Food this run's current step reserves from combat and route upkeep; a Guardian Fight child
    /// captures it at its offer so the reserve outlives the card.
    fn protected_items(&self) -> Option<Arc<[crate::combat::FoodReserve]>> {
        None
    }
    fn on_stop(&mut self, _reason: StopReason) {}
    fn on_stop_with_output(&mut self, reason: StopReason, _output: &mut dyn NativeOutput) {
        self.on_stop(reason);
    }
    fn on_random(&mut self, _event: &DetectedRandom) -> RandomClaim {
        RandomClaim::Host
    }
    /// A safe wait on new world evidence rather than elapsed time: true only when a fresh
    /// observation could enable work and no foreground action is in flight. Scheduler and
    /// missing-packet watchdogs remain active.
    fn waits_for_evidence(&self) -> bool {
        false
    }
    fn recovery_anchor(&self) -> Option<WorldTile> {
        None
    }
    /// Active neural PvE combat token owned by this compiled script, if any.
    #[cfg(feature = "neural-combat")]
    fn neural_combat_token(&self) -> Option<u64> {
        None
    }
    /// Pending neural PvE combat delegation offer from this compiled script (e.g. Quester v2).
    #[cfg(feature = "neural-combat")]
    fn neural_combat_offer(&self) -> Option<crate::neural_combat::NativeCombatNeuralOffer> {
        None
    }
    /// Acknowledge that `NeuralCombatHub` started the offered session for `token`.
    #[cfg(feature = "neural-combat")]
    fn begin_neural_combat(&mut self, _token: u64) -> bool {
        false
    }
    /// Record that neural policy load failed so the script falls back to deterministic combat.
    #[cfg(feature = "neural-combat")]
    fn decline_neural_combat(&mut self, _token: u64) {}
    /// Fold a finished neural combat report back into the compiled script.
    #[cfg(feature = "neural-combat")]
    fn finish_neural_combat(
        &mut self,
        _token: u64,
        _outcome: crate::neural_combat::NeuralOutcome,
        _ticks: u32,
        _error: Option<String>,
    ) -> bool {
        false
    }
}
