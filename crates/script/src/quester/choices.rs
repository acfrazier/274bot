//! Per-account quest decisions. These are runtime input, not Path facts and
//! not part of the process-wide compiled-Path cache.
use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CrestGauntlets {
    #[default]
    Chaos,
    Cooking,
    Goldsmith,
}

/// One allocation-free home for account-specific quest choices. Handlers
/// borrow it from `StepContext`; a cached plan must not capture these values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct QuestChoices {
    pub crest_gauntlets: CrestGauntlets,
}
