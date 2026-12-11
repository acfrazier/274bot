//! Process-shared cache for the selected recipe family.
//!
//! The family is decoded off-pump during preparation. Cache-only lookup
//! never decodes the artifact.

use super::{wire, RecipeCatalog};
use crate::family_cache::RevisionFamilyCache;
use crate::game_data::SelectedGameData;
use crate::selected::{ClientRevision, FactError, FamilyPreparation, RECIPES_FAMILY};
use std::sync::Arc;

#[cfg(all(feature = "embedded-game-data", not(no_local_game_data)))]
const RECIPES_289: &[u8] = include_bytes!("../../data/game-data/289/recipes.json");

#[cfg(all(feature = "embedded-game-data", not(no_local_game_data)))]
fn embedded(revision: ClientRevision) -> Option<&'static [u8]> {
    match revision {
        ClientRevision::R289 => Some(RECIPES_289),
        ClientRevision::R274 | ClientRevision::R377 => None,
    }
}

#[cfg(not(all(feature = "embedded-game-data", not(no_local_game_data))))]
fn embedded(_revision: ClientRevision) -> Option<&'static [u8]> {
    None
}

static CACHE: RevisionFamilyCache<RecipeCatalog> = RevisionFamilyCache::new();

/// Decode the selected revision's recipes once per process, or share the
/// immutable catalog another user has prepared.
pub fn prepare(
    data: &SelectedGameData,
    _worker: &mut FamilyPreparation,
) -> Result<Arc<RecipeCatalog>, FactError> {
    CACHE.prepare(data, &RECIPES_FAMILY, embedded, wire::decode)
}

/// The prepared catalog if it is cached. Never decodes or waits.
pub fn cached(data: &SelectedGameData) -> Option<Arc<RecipeCatalog>> {
    CACHE.cached(data)
}
