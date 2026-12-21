//! Configuration and stop-reason types for feature-flagged pure-Rust `neural-combat` sessions.

use serde::{Deserialize, Serialize};

/// Default non-zero `xorshift64` seed for deterministic stochastic tie-breaking.
pub const DEFAULT_NEURAL_COMBAT_SEED: u64 = 0x274B_07C0_4BA7_0001;

/// Deterministic pre-policy safety exit triggers evaluated on every tick before `GruPolicy`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NeuralRipcord {
    /// Flee when no edible food remains and `hp * 100 <= max_hp * pct` (`max_hp > 0`).
    pub flee_out_of_food_hp_pct: Option<u8>,
    /// Flee when no prayer potion doses remain and effective Prayer level is `<= 5`.
    pub flee_out_of_prayer: bool,
    /// Flee when no edible food remains and effective Hitpoints is `<= thresh`.
    pub emergency_hp: Option<u8>,
}

impl NeuralRipcord {
    /// True when at least one ripcord trigger is armed.
    pub const fn is_active(self) -> bool {
        self.emergency_hp.is_some()
            || self.flee_out_of_food_hp_pct.is_some()
            || self.flee_out_of_prayer
    }
}

/// Why a deterministic [`NeuralRipcord`] exited the session before policy dispatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NeuralRipcordReason {
    /// No food left and HP percentage fell to or below `flee_out_of_food_hp_pct`.
    OutOfFood,
    /// No prayer potion doses left and Prayer level fell to `<= 5`.
    OutOfPrayer,
    /// No food left and Hitpoints fell to or below `emergency_hp`.
    EmergencyHp,
}

impl NeuralRipcordReason {
    /// The Luau reason string for a `"flee"` outcome.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OutOfFood => "out_of_food",
            Self::OutOfPrayer => "out_of_prayer",
            Self::EmergencyHp => "emergency_hp",
        }
    }
}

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
    /// Deterministic pre-policy safety exit triggers.
    #[serde(default)]
    pub ripcord: NeuralRipcord,
    /// When `true`, mask out all equipment switches (`equip_op 1..=4`) so quest-required weapons
    /// such as Silverlight or Excalibur remain equipped.
    #[serde(default)]
    pub lock_equip_switches: bool,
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
            ripcord: NeuralRipcord::default(),
            lock_equip_switches: false,
        }
    }

    /// Lock equipment switches (`equip_op 1..=4`) for quest fights requiring a fixed weapon.
    pub const fn with_lock_equip_switches(mut self, locked: bool) -> Self {
        self.lock_equip_switches = locked;
        self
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

    /// Configure deterministic pre-policy safety ripcord exit triggers.
    pub const fn with_ripcord(mut self, ripcord: NeuralRipcord) -> Self {
        self.ripcord = ripcord;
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
    /// Deterministic safety ripcord triggered before policy evaluation.
    Flee(NeuralRipcordReason),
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
    /// A deterministic safety ripcord triggered before policy dispatch.
    Flee(NeuralRipcordReason),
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
            Self::Flee(_) => "flee",
        }
    }

    /// The ripcord reason when this outcome is [`Self::Flee`].
    pub const fn flee_reason(self) -> Option<NeuralRipcordReason> {
        match self {
            Self::Flee(reason) => Some(reason),
            _ => None,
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
            NeuralCombatStopReason::Flee(ripcord) => Self::Flee(ripcord),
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

/// Pending native `CombatSeat` (`api.combat.fight`) eligible for `NeuralCombatHub` delegation
/// when `CombatEngineMode::NeuralPolicy` is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeCombatNeuralOffer {
    /// Request token of the native combat seat.
    pub token: u64,
    /// Resolved attackable single target NPC type ID.
    pub target_npc_id: i32,
    /// Requested fight tick budget (`0` means unbounded).
    pub budget_ticks: u16,
    /// Lock `equip_op 1..=4` so quest-staged weapons (e.g. Silverlight, Excalibur) stay worn.
    pub lock_equip_switches: bool,
}
