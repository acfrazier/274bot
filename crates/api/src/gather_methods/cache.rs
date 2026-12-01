//! Process-shared bounded cache of prepared gathering catalogs, keyed by the selected revision.
//!
//! Preparation runs off-pump through the `FamilyPreparation` capability. The
//! first caller decodes the local family; later callers share the immutable
//! catalog. Cache-only lookup never decodes or waits for preparation.

use super::catalog::GatherCatalog;
use super::wire;
use crate::game_data::SelectedGameData;
use crate::selected::{ClientRevision, FactError, FamilyPreparation, GATHERING_FAMILY};
use parking_lot::Mutex;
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

#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    revision: i32,
}

impl Key {
    fn of(revision: ClientRevision) -> Self {
        Self {
            revision: revision.as_i32(),
        }
    }
}

struct Slot {
    key: Key,
    catalog: Arc<GatherCatalog>,
}

/// Slots are only touched under brief locks; `preparing` serializes decodes
/// while `lookup` (the tick path) never waits behind a decode.
struct Cache {
    slots: Mutex<[Option<Slot>; 3]>,
    preparing: Mutex<()>,
}

impl Cache {
    const fn new() -> Self {
        Self {
            slots: Mutex::new([None, None, None]),
            preparing: Mutex::new(()),
        }
    }

    fn lookup(&self, key: &Key) -> Option<Arc<GatherCatalog>> {
        self.slots
            .lock()
            .iter()
            .flatten()
            .find(|slot| slot.key == *key)
            .map(|slot| Arc::clone(&slot.catalog))
    }

    fn prepare(
        &self,
        key: Key,
        load: impl FnOnce() -> Result<GatherCatalog, FactError>,
    ) -> Result<Arc<GatherCatalog>, FactError> {
        if let Some(hit) = self.lookup(&key) {
            return Ok(hit);
        }
        let _single_flight = self.preparing.lock();
        if let Some(hit) = self.lookup(&key) {
            return Ok(hit);
        }
        let empty = self
            .slots
            .lock()
            .iter()
            .position(Option::is_none)
            .ok_or_else(unavailable)?;
        let catalog = Arc::new(load()?);
        self.slots.lock()[empty] = Some(Slot {
            key,
            catalog: Arc::clone(&catalog),
        });
        Ok(catalog)
    }
}

static CACHE: Cache = Cache::new();

fn unavailable() -> FactError {
    FactError::FamilyUnavailable((*GATHERING_FAMILY).clone())
}

/// Decode the selected revision's gathering family once per process, or share
/// the immutable catalog another user has prepared.
pub fn prepare(
    data: &SelectedGameData,
    _worker: &mut FamilyPreparation,
) -> Result<Arc<GatherCatalog>, FactError> {
    let revision = data.selected_revision().ok_or_else(unavailable)?;
    CACHE.prepare(Key::of(revision), || {
        let family = embedded(revision).ok_or_else(unavailable)?;
        load(family)
    })
}

/// Return the prepared catalog if it is cached. Never decodes or waits.
pub fn cached(data: &SelectedGameData) -> Option<Arc<GatherCatalog>> {
    let revision = data.selected_revision()?;
    CACHE.lookup(&Key::of(revision))
}

fn load(family: &[u8]) -> Result<GatherCatalog, FactError> {
    wire::decode(family)
}
