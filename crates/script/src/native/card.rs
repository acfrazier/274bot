//! Card preparation, lifecycle and compiled-card records.

use super::*;

/// A registry-prepared card-owned value. Only card preparers can construct it.
pub struct PreparedConfig {
    pub(super) card: CompiledId,
    pub(super) schema: u16,
    pub(super) revision: u64,
    pub(super) bag: Arc<SettingsBag>,
    pub(super) walk_permissions: WalkPermissions,
    pub(super) value: Option<Box<dyn Any + Send + Sync>>,
}

impl PreparedConfig {
    /// Create the typed value returned by a compiled card's registered preparer.
    pub fn new<T: Send + Sync + 'static>(
        card: CompiledId,
        schema: u16,
        revision: u64,
        bag: Arc<SettingsBag>,
        value: T,
    ) -> Arc<Self> {
        let walk_permissions = WalkPermissions::from_bag(card, &bag);
        Arc::new(Self {
            card,
            schema,
            revision,
            bag,
            walk_permissions,
            value: Some(Box::new(value)),
        })
    }

    /// Prepare settings for the fixed card installed by `SlotScript::start_test_script`.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn for_test_script(revision: u64, bag: Arc<SettingsBag>) -> Arc<Self> {
        Self::new(CompiledId("test"), 1, revision, bag, ())
    }

    /// Preserve card metadata while testing a factory's prepared-value type check.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn for_test_card<T: Send + Sync + 'static>(
        card: CompiledId,
        schema: u16,
        revision: u64,
        bag: Arc<SettingsBag>,
        value: T,
    ) -> Arc<Self> {
        Self::new(card, schema, revision, bag, value)
    }

    pub fn card(&self) -> CompiledId {
        self.card
    }
    pub fn schema_version(&self) -> u16 {
        self.schema
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn bag(&self) -> &SettingsBag {
        &self.bag
    }
    pub fn walk_permissions(&self) -> WalkPermissions {
        self.walk_permissions
    }
    pub fn get<T: Send + Sync + 'static>(&self) -> Option<&T> {
        self.value.as_deref()?.downcast_ref()
    }
}

impl Drop for PreparedConfig {
    fn drop(&mut self) {
        // UI, a rejected delivery, or a detached worker may release last; contain destructors at the owner.
        let value = self.value.take();
        if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(value)))
        {
            // A custom panic payload may itself panic when destroyed.
            std::mem::forget(payload);
        }
    }
}

impl std::fmt::Debug for PreparedConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedConfig")
            .field("card", &self.card)
            .field("schema", &self.schema)
            .field("revision", &self.revision)
            .finish_non_exhaustive()
    }
}

pub struct PrepareContext<'a> {
    pub selected: Arc<SelectedGameData>,
    pub revision: ClientRevision,
    pub banks: Arc<api::named_banks::NamedBankFacts>,
    pub families: &'a mut FamilyPreparation,
    pub zones: Option<nav_planner::contract::ZoneTableView<'a>>,
}

pub type PrepareCard =
    fn(&mut PrepareContext<'_>, u64, Arc<SettingsBag>) -> Result<Arc<PreparedConfig>, StartError>;
pub type CreateScript =
    fn(RunKey, Arc<PreparedConfig>, &mut RetainedMemory) -> Result<Box<dyn Script>, StartError>;

/// Static lifecycle hooks of a compiled card; no per-bot state, invoked on the slot's pump thread.
#[derive(Debug, Clone, Copy)]
pub struct CardLifecycle {
    pub on_stop: fn(),
    pub on_reset: fn(),
    pub on_resume: fn(),
    pub on_pause: fn(),
    pub on_hold: fn(bool),
}

#[derive(Debug, Clone, Copy)]
pub struct CompiledCard {
    pub id: CompiledId,
    pub native_kind: request::NativeKind,
    pub name: &'static str,
    pub description: &'static str,
    pub category: &'static str,
    pub schema_version: u16,
    /// Older schema versions this card reads as its own; missing settings take defaults.
    pub reads_schema_versions: &'static [u16],
    pub schema: fn() -> &'static [SettingDef],
    pub per_account_settings: &'static [&'static str],
    pub prepare: PrepareCard,
    pub create: CreateScript,
    pub lifecycle: Option<&'static CardLifecycle>,
}

impl CompiledCard {
    /// Whether saved settings stamped `version` load for this card.
    pub fn reads_saved_schema(&self, version: u16) -> bool {
        version == self.schema_version || self.reads_schema_versions.contains(&version)
    }
}


