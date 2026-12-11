//! Auto-detecting `RLP1` (`MlpPolicy`) / `RLG1` (`GruPolicy`) checkpoint loader, per-slot
//! recurrent state & scratch wrapper, and duel scenario selector (`escape` vs `deathmatch`).

use std::fs;
use std::path::Path;

use host_play::lockstep_gym::{
    GruPolicy, GruScratch, GruState, MlpPolicy, MlpScratch, Obs2196, PolicyEval, ACTION_MASK_LEN,
    RLG_MAGIC, RLP_HEADER_LEN, RLP_MAGIC,
};

/// Live duel scenario configuration (`escape` asymmetric prey-vs-PKer or `deathmatch` mirror hybrid).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DuelScenario {
    /// Asymmetric Level-81 Prey vs Level-81 Hybrid PKer ditch/logout escape scenario.
    Escape,
    /// Symmetric 1v1 Level-81 Pure Hybrid (`MSB + DDS + Rune Scim + 6 food + PrayPot`) deathmatch.
    Deathmatch,
}

impl DuelScenario {
    /// Default episode tick cap when `--max-ticks` is omitted on the CLI.
    pub const fn default_max_ticks(self) -> u32 {
        match self {
            Self::Escape => 90,
            Self::Deathmatch => 150,
        }
    }

    /// Lowercase CLI tag (`"escape"` or `"deathmatch"`).
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Escape => "escape",
            Self::Deathmatch => "deathmatch",
        }
    }
}

/// Auto-detected pure-Rust neural policy (`RLP1` feedforward MLP or `RLG1` recurrent GRU).
#[derive(Debug, Clone)]
pub enum LoadedPolicy {
    /// `RLP1` feedforward `MaskedMultiDiscreteActorCritic`.
    Mlp(MlpPolicy),
    /// `RLG1` recurrent `MaskedMultiDiscreteGruActorCritic`.
    Gru(GruPolicy),
}

/// Per-fighter pre-allocated inference workspace and optional recurrent GRU hidden state.
#[derive(Debug, Clone)]
pub enum PolicySlotState {
    /// Feedforward `MlpPolicy` scratch buffers.
    Mlp(MlpScratch),
    /// Recurrent `GruPolicy` hidden state $h_t$ and scratch buffers.
    Gru {
        /// Persistent recurrent hidden state across ticks within one duel round.
        state: GruState,
        /// Reusable zero-allocation gate/head scratch buffers.
        scratch: GruScratch,
    },
}

impl PolicySlotState {
    /// Reset any recurrent hidden state to `0.0` at the start of a new duel round (`0` allocs).
    pub fn reset_state(&mut self) {
        if let Self::Gru { state, .. } = self {
            state.reset();
        }
    }
}

impl LoadedPolicy {
    /// Read `path` and auto-detect `RLP1` vs `RLG1` from the leading 4-byte magic header.
    pub fn from_file(path: &Path) -> Result<Self, String> {
        let raw = fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        Self::from_bytes(&raw).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Decode either an `RLP1` (`MlpPolicy`) or `RLG1` (`GruPolicy`) byte buffer.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < RLP_HEADER_LEN {
            return Err(format!(
                "policy buffer too short: got {} bytes, need at least {RLP_HEADER_LEN}",
                bytes.len()
            ));
        }
        let magic = [bytes[0], bytes[1], bytes[2], bytes[3]];
        if magic == RLP_MAGIC {
            MlpPolicy::from_bytes(bytes)
                .map(Self::Mlp)
                .map_err(|e| e.to_string())
        } else if magic == RLG_MAGIC {
            GruPolicy::from_bytes(bytes)
                .map(Self::Gru)
                .map_err(|e| e.to_string())
        } else {
            Err(format!(
                "unrecognized policy magic {magic:?} (expected b\"RLP1\" or b\"RLG1\")"
            ))
        }
    }

    /// Hidden width (`256` for standard `WildyPvP-v1` / `WildyPvP-v2.1` checkpoints).
    pub const fn hidden_dim(&self) -> usize {
        match self {
            Self::Mlp(p) => p.hidden_dim(),
            Self::Gru(p) => p.hidden_dim(),
        }
    }

    /// Total `f32` parameter count (`456,304` for 256-dim MLP, `695,408` for 256-dim GRU).
    pub const fn param_count(&self) -> usize {
        match self {
            Self::Mlp(p) => p.param_count(),
            Self::Gru(p) => p.param_count(),
        }
    }

    /// Short architecture label (`"MLP"` or `"GRU"`).
    pub const fn arch_label(&self) -> &'static str {
        match self {
            Self::Mlp(_) => "MLP",
            Self::Gru(_) => "GRU",
        }
    }

    /// Binary checkpoint format magic tag (`"RLP1"` or `"RLG1"`).
    pub const fn format_tag(&self) -> &'static str {
        match self {
            Self::Mlp(_) => "RLP1",
            Self::Gru(_) => "RLG1",
        }
    }

    /// Pre-allocate a matching [`PolicySlotState`] for zero-allocation per-tick inference.
    pub fn new_slot_state(&self) -> PolicySlotState {
        match self {
            Self::Mlp(p) => PolicySlotState::Mlp(p.new_scratch()),
            Self::Gru(p) => PolicySlotState::Gru {
                state: p.new_state(),
                scratch: p.new_scratch(),
            },
        }
    }

    /// Evaluate one tick (`0` heap allocations when `slot` was created by [`Self::new_slot_state`]).
    pub fn eval(
        &self,
        obs: &Obs2196,
        mask: &[bool; ACTION_MASK_LEN],
        slot: &mut PolicySlotState,
    ) -> Result<PolicyEval, String> {
        match (self, slot) {
            (Self::Mlp(p), PolicySlotState::Mlp(scratch)) => Ok(p.eval(obs, mask, scratch)),
            (Self::Gru(p), PolicySlotState::Gru { state, scratch }) => {
                Ok(p.eval(obs, mask, state, scratch))
            }
            _ => Err("policy architecture did not match pre-allocated PolicySlotState".to_owned()),
        }
    }
}
