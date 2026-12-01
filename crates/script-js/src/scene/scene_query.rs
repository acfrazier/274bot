//! v2 scene projections and quest-tab status over the isolate scene.
//!
//! `api.sceneLocs` / `sceneNpcs` / `questStatus` are typed local helpers:
//! they read [`crate::scene::observed`] and return the posted copy. They never
//! enqueue a game op.

use crate::scene::observed::{self, EntityRow, PlayerRow, QuestStatusRow, QuestTab, SceneRow};
use api::line_of_sight::CollisionQuery;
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

    /// Native rank/radius distance. Static scene rows keep their posted scalar;
    /// actors require both path-head coordinates and a posted local origin.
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
            Self::Scene(row) => Some(row.distance),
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

pub const SCENE_LIMIT_MAX: i32 = 64;

pub use script::api_progress::{fold_ascii, js_trim, QuestStatusError, QuestStatusHit};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub min_x: i64,
    pub min_z: i64,
    pub max_x: i64,
    pub max_z: i64,
    pub level: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SceneRowOut {
    pub id: i32,
    pub x: i32,
    pub z: i32,
    pub level: i32,
    pub actions: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SceneBounds {
    pub available: bool,
    pub base_x: i32,
    pub base_z: i32,
    pub level: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SceneProjection {
    pub as_of_sequence: u64,
    pub scene: SceneBounds,
    pub rows: Vec<SceneRowOut>,
    pub truncated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneQueryError {
    InvalidArgs,
    MissingIds,
    SnapshotUnavailable,
}

impl SceneQueryError {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidArgs => "invalid-args",
            Self::MissingIds => "missing-ids",
            Self::SnapshotUnavailable => "snapshot-unavailable",
        }
    }
}

pub fn scene_locs(
    ids: &[i64],
    limit: i32,
    region: Option<Region>,
) -> Result<SceneProjection, SceneQueryError> {
    if ids.is_empty() {
        return Err(SceneQueryError::MissingIds);
    }
    if !(1..=SCENE_LIMIT_MAX).contains(&limit) {
        return Err(SceneQueryError::InvalidArgs);
    }
    project(Page::Locs, ids, None, limit, region)
}

pub fn scene_npcs(
    types: &[i64],
    actions: &[String],
    limit: i32,
    region: Option<Region>,
) -> Result<SceneProjection, SceneQueryError> {
    if types.is_empty() || actions.is_empty() {
        return Err(SceneQueryError::InvalidArgs);
    }
    if actions.iter().any(|action| action.is_empty()) {
        return Err(SceneQueryError::InvalidArgs);
    }
    if !(1..=SCENE_LIMIT_MAX).contains(&limit) {
        return Err(SceneQueryError::InvalidArgs);
    }
    project(Page::Npcs, types, Some(actions), limit, region)
}

pub fn quest_status(name: &str) -> Result<QuestStatusHit, QuestStatusError> {
    observed::with(|scene| {
        let Some(tab) = scene.latest().quest_statuses() else {
            return script::api_progress::resolve_quest_status(
                name,
                script::api_progress::QuestTabState::<std::iter::Empty<(&str, &str)>>::NoSnapshot,
            );
        };
        match tab {
            QuestTab::Unbound => script::api_progress::resolve_quest_status(
                name,
                script::api_progress::QuestTabState::<std::iter::Empty<(&str, &str)>>::Unbound,
            ),
            QuestTab::Bound(rows) => script::api_progress::resolve_quest_status(
                name,
                script::api_progress::QuestTabState::Bound {
                    rows: rows
                        .iter()
                        .map(|row| (row.name.as_ref(), row.status.as_ref())),
                    sequence: scene.tick(),
                },
            ),
        }
    })
}

pub fn first_quest_row<'a>(
    rows: &'a [QuestStatusRow],
    wanted_folded: &str,
) -> Option<&'a QuestStatusRow> {
    rows.iter()
        .find(|row| script::api_progress::quest_row_matches(&row.name, &row.status, wanted_folded))
}

enum Page {
    Locs,
    Npcs,
}

fn project(
    page: Page,
    ids: &[i64],
    actions: Option<&[String]>,
    limit: i32,
    region: Option<Region>,
) -> Result<SceneProjection, SceneQueryError> {
    observed::with(|scene| {
        let lens = scene.latest();
        let Some(collision) = lens.collision() else {
            return Err(SceneQueryError::SnapshotUnavailable);
        };
        if !collision.available {
            return Err(SceneQueryError::SnapshotUnavailable);
        }
        let Some(sequence) = scene.tick() else {
            return Err(SceneQueryError::SnapshotUnavailable);
        };
        let limit = limit as usize;
        let (rows, truncated) = match page {
            Page::Locs => {
                let Some(posted) = lens.locs() else {
                    return Err(SceneQueryError::SnapshotUnavailable);
                };
                take_locs(posted, ids, region, limit)
            }
            Page::Npcs => {
                let Some(posted) = lens.npcs() else {
                    return Err(SceneQueryError::SnapshotUnavailable);
                };
                take_npcs(posted, ids, actions.unwrap_or(&[]), region, limit)
            }
        };
        Ok(SceneProjection {
            as_of_sequence: sequence,
            scene: bounds(collision),
            rows,
            truncated,
        })
    })
}

fn bounds(collision: &CollisionQuery) -> SceneBounds {
    SceneBounds {
        available: collision.available,
        base_x: collision.base_x,
        base_z: collision.base_z,
        level: collision.level,
        width: collision.width,
        height: collision.height,
    }
}

fn in_region(x: i32, z: i32, level: i32, region: Option<Region>) -> bool {
    let Some(region) = region else {
        return true;
    };
    (level as i64) == region.level
        && (x as i64) >= region.min_x
        && (x as i64) <= region.max_x
        && (z as i64) >= region.min_z
        && (z as i64) <= region.max_z
}

fn take_locs(
    posted: &[SceneRow],
    ids: &[i64],
    region: Option<Region>,
    limit: usize,
) -> (Vec<SceneRowOut>, bool) {
    let mut rows = Vec::new();
    for entity in posted {
        if !ids.contains(&(entity.id as i64)) {
            continue;
        }
        if !in_region(entity.x, entity.z, entity.level, region) {
            continue;
        }
        if rows.len() >= limit {
            return (rows, true);
        }
        rows.push(copy_place(
            entity.id,
            entity.x,
            entity.z,
            entity.level,
            &entity.actions,
        ));
    }
    (rows, false)
}

fn take_npcs(
    posted: &[EntityRow],
    ids: &[i64],
    actions: &[String],
    region: Option<Region>,
    limit: usize,
) -> (Vec<SceneRowOut>, bool) {
    let mut rows = Vec::new();
    for entity in posted {
        if !ids.contains(&(entity.id as i64)) {
            continue;
        }
        if !in_region(entity.x, entity.z, entity.level, region) {
            continue;
        }
        if !entity
            .actions
            .iter()
            .any(|posted| actions.iter().any(|want| want == &**posted))
        {
            continue;
        }
        if rows.len() >= limit {
            return (rows, true);
        }
        rows.push(copy_place(
            entity.id,
            entity.x,
            entity.z,
            entity.level,
            &entity.actions,
        ));
    }
    (rows, false)
}

fn copy_place(
    id: i32,
    x: i32,
    z: i32,
    level: i32,
    actions: &[crate::scene::observed::Text],
) -> SceneRowOut {
    SceneRowOut {
        id,
        x,
        z,
        level,
        actions: observed::strings(actions),
    }
}
