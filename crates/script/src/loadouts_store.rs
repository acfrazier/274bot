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

use api::loadout::{CarryEntry, Loadout, WORN_SLOTS};
use api::local_state::{LoadoutOp, StoreVersion};

/// One asynchronous Start readback. Polling never waits for disk or a worker.
/// The slot drops this owner on Stop, so a late result cannot reach another run.
pub trait StartLoadouts: Send {
    fn poll(&mut self) -> Option<Result<crate::local_state::OperatorLoadouts, String>>;
}

/// Compact equipment layout used by the native editor. `None` is a spacer.
pub const WORN_SLOT_LAYOUT: [[Option<&'static str>; 3]; 5] = [
    [None, Some("hat"), None],
    [Some("back"), Some("front"), Some("quiver")],
    [Some("righthand"), Some("torso"), Some("lefthand")],
    [None, Some("legs"), None],
    [Some("hands"), Some("feet"), Some("ring")],
];

pub fn worn_slot_label(slot: &str) -> &'static str {
    match slot {
        "hat" => "Hat",
        "back" => "Cape",
        "front" => "Amulet",
        "righthand" => "Weapon",
        "torso" => "Body",
        "lefthand" => "Shield",
        "legs" => "Legs",
        "hands" => "Hands",
        "feet" => "Feet",
        "ring" => "Ring",
        "quiver" => "Quiver",
        _ => "Slot",
    }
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
        .filter(|old| {
            !origins
                .iter()
                .any(|origin| origin.as_ref() == Some(&old.name))
        })
        .map(|old| LoadoutOp::Remove {
            name: old.name.clone(),
        })
        .collect();
    let mut renames: Vec<(&String, &Loadout)> = rows
        .iter()
        .zip(origins)
        .filter_map(|(row, origin)| {
            origin
                .as_ref()
                .filter(|from| **from != row.name)
                .map(|from| (from, row))
        })
        .collect();
    while !renames.is_empty() {
        let ready = renames
            .iter()
            .position(|(_, row)| !renames.iter().any(|(from, _)| **from == row.name))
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
            .filter(|(row, origin)| match origin {
                None => true,
                Some(from) => {
                    *from == row.name && base.iter().find(|old| old.name == row.name) != Some(*row)
                }
            })
            .map(|(row, _)| LoadoutOp::Upsert(row.clone())),
    );
    ops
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
        let slot = data.and_then(|facts| {
            facts
                .item_by_id(*id)
                .and_then(api::game_data::GameItem::loadout_slot)
                .or_else(|| {
                    facts.items().iter().find_map(|item| {
                        (item.name.as_deref() == Some(trimmed) && !item.is_certificate())
                            .then(|| item.loadout_slot())
                            .flatten()
                    })
                })
        });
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

/// Combo values and identity labels in the same order. Labels fall back to
/// values when the source does not supply a distinct identity string.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ResolvedSettingOptions {
    pub values: Vec<String>,
    pub labels: Vec<String>,
}

impl ResolvedSettingOptions {
    fn from_values(values: Vec<String>) -> Self {
        let labels = values.clone();
        Self { values, labels }
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn label_for<'a>(&'a self, value: &'a str) -> &'a str {
        self.values
            .iter()
            .position(|v| v == value)
            .and_then(|i| self.labels.get(i))
            .map(String::as_str)
            .unwrap_or(value)
    }
}

/// Combo options for a setting: inline `options` win; `optionsFrom: 'loadouts'`
/// pulls names from the store; high-alchemy item specs and generated food
/// options resolve from borrowed selected facts without mutating the schema.
/// Recognized imported catalog tables are a last-resort host metadata lookup.
/// W1c equipment idents resolve from borrowed `equipment_names` facts; `AXES`
/// / `DROP_DB` stay empty. `gather:<skill>` resolves from the selected
/// `gather_resources` slice; named banks, bank locations and cook locations use
/// their typed API catalogues. `gatherer-teleports` combines a literal `Off` with available selected spell facts.
pub fn resolve_setting_options(
    def: &crate::card::SettingDef,
    loadouts: &LoadoutsStore,
    game_data: Option<&api::game_data::SelectedGameData>,
) -> Result<Vec<String>, api::selected::FactError> {
    Ok(resolve_setting_options_with_labels(def, loadouts, game_data)?.values)
}

/// Like [`resolve_setting_options`], with parallel identity labels for UI.
pub fn resolve_setting_options_with_labels(
    def: &crate::card::SettingDef,
    loadouts: &LoadoutsStore,
    game_data: Option<&api::game_data::SelectedGameData>,
) -> Result<ResolvedSettingOptions, api::selected::FactError> {
    let mixed_equipment_options = def.options.last().is_some_and(|s| s == "Other")
        && def.options_from.as_deref().is_some_and(|from| {
            from.split(',')
                .all(|ident| crate::card::w1c_equipment_option_families(ident).is_some())
        });
    if !def.options.is_empty()
        && !mixed_equipment_options
        && !matches!(
            def.options_from.as_deref(),
            Some("named-banks" | "gatherer-teleports")
        )
    {
        return Ok(inline_setting_options(def));
    }
    if def.options_from.as_deref() == Some("loadouts") {
        return Ok(ResolvedSettingOptions::from_values(loadouts.names()));
    }
    if let Some(spec) = def.item_option_spec.as_ref() {
        return Ok(resolve_item_option_spec(spec, game_data));
    }
    if let Some(from) = def.options_from.as_deref() {
        if from
            .split(',')
            .all(|ident| crate::card::w1c_equipment_option_families(ident).is_some())
        {
            let mut resolved = ResolvedSettingOptions::default();
            for family in from.split(',') {
                let part = resolve_w1c_equipment_options(family, game_data);
                resolved.values.extend(part.values);
                resolved.labels.extend(part.labels);
            }
            for literal in &def.options {
                resolved.values.push(literal.clone());
                resolved.labels.push(literal.clone());
            }
            return Ok(resolved);
        }
        if from == "FOOD_OPTIONS" {
            return Ok(resolve_food_options(game_data));
        }
        if from == "gatherer-food" {
            return Ok(resolve_gatherer_food_options(game_data));
        }
        if crate::card::is_revision_fact_option_ident(from) {
            return Ok(resolve_w1c_equipment_options(from, game_data));
        }
        if from == "gather:sites" {
            // Site eligibility depends on the settings bag, owned by frontend-core.
            return Ok(ResolvedSettingOptions::default());
        }
        if let Some(skill) = from.strip_prefix("gather:") {
            return Ok(resolve_gather_options(skill, game_data));
        }
        if from == "named-banks" {
            let mut values = def.options.clone();
            values.extend(
                api::named_banks::bank_catalog()?
                    .iter()
                    .map(|bank| bank.name.to_owned()),
            );
            return Ok(ResolvedSettingOptions::from_values(values));
        }
        if from == "gatherer-teleports" {
            let mut values = def.options.clone();
            if let Some(data) = game_data {
                for spell in data.teleports().iter().filter(|spell| spell.available()) {
                    if !values
                        .iter()
                        .any(|value| value.eq_ignore_ascii_case(&spell.name))
                    {
                        values.push(spell.name.clone());
                    }
                }
            }
            return Ok(ResolvedSettingOptions::from_values(values));
        }
        if let Some(table) = crate::card::catalog_option_table(from)? {
            return Ok(ResolvedSettingOptions::from_values(table.to_vec()));
        }
    }
    Ok(ResolvedSettingOptions::default())
}

fn inline_setting_options(def: &crate::card::SettingDef) -> ResolvedSettingOptions {
    ResolvedSettingOptions {
        values: def.options.clone(),
        labels: if def.option_labels.len() == def.options.len() {
            def.option_labels.clone()
        } else {
            def.options.clone()
        },
    }
}

fn equipment_row_is_selectable(row: &api::game_data::EquipmentNameEntry) -> bool {
    row.disposition == "resolved"
        && row.id.is_some()
        && row
            .alias
            .as_ref()
            .is_some_and(|alias| !alias.trim().is_empty())
}
fn resolve_food_options(
    game_data: Option<&api::game_data::SelectedGameData>,
) -> ResolvedSettingOptions {
    let Some(data) = game_data else {
        return ResolvedSettingOptions::default();
    };
    ResolvedSettingOptions::from_values(
        data.fixed_food_options_best_first()
            .into_iter()
            .map(str::to_string)
            .collect(),
    )
}
fn resolve_gatherer_food_options(
    game_data: Option<&api::game_data::SelectedGameData>,
) -> ResolvedSettingOptions {
    let Some(data) = game_data else {
        return ResolvedSettingOptions::default();
    };
    let mut values = vec![String::new()];
    let mut labels = vec!["None".to_string()];
    for name in data.fixed_food_options_best_first() {
        if !values.iter().any(|value| value.eq_ignore_ascii_case(name)) {
            values.push(name.to_string());
            labels.push(name.to_string());
        }
    }
    ResolvedSettingOptions { values, labels }
}

fn resolve_w1c_equipment_options(
    ident: &str,
    game_data: Option<&api::game_data::SelectedGameData>,
) -> ResolvedSettingOptions {
    let Some(families) = crate::card::w1c_equipment_option_families(ident) else {
        return ResolvedSettingOptions::default();
    };
    let Some(data) = game_data else {
        return ResolvedSettingOptions::default();
    };
    let Some(facts) = data.equipment_names() else {
        return ResolvedSettingOptions::default();
    };
    let mut values = Vec::new();
    let mut labels = Vec::new();
    for family in families {
        let Some(rows) = facts.family(family) else {
            continue;
        };
        for row in rows {
            if !equipment_row_is_selectable(row) {
                continue;
            }
            let key = row.requested_name.clone();
            let label = row
                .selected_name
                .as_deref()
                .filter(|name| !name.is_empty())
                .unwrap_or(&key)
                .to_string();
            values.push(key);
            labels.push(label);
        }
    }
    ResolvedSettingOptions { values, labels }
}

/// Pinned gather options for one skill (`gather:<skill>`): values are the
/// selectable keys (resource keys for woodcutting/mining, grouped keys for
/// fishing) in generator order with parallel display labels. Refused rows stay
/// visible with their admission gap code; Start refuses them. Empty without
/// borrowed selected facts.
fn resolve_gather_options(
    skill: &str,
    game_data: Option<&api::game_data::SelectedGameData>,
) -> ResolvedSettingOptions {
    let Some(data) = game_data else {
        return ResolvedSettingOptions::default();
    };
    let mut values = Vec::new();
    let mut labels = Vec::new();
    for row in data.gather_resources_for(skill) {
        values.push(row.key.clone());
        if row.selectable {
            labels.push(row.label.clone());
        } else if let Some(gap) = row.gap.as_deref() {
            labels.push(format!("{} ({gap})", row.label));
        } else {
            labels.push(row.label.clone());
        }
    }
    ResolvedSettingOptions { values, labels }
}

fn resolve_item_option_spec(
    spec: &crate::card::ItemOptionSpec,
    game_data: Option<&api::game_data::SelectedGameData>,
) -> ResolvedSettingOptions {
    let mut values = spec.prefix.clone();
    let mut labels = spec.prefix.clone();
    let Some(data) = game_data else {
        return ResolvedSettingOptions { values, labels };
    };
    struct Row {
        key: String,
        label: String,
        alch: i32,
    }
    let mut rows = Vec::new();
    for candidate in &spec.candidates {
        let Some(item) = data.item_by_alias(&candidate.key) else {
            continue;
        };
        let Some(name) = item.name.as_deref().filter(|n| !n.is_empty()) else {
            continue;
        };
        let label = candidate
            .label
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(name)
            .to_string();
        let alch = (f64::from(item.cost) * 0.6).floor() as i32;
        rows.push(Row {
            key: candidate.key.clone(),
            label,
            alch,
        });
    }
    if spec.sort_keys_by_label {
        rows.sort_by(|a, b| a.label.cmp(&b.label).then_with(|| a.key.cmp(&b.key)));
    } else {
        rows.sort_by(|a, b| b.alch.cmp(&a.alch).then_with(|| a.label.cmp(&b.label)));
    }
    for row in rows {
        values.push(row.key);
        labels.push(row.label);
    }
    ResolvedSettingOptions { values, labels }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadoutResolutionError {
    NoLoadouts {
        requested: String,
    },
    Unknown {
        requested: String,
        available: Vec<String>,
    },
    Ambiguous {
        requested: String,
        matching: Vec<String>,
        available: Vec<String>,
    },
}

impl std::fmt::Display for LoadoutResolutionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoLoadouts { requested } => write!(
                f,
                "The saved loadout setting {requested:?} cannot select a loadout because no loadouts exist. Available loadouts: []"
            ),
            Self::Unknown {
                requested,
                available,
            } => write!(
                f,
                "The saved loadout setting {requested:?} does not match a loadout. Available loadouts: {available:?}"
            ),
            Self::Ambiguous {
                requested,
                matching,
                available,
            } => write!(
                f,
                "The saved loadout setting {requested:?} is ambiguous after trimming and ignoring ASCII case. Matching loadouts: {matching:?}. Available loadouts: {available:?}"
            ),
        }
    }
}

impl std::error::Error for LoadoutResolutionError {}

/// Resolve the saved script setting without changing exact Quester Path lookup.
/// Exact names win; blank uses the first row; other names need one unique
/// trimmed, ASCII case-insensitive match.
pub fn resolve_script_loadout<'a>(
    rows: &'a [Loadout],
    wanted: &str,
) -> Result<&'a Loadout, LoadoutResolutionError> {
    if rows.is_empty() {
        return Err(LoadoutResolutionError::NoLoadouts {
            requested: wanted.to_string(),
        });
    }

    if let Some(row) = rows.iter().find(|row| row.name == wanted) {
        return Ok(row);
    }
    let trimmed = wanted.trim();
    if trimmed.is_empty() {
        return rows
            .first()
            .ok_or_else(|| LoadoutResolutionError::NoLoadouts {
                requested: wanted.to_string(),
            });
    }
    let mut matching = rows
        .iter()
        .filter(|row| row.name.trim().eq_ignore_ascii_case(trimmed));
    let Some(row) = matching.next() else {
        return Err(LoadoutResolutionError::Unknown {
            requested: wanted.to_string(),
            available: rows.iter().map(|row| row.name.clone()).collect(),
        });
    };
    if matching.next().is_some() {
        return Err(LoadoutResolutionError::Ambiguous {
            requested: wanted.to_string(),
            matching: rows
                .iter()
                .filter(|row| row.name.trim().eq_ignore_ascii_case(trimmed))
                .map(|row| row.name.clone())
                .collect(),
            available: rows.iter().map(|row| row.name.clone()).collect(),
        });
    }
    Ok(row)
}

/// Resolve a configured `loadout` field; scripts without that setting are not
/// made dependent on operator loadouts.
pub fn resolve_script_loadout_setting<'a>(
    rows: &'a [Loadout],
    wanted: Option<&str>,
) -> Result<Option<&'a Loadout>, LoadoutResolutionError> {
    wanted
        .map(|wanted| resolve_script_loadout(rows, wanted))
        .transpose()
}
/// Resolve the compat JS loadout setting. A blank setting keeps the first
/// saved row when one exists, but an empty store means no selection so the
/// script can use its own defaults. Explicit names retain strict resolution.
pub fn resolve_compat_script_loadout_setting<'a>(
    rows: &'a [Loadout],
    wanted: Option<&str>,
) -> Result<Option<&'a Loadout>, LoadoutResolutionError> {
    if rows.is_empty() && wanted.is_some_and(|wanted| wanted.trim().is_empty()) {
        return Ok(None);
    }
    resolve_script_loadout_setting(rows, wanted)
}

/// Exact case-sensitive lookup for Quester Path loadout names.
pub(crate) fn select_loadout<'a>(
    rows: impl IntoIterator<Item = &'a Loadout>,
    wanted: &str,
) -> Option<&'a Loadout> {
    rows.into_iter().find(|row| row.name == wanted)
}

/// Hat-first worn names, then unassigned, after trim and empty filter.
pub fn project_gear<'a, I>(worn: impl Fn(&str) -> Option<&'a str>, unassigned: I) -> Vec<String>
where
    I: IntoIterator<Item = &'a str>,
{
    let mut out = Vec::new();
    for slot in WORN_SLOTS {
        if let Some(item) = worn(slot).map(str::trim).filter(|item| !item.is_empty()) {
            out.push(item.to_string());
        }
    }
    for item in unassigned {
        let item = item.trim();
        if !item.is_empty() {
            out.push(item.to_string());
        }
    }
    out
}

/// Trimmed righthand, otherwise the caller fallback (including empty).
pub fn project_weapon(righthand: Option<&str>, fallback: Option<&str>) -> Option<String> {
    if let Some(name) = righthand.map(str::trim).filter(|name| !name.is_empty()) {
        return Some(name.to_string());
    }
    fallback.map(str::to_string)
}

/// One carry row after trim. Empty item names are dropped.
pub fn carry_entry(item: &str, qty: u32) -> Option<CarryEntry> {
    let item = item.trim();
    if item.is_empty() {
        None
    } else {
        Some(CarryEntry::new(item, qty))
    }
}

pub fn gear_of(loadout: &serde_json::Value) -> Vec<String> {
    if loadout.is_null() {
        return Vec::new();
    }
    let worn = loadout.get("worn").and_then(|v| v.as_object());
    let unassigned = loadout
        .get("unassigned")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(|row| row.as_str());
    project_gear(
        |slot| worn.and_then(|map| map.get(slot).and_then(|v| v.as_str())),
        unassigned,
    )
}

pub fn supplies_of(loadout: &serde_json::Value) -> Vec<CarryEntry> {
    if loadout.is_null() {
        return Vec::new();
    }
    loadout
        .get("carry")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let item = row.get("item").and_then(|v| v.as_str())?;
            let qty = row
                .get("qty")
                .and_then(|v| v.as_u64())
                .filter(|n| *n > 0)
                .unwrap_or(1) as u32;
            carry_entry(item, qty)
        })
        .collect()
}

pub fn weapon_of(loadout: &serde_json::Value, fallback: Option<&str>) -> serde_json::Value {
    match project_weapon(
        loadout
            .get("worn")
            .and_then(|v| v.get("righthand"))
            .and_then(|v| v.as_str()),
        fallback,
    ) {
        Some(name) => serde_json::Value::String(name),
        None => serde_json::Value::Null,
    }
}
