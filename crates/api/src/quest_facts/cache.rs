//! Process-shared cache for prepared quest catalogs, keyed by selected revision.

use super::catalog::QuestCatalog;
use super::wire;
use crate::family_cache::RevisionFamilyCache;
use crate::game_data::SelectedGameData;
use crate::selected::{ClientRevision, FactError, FamilyPreparation, QUESTS_FAMILY};
use std::sync::Arc;

#[cfg(all(feature = "embedded-game-data", not(no_local_game_data)))]
const QUESTS_274: &[u8] = include_bytes!("../../data/game-data/274/quests.json");
#[cfg(all(feature = "embedded-game-data", not(no_local_game_data)))]
const QUESTS_289: &[u8] = include_bytes!("../../data/game-data/289/quests.json");
#[cfg(all(
    feature = "embedded-game-data",
    not(no_local_game_data),
    not(no_local_game_data_377)
))]
const QUESTS_377: &[u8] = include_bytes!("../../data/game-data/377/quests.json");

#[cfg(all(feature = "embedded-game-data", not(no_local_game_data)))]
fn embedded(revision: ClientRevision) -> Option<&'static [u8]> {
    Some(match revision {
        ClientRevision::R274 => QUESTS_274,
        ClientRevision::R289 => QUESTS_289,
        #[cfg(not(no_local_game_data_377))]
        ClientRevision::R377 => QUESTS_377,
        #[cfg(no_local_game_data_377)]
        ClientRevision::R377 => return None,
    })
}

#[cfg(not(all(feature = "embedded-game-data", not(no_local_game_data))))]
fn embedded(_revision: ClientRevision) -> Option<&'static [u8]> {
    None
}

static CACHE: RevisionFamilyCache<QuestCatalog> = RevisionFamilyCache::new();

/// Prepare or share the selected revision's quest catalog off-pump.
pub(crate) fn prepare(
    data: &SelectedGameData,
    _worker: &mut FamilyPreparation,
) -> Result<Arc<QuestCatalog>, FactError> {
    CACHE.prepare(data, &QUESTS_FAMILY, embedded, |bytes| {
        QuestCatalog::from_identity(Some(&wire::decode(bytes)?))
    })
}

/// Return the already-prepared catalog without decoding or waiting.
pub(crate) fn cached(data: &SelectedGameData) -> Option<Arc<QuestCatalog>> {
    CACHE.cached(data)
}
