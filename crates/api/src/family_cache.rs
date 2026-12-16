//! Process-shared, per-revision memo of one prepared selected-data family.
//!
//! The slot lock is only ever held briefly; `preparing` serializes decodes so
//! the tick-path `cached` lookup never waits behind one. Only successful
//! contents are published: a missing or rejected family is retried by the
//! next caller.

use crate::game_data::SelectedGameData;
use crate::selected::{ClientRevision, FactError, FactKey};
use parking_lot::Mutex;
use std::sync::Arc;

/// The 289 family bytes for `revision`; every other revision embeds none.
#[cfg(all(feature = "embedded-game-data", not(no_local_game_data)))]
pub(crate) fn embedded_289(
    revision: ClientRevision,
    bytes: &'static [u8],
) -> Option<&'static [u8]> {
    match revision {
        ClientRevision::R289 => Some(bytes),
        ClientRevision::R274 | ClientRevision::R377 => None,
    }
}

pub(crate) struct RevisionFamilyCache<T> {
    slots: Mutex<[Option<Arc<T>>; 3]>,
    preparing: Mutex<()>,
}

impl<T> RevisionFamilyCache<T> {
    pub(crate) const fn new() -> Self {
        Self {
            slots: Mutex::new([None, None, None]),
            preparing: Mutex::new(()),
        }
    }

    fn slot(revision: ClientRevision) -> usize {
        match revision {
            ClientRevision::R274 => 0,
            ClientRevision::R289 => 1,
            ClientRevision::R377 => 2,
        }
    }

    fn lookup(&self, revision: ClientRevision) -> Option<Arc<T>> {
        self.slots.lock()[Self::slot(revision)].clone()
    }

    /// The prepared contents if already cached. Never decodes or waits.
    pub(crate) fn cached(&self, data: &SelectedGameData) -> Option<Arc<T>> {
        self.lookup(data.selected_revision()?)
    }

    /// Decode the selected revision's `embedded` bytes once per process, or
    /// share the immutable contents another caller has prepared.
    pub(crate) fn prepare(
        &self,
        data: &SelectedGameData,
        family: &FactKey,
        embedded: fn(ClientRevision) -> Option<&'static [u8]>,
        decode: impl FnOnce(&'static [u8]) -> Result<T, FactError>,
    ) -> Result<Arc<T>, FactError> {
        let unavailable = || FactError::FamilyUnavailable(family.clone());
        let revision = data.selected_revision().ok_or_else(unavailable)?;
        if let Some(hit) = self.lookup(revision) {
            return Ok(hit);
        }
        let _single_flight = self.preparing.lock();
        if let Some(hit) = self.lookup(revision) {
            return Ok(hit);
        }
        let bytes = embedded(revision).ok_or_else(unavailable)?;
        let prepared = Arc::new(decode(bytes)?);
        self.slots.lock()[Self::slot(revision)] = Some(Arc::clone(&prepared));
        Ok(prepared)
    }
}
