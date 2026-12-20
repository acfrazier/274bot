//! Compat scene entity facts and quest-tab helpers over the isolate scene.

use crate::scene::observed::{self, EntityRow, PlayerRow, QuestStatusRow, SceneRow};
use std::rc::Rc;

/// Shared ownership of one native scene generation, without copying its rows.
#[derive(Clone, Default)]
pub(crate) struct EntityGeneration {
    pub npcs: Option<Rc<Vec<EntityRow>>>,
    pub locs: Option<Rc<Vec<SceneRow>>>,
    pub players: Option<Rc<Vec<PlayerRow>>>,
    pub ground: Option<Rc<Vec<SceneRow>>>,
    pub here: Option<observed::Tile>,
    pub self_slot: i32,
}

/// Capture the already-decoded owner for a successful compatibility posting.
pub(crate) fn entity_generation() -> EntityGeneration {
    observed::with(|scene| {
        let lens = scene.latest();
        EntityGeneration {
            npcs: lens.shared_npcs(),
            locs: lens.shared_locs(),
            players: lens.shared_players(),
            ground: lens.shared_ground(),
            here: lens.here(),
            self_slot: lens.self_slot().unwrap_or_default(),
        }
    })
}

/// The four posted entity pages, shared by native and compatibility readers.
#[derive(Clone, Copy)]
pub(crate) enum EntityCategory {
    Npcs,
    Players,
    Locs,
    Ground,
}

/// A borrowed entity fact. No query copies a native row or its interned text.
#[derive(Clone, Copy)]
pub(crate) enum EntityFacts<'a> {
    Npc(&'a EntityRow),
    Player(&'a PlayerRow),
    Scene(&'a SceneRow),
}

impl EntityGeneration {
    pub(crate) fn facts(&self, category: EntityCategory, index: usize) -> Option<EntityFacts<'_>> {
        match category {
            EntityCategory::Npcs => self.npcs.as_ref()?.get(index).map(EntityFacts::Npc),
            EntityCategory::Players => self.players.as_ref()?.get(index).map(EntityFacts::Player),
            EntityCategory::Locs => self.locs.as_ref()?.get(index).map(EntityFacts::Scene),
            EntityCategory::Ground => self.ground.as_ref()?.get(index).map(EntityFacts::Scene),
        }
    }
}

impl<'a> EntityFacts<'a> {
    pub(crate) fn name(self) -> Option<&'a str> {
        match self {
            Self::Npc(row) => row.name.as_deref(),
            Self::Player(row) => row.name.as_deref(),
            Self::Scene(row) => row.name.as_deref(),
        }
    }

    pub(crate) fn actions(self) -> &'a [observed::Text] {
        match self {
            Self::Npc(row) => &row.actions,
            Self::Player(row) => &row.actions,
            Self::Scene(row) => &row.actions,
        }
    }

    /// The native path-head tile for actor decisions. NPC/player rendered
    /// projections and their cached mixed distances remain compatibility facts.
    pub(crate) fn native_tile(self) -> Option<observed::Tile> {
        match self {
            Self::Npc(row) => row.network_tile(),
            Self::Player(row) => row.network_tile(),
            Self::Scene(row) => Some(row.tile()),
        }
    }

    /// Native rank/radius distance. Scene rows compute from `origin` when one
    /// is posted; actors require both path-head coordinates and an origin.
    pub(crate) fn native_distance(self, origin: Option<observed::Tile>) -> Option<i32> {
        match self {
            Self::Npc(row) => {
                let origin = origin?;
                let tile = row.network_tile()?;
                Some(observed::network_distance(origin, tile))
            }
            Self::Player(row) => {
                let origin = origin?;
                let tile = row.network_tile()?;
                Some(observed::network_distance(origin, tile))
            }
            Self::Scene(row) => Some(origin.map_or(row.distance, |origin| {
                observed::network_distance(origin, row.tile())
            })),
        }
    }

    pub(crate) fn target(self) -> Option<(i32, i32)> {
        match self {
            Self::Npc(row) => Some((row.target_kind, row.target_index)),
            Self::Player(row) => Some((row.target_kind, row.target_index)),
            Self::Scene(_) => None,
        }
    }
}

pub use script::api_progress::{fold_ascii, js_trim};

pub fn first_quest_row<'a>(
    rows: &'a [QuestStatusRow],
    wanted_folded: &str,
) -> Option<&'a QuestStatusRow> {
    rows.iter()
        .find(|row| script::api_progress::quest_row_matches(&row.name, &row.status, wanted_folded))
}
