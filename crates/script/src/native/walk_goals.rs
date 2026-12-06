//! Walk allowances and goal sets for native walks.

use super::*;

/// Owner allowances for a followed walk: prayer must be allowed or `WalkGuard::begin` refuses
/// with `PrayerDisallowed`; food defaults to allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkAllow {
    pub prayer: bool,
    pub food: bool,
}

impl Default for WalkAllow {
    fn default() -> Self {
        Self {
            prayer: true,
            food: true,
        }
    }
}

/// Bounded exact alternatives for an Area walk; a reachable preferred goal wins over every fallback.
#[derive(Debug, Clone)]
pub struct WalkGoals {
    pub(super) goals: Arc<Vec<WorldTile>>,
    pub(super) preferred_len: usize,
}

/// A candidate request is rejected, never silently shortened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum WalkGoalsError {
    #[error("candidate goal set is empty")]
    Empty,
    #[error("{count} unique candidate goals exceed the limit of {limit}")]
    TooMany { count: usize, limit: usize },
    #[error("candidate goals require exact Area arrival without a location")]
    IncompatibleArrival,
}

impl WalkGoals {
    /// Generated 274/289 movement rectangles need at most 810 goals (961 for stationary NPCs).
    pub const MAX: usize = 1024;

    /// All goals belong to the preferred tier.
    pub fn new(mut goals: Vec<WorldTile>) -> Result<Self, WalkGoalsError> {
        goals.sort_unstable_by_key(|tile| (tile.level, tile.x, tile.z));
        goals.dedup();
        let preferred_len = goals.len();
        Self::from_parts(goals, preferred_len)
    }

    /// Preserve the supplied preferred goals before trying the remaining goals.
    /// The cap applies to the unique union, not to either tier separately.
    pub fn with_preferred(
        mut goals: Vec<WorldTile>,
        preferred: &[WorldTile],
    ) -> Result<Self, WalkGoalsError> {
        goals.sort_unstable_by_key(|tile| (tile.level, tile.x, tile.z));
        goals.dedup();
        for &tile in preferred {
            let key = (tile.level, tile.x, tile.z);
            if let Err(index) =
                goals.binary_search_by_key(&key, |tile| (tile.level, tile.x, tile.z))
            {
                goals.insert(index, tile);
            }
        }
        let mut preferred_len = 0;
        for &tile in preferred {
            if let Some(index) = goals[preferred_len..].iter().position(|goal| *goal == tile) {
                goals[preferred_len..=preferred_len + index].rotate_right(1);
                preferred_len += 1;
            }
        }
        Self::from_parts(goals, preferred_len)
    }

    pub(super) fn from_parts(
        goals: Vec<WorldTile>,
        preferred_len: usize,
    ) -> Result<Self, WalkGoalsError> {
        if goals.is_empty() {
            return Err(WalkGoalsError::Empty);
        }
        if goals.len() > Self::MAX {
            return Err(WalkGoalsError::TooMany {
                count: goals.len(),
                limit: Self::MAX,
            });
        }
        // Retain the producer's allocation instead of copying its tiles into
        // an Arc slice. A thin Arc plus the tier boundary stays two words.
        Ok(Self {
            goals: Arc::new(goals),
            preferred_len,
        })
    }

    pub fn as_slice(&self) -> &[WorldTile] {
        self.goals.as_slice()
    }

    pub fn preferred(&self) -> &[WorldTile] {
        &self.goals[..self.preferred_len]
    }

    pub fn fallback(&self) -> &[WorldTile] {
        &self.goals[self.preferred_len..]
    }

    /// Shared Vec header, Arc counters and the retained tile capacity.
    pub fn retained_bytes(&self) -> Option<usize> {
        std::mem::size_of::<Vec<WorldTile>>()
            .checked_add(2 * std::mem::size_of::<usize>())?
            .checked_add(
                self.goals
                    .capacity()
                    .checked_mul(std::mem::size_of::<WorldTile>())?,
            )
    }
}
