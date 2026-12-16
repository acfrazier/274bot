//! Shared death-message latch and the content-derived normal respawn square.
use api::snapshot::{SnapshotView, WorldTile};

pub const DEFAULT_MAX_DEATHS: u8 = 2;

pub const fn default_max_deaths() -> u8 {
    DEFAULT_MAX_DEATHS
}

/// Whether the current death count has reached its configured cap.
///
/// Call before incrementing: a cap of two allows two deaths and blocks the
/// third; a cap of zero blocks the first death.
pub fn death_cap_exceeded(deaths: u16, max_deaths: u8) -> bool {
    deaths >= u16::from(max_deaths)
}

pub const DEATH_NEEDLE_A: &str = "oh dear";
pub const DEATH_NEEDLE_B: &str = "you are dead";

/// Normal-player respawn area derived from the 289 death continuation in
/// `scripts/player/scripts/death.rs2` (the death message at line 27, the
/// `map_findsquare(0_50_50_21_18, 0, 2, ...)` teleport at line 41, and stat
/// reset at line 52). The Gatherer contract uses a 3-tile square around the
/// content's Lumbridge center, `(3221, 3218, 0)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RespawnSquare {
    center: WorldTile,
    radius: u8,
}

impl RespawnSquare {
    pub fn contains(&self, tile: WorldTile) -> bool {
        tile.level == self.center.level
            && tile.x.abs_diff(self.center.x) <= u32::from(self.radius)
            && tile.z.abs_diff(self.center.z) <= u32::from(self.radius)
    }
}

pub const RESPAWN_SQUARE: RespawnSquare = RespawnSquare {
    center: WorldTile {
        x: 3221,
        z: 3218,
        level: 0,
    },
    radius: 3,
};

#[derive(Default)]
pub struct DeathLatch {
    baseline: bool,
    last_seq: i32,
}

impl DeathLatch {
    pub fn from_watermark(watermark: Option<i32>) -> Self {
        match watermark {
            Some(last_seq) => Self {
                baseline: true,
                last_seq,
            },
            None => Self::default(),
        }
    }

    pub fn watermark(&self) -> Option<i32> {
        self.baseline.then_some(self.last_seq)
    }

    pub fn observe(&mut self, snapshot: SnapshotView<'_>) -> bool {
        let Some(lines) = snapshot.chat_lines(0) else {
            return false;
        };
        self.observe_lines(|| lines.value.iter().map(chat_pair))
    }

    /// Observe a borrowed chat ring, shared by native and v1 compatibility
    /// recovery. A lower head reconciles a replacement ring in this pass.
    pub fn observe_lines<'a, I, F>(&mut self, mut lines: F) -> bool
    where
        F: FnMut() -> I,
        I: Iterator<Item = (i32, &'a str)>,
    {
        let max_seq = lines()
            .map(|(sequence, _)| sequence)
            .max()
            .unwrap_or(self.last_seq);
        if !self.baseline {
            self.last_seq = max_seq;
            self.baseline = true;
            return false;
        }

        if max_seq < self.last_seq {
            self.last_seq = 0;
        }
        let mut newest = self.last_seq;
        let mut death = false;
        for (sequence, text) in lines().filter(|(sequence, _)| *sequence > self.last_seq) {
            newest = newest.max(sequence);
            death |= is_death_line(text);
        }
        self.last_seq = newest;
        death
    }
}

pub fn is_death_line(text: &str) -> bool {
    let bytes = text.as_bytes();
    let Some(at) = bytes
        .windows(DEATH_NEEDLE_A.len())
        .position(|part| part.eq_ignore_ascii_case(DEATH_NEEDLE_A.as_bytes()))
    else {
        return false;
    };
    bytes[at + DEATH_NEEDLE_A.len()..]
        .windows(DEATH_NEEDLE_B.len())
        .any(|part| part.eq_ignore_ascii_case(DEATH_NEEDLE_B.as_bytes()))
}

/// Whether the live player has posted zero effective hitpoints. This is only
/// an action-safety gate: the chat latch remains the authority for a death.
/// A missing stat page or missing stat is not a zero.
pub fn hitpoints_zero(stats: Option<&[api::snapshot::StatView]>) -> bool {
    stats.is_some_and(has_zero_hitpoints)
}

/// `DeathRecovery`'s anchor radius when the caller gives none.
pub const DEFAULT_RADIUS: i32 = 6;

/// then `Math.abs(home.x - anchor.x) <= r` and the same for `z`, over the
/// caller's numbers (`None` level: not a number, never equal).
pub fn near(home: WorldTile, level: Option<f64>, x: f64, z: f64, radius: f64) -> bool {
    level == Some(f64::from(home.level))
        && (f64::from(home.x) - x).abs() <= radius
        && (f64::from(home.z) - z).abs() <= radius
}

/// The caller's radius when it is a whole `i32`, else [`DEFAULT_RADIUS`].
pub fn normalized_radius(radius: Option<f64>) -> i32 {
    radius
        .filter(|radius| {
            radius.is_finite()
                && radius.fract() == 0.0
                && *radius >= f64::from(i32::MIN)
                && *radius <= f64::from(i32::MAX)
        })
        .map(|radius| radius as i32)
        .unwrap_or(DEFAULT_RADIUS)
}

fn chat_pair(line: &api::snapshot::ChatLineView) -> (i32, &str) {
    (line.sequence, line.text.as_str())
}

fn has_zero_hitpoints(stats: &[api::snapshot::StatView]) -> bool {
    stats
        .iter()
        .any(|stat| stat.name == "hitpoints" && stat.effective <= 0)
}
