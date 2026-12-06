//! Ordered facts for the scenario's native witness episodes: lamp
//! redemption, Maze completion, catch-less stall combat, pre-style loot
//! trips, and combat across bank returns.

use api::snapshot::WorldTile;

/// Facts retained only while one [`StepKind::ObserveLampRedemption`] is
/// current. Every latch begins after the fixture has observed the injected
/// item, so pre-injection holds/dialogues cannot satisfy the episode.
#[derive(Debug, Default)]
pub(super) struct LampEpisodeObservation {
    pub(super) reward_baseline: Option<i32>,
    pub(super) lamp_seen: bool,
    pub(super) clear_before_dialogue: bool,
    pub(super) hold_seen: bool,
    pub(super) reward_seen: bool,
    pub(super) consumed_seen: bool,
    pub(super) dialogue_seen: bool,
    pub(super) dialogue_drained: bool,
    pub(super) released: bool,
}

impl LampEpisodeObservation {
    pub(super) fn summary(&self) -> String {
        format!(
            "lamp redemption episode [lamp={},hold={},reward={},consumed={},dialogue={},drained={},released={}]",
            self.lamp_seen,
            self.hold_seen,
            self.reward_seen,
            self.consumed_seen,
            self.dialogue_seen,
            self.dialogue_drained,
            self.released,
        )
    }
}

/// Ordered facts for one server-owned Maze episode. The fixture sends no
/// Maze actions; it only observes the shared guardian's hold and snapshots.
#[derive(Debug, Default)]
pub(super) struct MazeEpisodeObservation {
    pub(super) return_tile: Option<WorldTile>,
    pub(super) reward_baseline: Option<i32>,
    pub(super) entry: Option<WorldTile>,
    pub(super) last_maze_tile: Option<WorldTile>,
    pub(super) tile_changes: u32,
    pub(super) max_progress: i32,
    pub(super) progress_seen: bool,
    pub(super) shrine_seen: bool,
    pub(super) returned: bool,
    pub(super) reward_seen: bool,
    pub(super) released: bool,
}

impl MazeEpisodeObservation {
    pub(super) fn summary(&self) -> String {
        format!(
            "maze completion episode [return={:?},entry={:?},progress={},changes={},max={},shrine={},returned={},reward={},released={}]",
            self.return_tile,
            self.entry,
            self.progress_seen,
            self.tile_changes,
            self.max_progress,
            self.shrine_seen,
            self.returned,
            self.reward_seen,
            self.released,
        )
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) enum StallCombatObservation {
    FirstSession,
    FirstBank,
    Returning,
    SecondSession { guard_ready: bool },
}

/// Pre-style trip evidence for [`StepKind::ObserveStyleAcrossLootTrips`].
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct LootTripObservation {
    /// Most `deposit_id` seen in a fresh open bank during this step. The
    /// cells that use the step start from an empty bank.
    pub(super) deposited: i32,
    /// Completed trips: observed rises of `deposited`.
    pub(super) trips: u32,
    /// Successful steals: observed rises of the progress stat's XP.
    pub(super) steals: u32,
    /// Attack, Strength and Defence XP at the previous frame.
    pub(super) melee_xp: Option<[i32; 3]>,
    /// The progress stat's XP at the previous frame.
    pub(super) progress_xp: Option<i32>,
}

/// Bounded continuation for [`StepKind::ObserveCombatAcrossBankReturns`].
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct CombatBankReturnObservation {
    pub(super) bank_open_seen: bool,
    pub(super) bank_generation: u64,
    pub(super) restarts: u8,
}
pub(super) const LAMP_AWARD_MARKER: &str = "Your wish has been granted!";
