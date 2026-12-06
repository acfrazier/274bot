//! Operator loadouts persisted by the process local-state service.
//!
//! Wire shape is `{ name, worn: {slot: name}, carry: [{item, qty}], unassigned? }`.
//! Legacy `{ worn: [name], carry: [name] }` files are read without guessing
//! slots or dropping items. `optionsFrom: 'loadouts'` fills setting combos
//! from [`LoadoutsStore::names`]. The neutral values (`Loadout`,
//! `CarryEntry`, the worn-slot table) live in `api::loadout`; this module
//! keeps the frontends' form editor and the behaviour helpers.
//!
//! The form reads and writes nothing itself: it loads from and saves
//! through a [`LoadoutsBacking`], which the composition root binds to the
//! process local-state service (T5.2), so a form save and a slot's lease go
//! through one writer. A save is a list of typed edits against the version
//! the form loaded: an edit made meanwhile by another writer is a conflict,
//! never overwritten. A renamed row is one [`LoadoutOp::Rename`], so it
//! keeps its place and is never removed in one write and re-added in
//! another. Slots and native cards read operator loadouts through the
//! same service ([`crate::local_state::SlotState`]).

use std::collections::BTreeMap;
use std::sync::Arc;

use api::loadout::{CarryEntry, Loadout, WornSlot};
use api::local_state::{LoadoutOp, StoreVersion};

mod options;
mod projection;
mod resolution;

pub use options::*;
pub use projection::*;
pub use resolution::*;

/// One asynchronous Start readback. Polling never waits for disk or a worker.
/// The slot drops this owner on Stop, so a late result cannot reach another run.
pub trait StartLoadouts: Send {
    fn poll(&mut self) -> Option<Result<crate::local_state::OperatorLoadouts, String>>;
}

/// The operator loadouts at one store version: what a form loads, and what
/// the store holds after each save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadoutsBaseline {
    pub rows: Vec<Loadout>,
    pub version: StoreVersion,
}

/// Why a form's save did not land whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadoutsSaveError {
    /// Another writer changed the store after the form loaded it: what was
    /// left of the save was not written. `latest` is what the store holds
    /// now.
    Conflict {
        latest: LoadoutsBaseline,
        reason: String,
    },
    /// The store refused or failed the write, or did not settle it in time.
    Failed(String),
}

/// Where a frontend's loadout form loads from and saves to: the process
/// local-state service, bound by the composition root (host-play
/// implements it). Both calls block, bounded, on an operator action, as
/// the old file read and write did.
pub trait LoadoutsBacking: Send + Sync {
    /// The rows as the store holds them now, read again from their file.
    fn load(&self) -> Result<LoadoutsBaseline, String>;

    /// Apply `ops` in order, the first expecting the store at `expected`
    /// and each later one at the version the one before committed, waiting
    /// until each is durable. What the store holds after the last.
    fn commit(
        &self,
        ops: Vec<LoadoutOp>,
        expected: StoreVersion,
    ) -> Result<LoadoutsBaseline, LoadoutsSaveError>;
}

/// The operator's loadout list as a form edits it.
pub struct LoadoutsStore {
    backing: Option<Arc<dyn LoadoutsBacking>>,
    loadouts: Vec<Loadout>,
    /// For each row of `loadouts`, the name of the `base` row it edits
    /// (`None` for a row the form added): a row whose name differs from
    /// its origin is a rename of that row.
    origins: Vec<Option<String>>,
    /// What the store held at `version` when this form last loaded or
    /// saved: a save writes the difference from it.
    base: Vec<Loadout>,
    version: StoreVersion,
    dirty: bool,
    /// Why the last load failed, while it stands.
    load_error: Option<String>,
}

impl Default for LoadoutsStore {
    fn default() -> Self {
        Self::detached(Vec::new())
    }
}

impl LoadoutsStore {
    /// The form over `backing`, loaded from it now. A failed load leaves
    /// the form empty, keeps the reason ([`Self::load_error`]), and the
    /// store refuses saves into a file it refused to read.
    pub fn over(backing: Arc<dyn LoadoutsBacking>) -> Self {
        let mut store = Self {
            backing: Some(backing),
            ..Self::detached(Vec::new())
        };
        if let Err(error) = store.reload() {
            store.load_error = Some(error);
        }
        store
    }

    /// Rows with nowhere to save them (a setting's option list, a test):
    /// [`Self::save`] refuses.
    pub fn detached(loadouts: Vec<Loadout>) -> Self {
        Self {
            backing: None,
            origins: origins_of(&loadouts),
            base: loadouts.clone(),
            loadouts,
            version: StoreVersion::INITIAL,
            dirty: false,
            load_error: None,
        }
    }

    /// Read the rows again from the store, dropping unsaved edits.
    pub fn reload(&mut self) -> Result<(), String> {
        let Some(backing) = &self.backing else {
            return Err(NOT_BOUND.into());
        };
        let loaded = backing.load()?;
        self.adopt(loaded);
        self.load_error = None;
        Ok(())
    }

    /// Why the last load failed, while it stands.
    pub fn load_error(&self) -> Option<&str> {
        self.load_error.as_deref()
    }

    pub fn loadouts(&self) -> &[Loadout] {
        &self.loadouts
    }

    pub fn names(&self) -> Vec<String> {
        self.loadouts.iter().map(|l| l.name.clone()).collect()
    }

    pub fn get(&self, name: &str) -> Option<&Loadout> {
        self.loadouts.iter().find(|l| l.name == name)
    }

    pub fn snapshot(&self) -> Vec<Loadout> {
        self.loadouts.clone()
    }

    /// Drop unsaved edits: the rows return to what the store held when
    /// this form last loaded or saved.
    pub fn discard(&mut self) {
        self.loadouts = self.base.clone();
        self.origins = origins_of(&self.base);
        self.dirty = false;
    }

    pub fn upsert(&mut self, loadout: Loadout) {
        self.dirty = true;
        if let Some(existing) = self.loadouts.iter_mut().find(|l| l.name == loadout.name) {
            *existing = loadout;
        } else {
            self.loadouts.push(loadout);
            self.origins.push(None);
        }
    }

    /// Replace the loadout at `index`, including renames (does not key on
    /// name): the row keeps its place, and a save writes a rename as one
    /// edit. Refused (`false`, nothing changes) when `index` is out of
    /// range or another row already has the new name: rows are keyed by
    /// name in the store, so saving that rename would replace the other row.
    pub fn replace_at(&mut self, index: usize, loadout: Loadout) -> bool {
        if index >= self.loadouts.len()
            || self
                .loadouts
                .iter()
                .enumerate()
                .any(|(at, row)| at != index && row.name == loadout.name)
        {
            return false;
        }
        self.dirty = true;
        self.loadouts[index] = loadout;
        true
    }

    pub fn remove(&mut self, name: &str) -> bool {
        let Some(index) = self.loadouts.iter().position(|l| l.name == name) else {
            return false;
        };
        self.loadouts.remove(index);
        self.origins.remove(index);
        self.dirty = true;
        true
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Write the form's edits through the store: one typed edit per row
    /// added, changed, renamed or removed since the form loaded, each
    /// expecting the version the one before left, and each durable before
    /// this returns. A rename is one edit that replaces the row where it
    /// stands, so a failed save never leaves the store without the row
    /// under either name, and a renamed row keeps its place. On success the
    /// form holds what the store holds. When another writer changed the
    /// store first, nothing more is written and the conflict is the error;
    /// the form then holds what the store holds now with its own edits
    /// applied on top (save again to retry them against it, or
    /// [`Self::discard`] them), so a retry never removes the other writer's
    /// rows. A rename whose row the other writer removed, or whose new name
    /// it took, is not applied, and the error says so. While a load
    /// error stands, every save refuses and writes nothing. The form
    /// never saw the saved rows, so a save from it could replace a
    /// row it never saw. This is the only call that writes to the
    /// backing, so the refusal covers adds, renames and removals.
    pub fn save(&mut self) -> Result<(), String> {
        if let Some(error) = &self.load_error {
            return Err(format!(
                "the loadouts did not load ({error}), so nothing was saved"
            ));
        }
        if !self.dirty {
            return Ok(());
        }
        let Some(backing) = self.backing.clone() else {
            return Err(NOT_BOUND.into());
        };
        let ops = edits_between(&self.base, &self.loadouts, &self.origins);
        if ops.is_empty() {
            self.dirty = false;
            return Ok(());
        }
        match backing.commit(ops.clone(), self.version) {
            Ok(after) => {
                self.adopt(after);
                Ok(())
            }
            Err(LoadoutsSaveError::Conflict { latest, reason }) => {
                let notes = self.replay(latest, &ops);
                let mut error = format!(
                    "{reason}; the loadouts changed since this list was loaded, so the rest \
                     was not written"
                );
                for note in notes {
                    error.push_str("; ");
                    error.push_str(&note);
                }
                Err(error)
            }
            Err(LoadoutsSaveError::Failed(reason)) => Err(reason),
        }
    }

    fn adopt(&mut self, baseline: LoadoutsBaseline) {
        self.origins = origins_of(&baseline.rows);
        self.base.clone_from(&baseline.rows);
        self.loadouts = baseline.rows;
        self.version = baseline.version;
        self.dirty = false;
    }

    /// Hold `latest` with `ops` applied the way the store applies them (an
    /// upsert replaces the row of its name or appends, a removal drops that
    /// name, a rename replaces its row in place), keeping the form dirty.
    /// A rename the store would refuse is left out; what it says about each
    /// is returned.
    fn replay(&mut self, latest: LoadoutsBaseline, ops: &[LoadoutOp]) -> Vec<String> {
        self.origins = origins_of(&latest.rows);
        self.loadouts = latest.rows.clone();
        self.base = latest.rows;
        self.version = latest.version;
        let mut notes = Vec::new();
        for op in ops {
            match op {
                LoadoutOp::Upsert(row) => self.upsert(row.clone()),
                LoadoutOp::Remove { name } => {
                    self.remove(name);
                }
                LoadoutOp::Rename { from, loadout } => {
                    match self.loadouts.iter().position(|row| row.name == *from) {
                        None => notes.push(format!(
                            "\"{from}\" is no longer saved, so renaming it to \"{}\" was not \
                             kept",
                            loadout.name
                        )),
                        Some(index) => {
                            if !self.replace_at(index, loadout.clone()) {
                                notes.push(format!(
                                    "A loadout named \"{}\" already exists.",
                                    loadout.name
                                ));
                            }
                        }
                    }
                }
            }
        }
        self.dirty = true;
        notes
    }
}

fn origins_of(rows: &[Loadout]) -> Vec<Option<String>> {
    rows.iter().map(|row| Some(row.name.clone())).collect()
}

const NOT_BOUND: &str = "loadouts are not bound to the local-state service";

/// The typed edits that turn `base` into `rows` (each row of `rows` from
/// the `base` row named by its `origins` entry, or new): a removal for each
/// base row no row comes from, then a rename for each row whose name
/// differs from its origin's, then an upsert for each row added or
/// changed, in `rows` order. A rename onto a name another rename frees
/// goes after that one; a cycle of renames is left in order, and the store
/// refuses its first (names key the rows).
fn edits_between(base: &[Loadout], rows: &[Loadout], origins: &[Option<String>]) -> Vec<LoadoutOp> {
    let mut ops: Vec<LoadoutOp> = base
        .iter()
        .filter(|old| !is_origin(origins, &old.name))
        .map(|old| LoadoutOp::Remove {
            name: old.name.clone(),
        })
        .collect();
    let mut renames: Vec<(&String, &Loadout)> = rows
        .iter()
        .zip(origins)
        .filter_map(|(row, origin)| rename_of(row, origin))
        .collect();
    while !renames.is_empty() {
        let ready = renames
            .iter()
            .position(|(_, row)| !is_pending_source(&renames, &row.name))
            .unwrap_or(0);
        let (from, row) = renames.remove(ready);
        ops.push(LoadoutOp::Rename {
            from: from.clone(),
            loadout: row.clone(),
        });
    }
    ops.extend(
        rows.iter()
            .zip(origins)
            .filter(|(row, origin)| upsert_needed(base, row, origin))
            .map(|(row, _)| LoadoutOp::Upsert(row.clone())),
    );
    ops
}

/// Whether some base row's name is the origin of a row `origin` names.
fn is_origin(origins: &[Option<String>], name: &str) -> bool {
    origins.iter().any(|origin| origin.as_deref() == Some(name))
}

/// The rename a row makes: its origin's name when that differs from the row's.
fn rename_of<'a>(
    row: &'a Loadout,
    origin: &'a Option<String>,
) -> Option<(&'a String, &'a Loadout)> {
    origin
        .as_ref()
        .filter(|from| **from != row.name)
        .map(|from| (from, row))
}

/// Whether a pending rename still starts from `name`, so `name` is not free yet.
fn is_pending_source(renames: &[(&String, &Loadout)], name: &str) -> bool {
    renames.iter().any(|(from, _)| from.as_str() == name)
}

/// Whether a row is written: it is new, or it keeps its name and changed.
fn upsert_needed(base: &[Loadout], row: &Loadout, origin: &Option<String>) -> bool {
    match origin {
        None => true,
        Some(from) => {
            *from == row.name && base.iter().find(|old| old.name == row.name) != Some(row)
        }
    }
}

pub fn unique_loadout_name(existing: &[Loadout], base: &str) -> String {
    let taken: Vec<String> = existing
        .iter()
        .map(|l| l.name.to_ascii_lowercase())
        .collect();
    if !taken.iter().any(|n| n == &base.to_ascii_lowercase()) {
        return base.to_string();
    }
    for n in 2.. {
        let candidate = format!("{base} {n}");
        if !taken
            .iter()
            .any(|name| name == &candidate.to_ascii_lowercase())
        {
            return candidate;
        }
    }
    base.to_string()
}

/// Copy observed equipment into worn slots. Supplies are left unchanged.
/// Unknown slot identity is retained as unassigned gear.
pub fn copy_equipment_preserving_supplies(
    loadout: &mut Loadout,
    items: &[(String, i32)],
    data: Option<&api::game_data::SelectedGameData>,
) {
    let mut worn = BTreeMap::new();
    let mut unassigned = Vec::new();
    for (name, id) in items {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            continue;
        }
        let slot = observed_slot(data, *id, trimmed);
        match slot {
            Some(slot) if !worn.contains_key(slot) => {
                worn.insert(slot.to_string(), trimmed.to_string());
            }
            _ => unassigned.push(trimmed.to_string()),
        }
    }
    loadout.worn = worn;
    loadout.unassigned = unassigned;
}

/// The worn slot of an observed item: the slot of its id when the facts know
/// that id, else the slot of a non-certificate item with that name.
fn observed_slot(
    data: Option<&api::game_data::SelectedGameData>,
    id: i32,
    name: &str,
) -> Option<&'static str> {
    let facts = data?;
    facts
        .item_by_id(id)
        .and_then(api::game_data::GameItem::loadout_slot)
        .or_else(|| named_item_slot(facts, name))
}

/// The worn slot of the first non-certificate item called `name`.
fn named_item_slot(facts: &api::game_data::SelectedGameData, name: &str) -> Option<&'static str> {
    facts.items().iter().find_map(|item| {
        if item.name.as_deref() == Some(name) && !item.is_certificate() {
            item.loadout_slot()
        } else {
            None
        }
    })
}
