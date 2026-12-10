//! Zero-sum 1v1 PvP reward and dense telescopic Wilderness/Peninsula escape reward helpers.
//!
//! Derived strictly from authoritative Lost City 289 engine state transitions (HP deltas, death,
//! tile progress, clean logout) with zero heuristic flee-threshold shaping (`DESIGN.md` §3).

/// Configurable weights for strictly zero-sum 1v1 PvP (`r[0] + r[1] == 0.0` every tick).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ZeroSumPvpRewardConfig {
    /// Base terminal reward for killing the opponent (`+1.0` in `DESIGN.md` §3.2).
    pub win_terminal: f32,
    /// Remaining-HP fraction bonus awarded to the winner (mirrored negatively onto the loser).
    pub win_hp_bonus: f32,
    /// Remaining-Prayer fraction bonus awarded to the winner (mirrored negatively onto the loser).
    pub win_prayer_bonus: f32,
    /// Truncation differential weight on `(hp_ratio_0 - hp_ratio_1)` (`0.3` in `DESIGN.md` §3.2).
    pub truncation_hp_weight: f32,
    /// Dense per-tick damage differential scale on `(opp_hp_lost - my_hp_lost) / 99.0` (`0.4`).
    pub dense_damage_scale: f32,
}

impl Default for ZeroSumPvpRewardConfig {
    fn default() -> Self {
        Self {
            win_terminal: 1.0,
            win_hp_bonus: 0.2,
            win_prayer_bonus: 0.1,
            truncation_hp_weight: 0.3,
            dense_damage_scale: 0.4,
        }
    }
}

/// Per-slot vitals transition for a single PvP step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PvpStepMetrics {
    /// Effective Hitpoints on the previous tick.
    pub prev_hp: i32,
    /// Effective Hitpoints on the current tick.
    pub hp: i32,
    /// Base (maximum) Hitpoints (`>= 1`).
    pub max_hp: i32,
    /// Effective Prayer points on the current tick.
    pub prayer: i32,
    /// Base (maximum) Prayer points (`>= 1`).
    pub max_prayer: i32,
}

impl PvpStepMetrics {
    fn hp_ratio(self) -> f32 {
        let denom = self.max_hp.max(1) as f32;
        (self.hp.max(0) as f32 / denom).clamp(0.0, 1.5)
    }

    fn prayer_ratio(self) -> f32 {
        let denom = self.max_prayer.max(1) as f32;
        (self.prayer.max(0) as f32 / denom).clamp(0.0, 1.5)
    }

    fn hp_lost(self) -> i32 {
        (self.prev_hp - self.hp).max(0)
    }
}

/// Authoritative episode status for a 2-slot 1v1 PvP step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PvpRewardOutcome {
    /// Both fighters remain alive and within the episode horizon.
    Ongoing,
    /// Slot 0 defeated Slot 1 (`hp_1 == 0 || death_1 == 1`).
    Slot0Won,
    /// Slot 1 defeated Slot 0 (`hp_0 == 0 || death_0 == 1`).
    Slot1Won,
    /// Simultaneous double-KO on the same engine cycle (`0.0` terminal).
    DoubleKo,
    /// Episode reached `T_max` without a death.
    Truncated,
}

/// Compute strictly zero-sum rewards `[r0, r1]` (`r0 == -r1`) for a 2-slot PvP step.
pub fn compute_zero_sum_pvp_rewards(
    cfg: &ZeroSumPvpRewardConfig,
    slots: [PvpStepMetrics; 2],
    outcome: PvpRewardOutcome,
) -> [f32; 2] {
    let dmg_diff = (slots[1].hp_lost() - slots[0].hp_lost()) as f32 / 99.0;
    let dense_r0 = cfg.dense_damage_scale * dmg_diff;
    let terminal_r0 = match outcome {
        PvpRewardOutcome::Ongoing | PvpRewardOutcome::DoubleKo => 0.0,
        PvpRewardOutcome::Slot0Won => {
            cfg.win_terminal
                + cfg.win_hp_bonus * slots[0].hp_ratio()
                + cfg.win_prayer_bonus * slots[0].prayer_ratio()
        }
        PvpRewardOutcome::Slot1Won => {
            -(cfg.win_terminal
                + cfg.win_hp_bonus * slots[1].hp_ratio()
                + cfg.win_prayer_bonus * slots[1].prayer_ratio())
        }
        PvpRewardOutcome::Truncated => {
            cfg.truncation_hp_weight * (slots[0].hp_ratio() - slots[1].hp_ratio())
        }
    };
    let r0 = dense_r0 + terminal_r0;
    let canonical_r0 = if r0 == 0.0 { 0.0 } else { r0 };
    let canonical_r1 = if canonical_r0 == 0.0 {
        0.0
    } else {
        -canonical_r0
    };
    [canonical_r0, canonical_r1]
}

/// Configurable weights for `WildyEscape-v0` telescopic retreat & survival (`DESIGN.md` §3.1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EscapeRewardConfig {
    /// Base terminal reward on successful escape (`+1.0`).
    pub escaped_terminal: f32,
    /// Remaining-HP fraction bonus on escape (`+0.25`).
    pub escaped_hp_bonus: f32,
    /// Terminal penalty on death (`-1.0`).
    pub died_terminal: f32,
    /// Terminal penalty on horizon truncation (`-0.5`).
    pub truncated_terminal: f32,
    /// Per-tick living time tax (`-0.002`).
    pub step_time_tax: f32,
    /// Exact telescopic distance-reduction scale (`0.005 * (d_{t-1} - d_t)`).
    pub progress_scale: f32,
}

impl Default for EscapeRewardConfig {
    fn default() -> Self {
        Self {
            escaped_terminal: 1.0,
            escaped_hp_bonus: 0.25,
            died_terminal: -1.0,
            truncated_terminal: -0.5,
            step_time_tax: -0.002,
            progress_scale: 0.005,
        }
    }
}

/// Per-tick state transition for single-agent escape reward evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EscapeStepMetrics {
    /// Distance to safe line/anchor on the previous tick (`d_{t-1}`).
    pub prev_dist: i32,
    /// Distance to safe line/anchor on the current tick (`d_t`).
    pub dist: i32,
    /// Current effective Hitpoints.
    pub hp: i32,
    /// Base Hitpoints (`>= 1`).
    pub max_hp: i32,
}

/// Authoritative episode status for `WildyEscape-v0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EscapeOutcome {
    /// Agent is still in danger within `T_max`.
    Ongoing,
    /// Agent crossed the Wilderness ditch, landed a safe teleport, logged out cleanly, or reached safe anchor.
    Escaped,
    /// Agent died (`hp == 0 || varp[219] == 1`).
    Died,
    /// Episode reached `T_max` before escaping or dying.
    Truncated,
}

/// Compute single-step reward for `WildyEscape-v0` with oscillation-proof telescopic progress.
pub fn compute_escape_reward(
    cfg: &EscapeRewardConfig,
    metrics: EscapeStepMetrics,
    outcome: EscapeOutcome,
) -> f32 {
    let progress = cfg.progress_scale * ((metrics.prev_dist - metrics.dist) as f32);
    let dense = cfg.step_time_tax + progress;
    let terminal = match outcome {
        EscapeOutcome::Ongoing => 0.0,
        EscapeOutcome::Escaped => {
            let hp_ratio =
                (metrics.hp.max(0) as f32 / (metrics.max_hp.max(1) as f32)).clamp(0.0, 1.0);
            cfg.escaped_terminal + cfg.escaped_hp_bonus * hp_ratio
        }
        EscapeOutcome::Died => cfg.died_terminal,
        EscapeOutcome::Truncated => cfg.truncated_terminal,
    };
    dense + terminal
}
