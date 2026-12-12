//! Process-shared bounded cache of prepared gathering catalogs, keyed by the selected revision.
//!
//! Preparation runs off-pump through the `FamilyPreparation` capability. The
//! first caller decodes the local family; later callers share the immutable
//! catalog. Cache-only lookup never decodes or waits for preparation.

use super::catalog::GatherCatalog;
use super::wire;
use crate::family_cache::RevisionFamilyCache;
use crate::game_data::SelectedGameData;
use crate::selected::{ClientRevision, FactError, FamilyPreparation, GATHERING_FAMILY};
use std::sync::Arc;

#[cfg(all(feature = "embedded-game-data", not(no_local_game_data)))]
const GATHERING_274: &[u8] = include_bytes!("../../data/game-data/274/gathering.json");
#[cfg(all(feature = "embedded-game-data", not(no_local_game_data)))]
const GATHERING_289: &[u8] = include_bytes!("../../data/game-data/289/gathering.json");
#[cfg(all(
    feature = "embedded-game-data",
    not(no_local_game_data),
    not(no_local_game_data_377)
))]
const GATHERING_377: &[u8] = include_bytes!("../../data/game-data/377/gathering.json");

#[cfg(all(feature = "embedded-game-data", not(no_local_game_data)))]
fn embedded(revision: ClientRevision) -> Option<&'static [u8]> {
    Some(match revision {
        ClientRevision::R274 => GATHERING_274,
        ClientRevision::R289 => GATHERING_289,
        #[cfg(not(no_local_game_data_377))]
        ClientRevision::R377 => GATHERING_377,
        #[cfg(no_local_game_data_377)]
        ClientRevision::R377 => return None,
    })
}

#[cfg(not(all(feature = "embedded-game-data", not(no_local_game_data))))]
fn embedded(_revision: ClientRevision) -> Option<&'static [u8]> {
    None
}

static CACHE: RevisionFamilyCache<GatherCatalog> = RevisionFamilyCache::new();

/// Decode the selected revision's gathering family once per process, or share
/// the immutable catalog another user has prepared.
pub fn prepare(
    data: &SelectedGameData,
    _worker: &mut FamilyPreparation,
) -> Result<Arc<GatherCatalog>, FactError> {
    #[cfg(any(test, feature = "test-hooks"))]
    if let Some(catalog) = data.test_gathering_catalog() {
        return Ok(catalog);
    }
    CACHE.prepare(data, &GATHERING_FAMILY, embedded, wire::decode)
}

/// Return the prepared catalog if it is cached. Never decodes or waits.
pub fn cached(data: &SelectedGameData) -> Option<Arc<GatherCatalog>> {
    CACHE.cached(data)
}
