//! Process-shared cache for the selected prerequisite-step family.
//!
//! The family is decoded off-pump during preparation. Cache-only lookup
//! never decodes the artifact.

use super::{wire, PrereqCatalog};
use crate::family_cache::RevisionFamilyCache;
use crate::game_data::SelectedGameData;
use crate::selected::{ClientRevision, FactError, FamilyPreparation, PREREQ_STEPS_FAMILY};
use std::sync::Arc;

#[cfg(all(feature = "embedded-game-data", not(no_local_game_data)))]
const PREREQ_STEPS_289: &[u8] = include_bytes!("../../data/game-data/289/prereq_steps.json");

#[cfg(all(feature = "embedded-game-data", not(no_local_game_data)))]
fn embedded(revision: ClientRevision) -> Option<&'static [u8]> {
    match revision {
        ClientRevision::R289 => Some(PREREQ_STEPS_289),
        ClientRevision::R274 | ClientRevision::R377 => None,
    }
}

#[cfg(not(all(feature = "embedded-game-data", not(no_local_game_data))))]
fn embedded(_revision: ClientRevision) -> Option<&'static [u8]> {
    None
}

static CACHE: RevisionFamilyCache<PrereqCatalog> = RevisionFamilyCache::new();

pub(crate) fn prepare(
    data: &SelectedGameData,
    _worker: &mut FamilyPreparation,
) -> Result<Arc<PrereqCatalog>, FactError> {
    CACHE.prepare(data, &PREREQ_STEPS_FAMILY, embedded, wire::decode)
}

pub(crate) fn cached(data: &SelectedGameData) -> Option<Arc<PrereqCatalog>> {
    CACHE.cached(data)
}
