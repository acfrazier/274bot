//! How a [`Traveller::follow`] run is parameterized.

use super::*;
use std::sync::Arc;

/// Preserve dev's fixed default walk bound when a custom short hop scales
/// below it; the moving cap must not end such a walk sooner.
pub(super) const DEFAULT_HOP_BUDGET_TICKS: u32 = 60;

/// How a [`Traveller::follow`] run is parameterized. `on_leg` fires once
/// per phase transition; the same options are passed on every poll.
pub struct TravelOptions<'a> {
    /// Chebyshev radius treated as "arrived" for a hop target (default 2).
    pub close_enough: i32,
    /// Optional observations; does not select actions or retry policy.
    pub on_event: Option<Box<dyn FnMut(TravelEvent) + 'a>>,
    /// Optional request-owned ledger. The caller drains it after each follow poll.
    pub door_crossings: Option<&'a mut DoorCrossings>,
    /// Minimum tick budget for one hop (default 60). A walk also allows
    /// one tick per planned route step to its aim, not straight-line distance.
    /// Walk speed: `engine/src/engine/entity/PathingEntity.ts:144-149`.
    pub budget_ticks_per_hop: u32,
    /// Walk hops before `GaveUp` (default 60).
    pub max_hops: u32,
    /// The packed any-tile teleport list (`TransportGraph::teleports`):
    /// a jewellery rub's destination dialog maps the answered option
    /// through the script's `switch_int($choice)`, and the choice of the
    /// edge being followed is the 1-based index of its `to` among the
    /// same-`loc_id` rub edges. `None` (the default) falls back to the
    /// modal's first choice — the dueling ring's single arena, and every
    /// Npc ride dialog.
    pub teleports: Option<GraphView<'a>>,
    /// Packed loc/npc edges (`TransportGraph::edges`): spirit-tree and
    /// glider destination dialogs index `to` among same-`loc_id` siblings.
    pub edges: Option<GraphView<'a>>,
    /// Pinned evidence used by route selection, rechecked before gated
    /// transport sends. Missing or undecided evidence fails closed.
    pub quest_evidence: Option<&'a nav_planner::quest_gates::QuestEvidence>,
    /// Active quest and optional current stage whose in-window gates are bypassed during Quester follow.
    pub bypass_quest: Option<api::selected::QuestBypass>,
    /// Ordered content refusal literals keyed by exact directed crossing.
    /// `RefusalMatch::text` is the zero-based ordinal within the entries for
    /// its crossing.
    pub refusal_texts: Arc<[(api::prereq_steps::CrossingId, Arc<str>)]>,
    /// Authored direction-specific pass messages and exact landing tiles.
    /// When present for a gated edge, both the fresh message and exact
    /// landing are required to settle the hop.
    pub crossing_passes: Arc<[CrossingPass]>,
    /// Content-derived loc-op dialogues which run instead of crossing.
    /// A matching loc and op row is answered; its `then` controls whether
    /// the loc is clicked once more after the dialogue closes.
    pub crossing_dialogues: Option<Arc<[api::crossing_dialogue::CrossingDialogue]>>,
    /// Ordered option-text fragments selecting one answer when a row has
    /// multiple crossing answers. Ambiguous rows fail closed without a match.
    pub crossing_dialogue_prefer: Option<api::crossing_dialogue::AnswerPreference>,
    /// Per-leg phase callback; fired during the poll that crosses the
    /// transition. May borrow the caller (like `Evidence<'a>` in settle).
    pub on_leg: Option<TravelLegCallback<'a>>,
    /// The selected revision's staff table, for a spell teleport's rune check
    /// (a wielded staff stands in for its rune,
    /// [`api::spell_requirements`]). `None` counts no staff.
    pub staves: Option<&'a dyn api::spell_requirements::StaffSupply>,
}

impl Default for TravelOptions<'_> {
    fn default() -> Self {
        TravelOptions {
            close_enough: 2,
            on_event: None,
            door_crossings: None,
            budget_ticks_per_hop: DEFAULT_HOP_BUDGET_TICKS,
            max_hops: 60,
            teleports: None,
            edges: None,
            quest_evidence: None,
            bypass_quest: None,
            refusal_texts: Arc::default(),
            crossing_passes: Arc::default(),
            crossing_dialogues: None,
            crossing_dialogue_prefer: None,
            on_leg: None,
            staves: None,
        }
    }
}
