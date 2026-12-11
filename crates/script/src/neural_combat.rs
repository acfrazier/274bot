//! Configuration and stop-reason types for feature-flagged pure-Rust `neural-combat` sessions.

use serde::{Deserialize, Serialize};

/// Default non-zero `xorshift64` seed for deterministic stochastic tie-breaking.
pub const DEFAULT_NEURAL_COMBAT_SEED: u64 = 0x274B_07C0_4BA7_0001;

/// Start parameters for a pure-Rust `GruPolicy` (`RLG2` / `RLG1`) neural combat session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NeuralCombatConfig {
    /// Filesystem path to an `RLG2` (or `RLG1`) binary checkpoint.
    pub policy_path: String,
    /// When `true`, sample from temperature-scaled masked per-head logits; when `false`, use greedy `argmax`.
    pub stochastic: bool,
    /// Softmax sampling temperature (`1.0` = standard categorical; `< 1.0` = low-temperature).
    pub temperature: f32,
    /// Optional target NPC type ID (for example `1160` Flying KQ) whose death terminates the session.
    pub stop_on_npc_dead: Option<i32>,
    /// Optional maximum game ticks before automatic termination.
    pub max_ticks: Option<u32>,
    /// Deterministic `xorshift64` PRNG seed.
    pub seed: u64,
}

/// Alias matching the future Luau `api.combat.neural` seat argument vocabulary.
pub type NeuralCombatArgs = NeuralCombatConfig;

impl NeuralCombatConfig {
    /// Greedy (`stochastic = false`, `temperature = 1.0`) config loading `policy_path`.
    pub fn new(policy_path: impl Into<String>) -> Self {
        Self {
            policy_path: policy_path.into(),
            stochastic: false,
            temperature: 1.0,
            stop_on_npc_dead: None,
            max_ticks: None,
            seed: DEFAULT_NEURAL_COMBAT_SEED,
        }
    }

    /// Enable low-temperature or standard stochastic categorical sampling (`temperature > 0.0`).
    pub const fn with_stochastic(mut self, temperature: f32) -> Self {
        self.stochastic = true;
        self.temperature = temperature;
        self
    }

    /// Switch back to deterministic greedy `argmax` inference.
    pub const fn with_greedy(mut self) -> Self {
        self.stochastic = false;
        self
    }

    /// Stop automatically once an NPC of `npc_type_id` is observed dead (`health <= 0`).
    pub const fn with_stop_on_npc_dead(mut self, npc_type_id: i32) -> Self {
        self.stop_on_npc_dead = Some(npc_type_id);
        self
    }

    /// Stop automatically once `max_ticks` game ticks have been dispatched.
    pub const fn with_max_ticks(mut self, max_ticks: u32) -> Self {
        self.max_ticks = Some(max_ticks);
        self
    }

    /// Override the deterministic `xorshift64` seed.
    pub const fn with_seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }
}

/// Terminal stop reason reported by a pure-Rust neural combat session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NeuralCombatStopReason {
    /// Explicit operator or caller stop (`stop_neural_combat_slot`).
    ExplicitStop,
    /// Configured `max_ticks` budget reached.
    MaxTicksReached,
    /// Target NPC (`stop_on_npc_dead`) reached `0` HP or died after low-HP observation.
    TargetNpcDead,
    /// Local player died (`Hitpoints <= 0` while in-game).
    PlayerDead,
    /// Slot logged out or disconnected (`!snapshot.ingame()`).
    LoggedOut,
}

/// How a script-owned neural combat session (`api.combat.neural`) ended, as
/// the Luau outcome string names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NeuralOutcome {
    /// The configured target NPC died.
    TargetNpcDead,
    /// The configured tick budget ran out.
    MaxTicks,
    /// The local player died.
    PlayerDead,
    /// The slot logged out or disconnected.
    LoggedOut,
    /// The session was stopped before it finished, by the host or the script's own lifecycle.
    Stopped,
    /// The session could not start or step.
    Failed,
}

impl NeuralOutcome {
    /// The Luau outcome string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TargetNpcDead => "target_npc_dead",
            Self::MaxTicks => "max_ticks",
            Self::PlayerDead => "player_dead",
            Self::LoggedOut => "logged_out",
            Self::Stopped => "stopped",
            Self::Failed => "failed",
        }
    }

    /// The outcome of a session that ended with `reason`.
    pub const fn from_stop_reason(reason: NeuralCombatStopReason) -> Self {
        match reason {
            NeuralCombatStopReason::ExplicitStop => Self::Stopped,
            NeuralCombatStopReason::MaxTicksReached => Self::MaxTicks,
            NeuralCombatStopReason::TargetNpcDead => Self::TargetNpcDead,
            NeuralCombatStopReason::PlayerDead => Self::PlayerDead,
            NeuralCombatStopReason::LoggedOut => Self::LoggedOut,
        }
    }
}

/// What a slot's script-owned neural combat seat asks of the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NeuralSeatState {
    /// No neural request is live.
    Idle,
    /// A request waits for the host to start its session.
    Pending(u64),
    /// The host started the session of this request.
    Running(u64),
}
