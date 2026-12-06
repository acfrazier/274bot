//! Talk receipts, keyed by the speaking NPC.
use super::{lookup, Effects, Facts};
#[path = "talk/quest_givers.rs"]
mod quest_givers;
#[path = "talk/quest_progress.rs"]
mod quest_progress;
#[path = "talk/traders.rs"]
mod traders;

/// The first receipt admitted for the speaking NPC decides the step's effects.
pub(super) fn effects(facts: &Facts<'_>) -> Effects {
    lookup(
        &[
            traders::RECEIPTS,
            quest_givers::RECEIPTS,
            quest_progress::RECEIPTS,
        ],
        facts.text("npc"),
        facts,
    )
    .unwrap_or_default()
}
