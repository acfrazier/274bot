//! The operator's loadout rows: the store wrapper the front ends read and
//! the command seam writes, why a store refused, and why a row left the
//! form unchanged.

use std::sync::Arc;

use api::loadout::Loadout;
use host_play::local_state::LocalStateService;

/// Why the loadout store could not be reloaded or saved: the store's own
/// sentence, which the editors show after "Save failed: ", under the kind of
/// refusal it was.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("{sentence}")]
pub struct LoadoutsError {
    kind: LoadoutsErrorKind,
    sentence: String,
}

/// The kind of a [`LoadoutsError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadoutsErrorKind {
    /// The rows have nowhere to load from or save to (a list that only
    /// feeds a setting's options, a test).
    NotBound,
    /// The store could not be read.
    Load,
    /// The last load failed and still stands, so a save would write over
    /// rows the form never saw: nothing was saved.
    NotLoaded,
    /// Another writer changed the store after the rows loaded: the rest of
    /// the save was not written.
    Conflict,
    /// The store failed or refused the write, or did not settle it in time.
    Write,
}

/// What `script::LoadoutsStore` says when it refuses, which it reports as
/// text. The kind of a refusal is read off these here and nowhere else; the
/// tests pin each against the real store.
const STORE_NOT_BOUND: &str = "loadouts are not bound to the local-state service";
const STORE_NOT_LOADED: &str = "the loadouts did not load (";
const STORE_CONFLICT: &str = "; the loadouts changed since this list was loaded";

impl LoadoutsError {
    fn new(kind: LoadoutsErrorKind, sentence: String) -> Self {
        Self { kind, sentence }
    }

    /// The kind of refusal.
    pub fn kind(&self) -> LoadoutsErrorKind {
        self.kind
    }

    /// The refusal of a reload (which only the test fixtures make).
    #[cfg(any(test, feature = "test-support"))]
    fn of_reload(sentence: String) -> Self {
        if sentence == STORE_NOT_BOUND {
            Self::new(LoadoutsErrorKind::NotBound, sentence)
        } else {
            Self::new(LoadoutsErrorKind::Load, sentence)
        }
    }

    /// The refusal of a save.
    fn of_save(sentence: String) -> Self {
        let kind = if sentence == STORE_NOT_BOUND {
            LoadoutsErrorKind::NotBound
        } else if sentence.starts_with(STORE_NOT_LOADED) {
            LoadoutsErrorKind::NotLoaded
        } else if sentence.contains(STORE_CONFLICT) {
            LoadoutsErrorKind::Conflict
        } else {
            LoadoutsErrorKind::Write
        };
        Self::new(kind, sentence)
    }
}

/// The operator's loadout rows: loaded from the operator store, edited in
/// place and written back by the loadout rows of the command seam. A front
/// end reads them here; the form in [`super::form`] is what it lends to
/// [`crate::OperatorSession::submit`].
#[derive(Default)]
pub struct Loadouts(Box<script::LoadoutsStore>);

impl Loadouts {
    /// The rows of the operator loadout store of `service`, loaded now. A
    /// failed load leaves the list empty and keeps the reason
    /// ([`Self::load_error`]); saves then refuse.
    pub fn operator(service: &Arc<LocalStateService>) -> Self {
        Self(Box::new(script::LoadoutsStore::over(Arc::new(
            service.operator_loadouts(),
        ))))
    }

    /// The rows of the operator loadout store of `core`'s bound process
    /// state (see [`Self::operator`]).
    pub fn operator_of<Io>(core: &crate::OperatorSession<Io>) -> Self {
        let service = core
            .local_state()
            .expect("the session's local state is bound before its loadouts open");
        Self::operator(service)
    }

    /// Rows with nowhere to save them (a setting's option list, a test):
    /// saving refuses.
    pub fn detached(loadouts: Vec<Loadout>) -> Self {
        Self(Box::new(script::LoadoutsStore::detached(loadouts)))
    }

    pub(crate) fn store(&self) -> &script::LoadoutsStore {
        &self.0
    }

    /// Why the last load failed, while it stands.
    pub fn load_error(&self) -> Option<&str> {
        self.0.load_error()
    }

    /// The rows, in store order.
    pub fn loadouts(&self) -> &[Loadout] {
        self.0.loadouts()
    }

    /// The row names, in store order.
    pub fn names(&self) -> Vec<String> {
        self.0.names()
    }

    /// The row named `name`.
    pub fn get(&self, name: &str) -> Option<&Loadout> {
        self.0.get(name)
    }

    /// Drop unsaved edits.
    pub(crate) fn discard(&mut self) {
        self.0.discard();
    }

    /// Add `loadout`, or replace the row with its name.
    pub(crate) fn upsert(&mut self, loadout: Loadout) {
        self.0.upsert(loadout);
    }

    /// Replace the row at `index`, including renames; `false` (nothing
    /// changes) when `index` is out of range or the new name is taken.
    pub(crate) fn replace_at(&mut self, index: usize, loadout: Loadout) -> bool {
        self.0.replace_at(index, loadout)
    }

    /// Remove the row named `name`.
    pub(crate) fn remove(&mut self, name: &str) -> bool {
        self.0.remove(name)
    }

    /// Whether the rows hold unsaved edits.
    pub fn is_dirty(&self) -> bool {
        self.0.is_dirty()
    }

    /// Write the rows' edits through the store.
    pub(crate) fn save(&mut self) -> Result<(), LoadoutsError> {
        self.0.save().map_err(LoadoutsError::of_save)
    }
}

/// Fixtures for tests that need rows another writer, or an earlier session,
/// already wrote: the rows' edits and their write, which the product only
/// makes through the loadout rows of the command seam.
#[cfg(any(test, feature = "test-support"))]
impl Loadouts {
    /// Add `loadout`, or replace the row with its name.
    pub fn upsert_for_test(&mut self, loadout: Loadout) {
        self.upsert(loadout);
    }

    /// Remove the row named `name`.
    pub fn remove_for_test(&mut self, name: &str) -> bool {
        self.remove(name)
    }

    /// Write the rows' edits through the store.
    pub fn save_for_test(&mut self) -> Result<(), LoadoutsError> {
        self.save()
    }

    /// Read the rows again from the store, dropping unsaved edits.
    pub fn reload_for_test(&mut self) -> Result<(), LoadoutsError> {
        self.0.reload().map_err(LoadoutsError::of_reload)
    }
}

/// Why a loadout row left the form unchanged or rolled it back.
#[derive(Debug)]
pub(crate) enum Refused {
    /// There is no draft for the row to commit.
    NoDraft,
    /// No loadout is selected for the row to act on.
    NothingSelected,
    /// The draft cannot be saved (a blank name, a name another row has):
    /// nothing was written, and the status line says why.
    Invalid,
    /// The write failed: its edits were dropped, the draft is kept.
    WriteFailed(LoadoutsError),
}
