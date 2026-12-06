//! Accessors and setters of the option, hook and pack fields.

use super::*;

impl BankSeatArgs {
    /// Return the item names to keep.
    pub fn keep_names(&self) -> &[String] {
        &self.keep_names
    }

    /// Set the item names to keep.
    pub fn set_keep_names(&mut self, keep_names: Vec<String>) {
        self.keep_names = keep_names;
    }

    /// Return the optional timeout.
    pub fn timeout_ms(&self) -> Option<f64> {
        self.timeout_ms
    }

    /// Set the optional timeout.
    pub fn set_timeout_ms(&mut self, timeout_ms: Option<f64>) {
        self.timeout_ms = timeout_ms;
    }

    /// Return the optional snapshot baseline.
    pub fn baseline_generation(&self) -> Option<f64> {
        self.baseline_generation
    }

    /// Set the optional snapshot baseline.
    pub fn set_baseline_generation(&mut self, baseline_generation: Option<f64>) {
        self.baseline_generation = baseline_generation;
    }

    /// Return the optional nearby-bank preference.
    pub fn prefer_nearby(&self) -> Option<bool> {
        self.prefer_nearby
    }

    /// Set the optional nearby-bank preference.
    pub fn set_prefer_nearby(&mut self, prefer_nearby: Option<bool>) {
        self.prefer_nearby = prefer_nearby;
    }

    /// Return the optional nearby-bank radius.
    pub fn nearby_radius(&self) -> Option<f64> {
        self.nearby_radius
    }

    /// Set the optional nearby-bank radius.
    pub fn set_nearby_radius(&mut self, nearby_radius: Option<f64>) {
        self.nearby_radius = nearby_radius;
    }

    /// Return the obstacle names.
    pub fn obstacles(&self) -> &[String] {
        &self.obstacles
    }

    /// Set the obstacle names.
    pub fn set_obstacles(&mut self, obstacles: Vec<String>) {
        self.obstacles = obstacles;
    }

    /// Return the caller's explicit wilderness route permission, if supplied.
    pub fn allow_wilderness(&self) -> Option<bool> {
        self.allow_wilderness
    }

    /// Set the caller's explicit wilderness route permission, if supplied.
    pub fn set_allow_wilderness(&mut self, allow_wilderness: Option<bool>) {
        self.allow_wilderness = allow_wilderness;
    }

    /// Return the optional mage-bank preference.
    pub fn use_mage_bank(&self) -> Option<bool> {
        self.use_mage_bank
    }

    /// Set the optional mage-bank preference.
    pub fn set_use_mage_bank(&mut self, use_mage_bank: Option<bool>) {
        self.use_mage_bank = use_mage_bank;
    }

    /// Return the optional Zanaris-bank preference.
    pub fn use_zanaris_bank(&self) -> Option<bool> {
        self.use_zanaris_bank
    }

    /// Set the optional Zanaris-bank preference.
    pub fn set_use_zanaris_bank(&mut self, use_zanaris_bank: Option<bool>) {
        self.use_zanaris_bank = use_zanaris_bank;
    }

    /// Return whether withdrawals use note mode.
    pub fn note_mode(&self) -> bool {
        self.note_mode
    }

    /// Set whether withdrawals use note mode.
    pub fn set_note_mode(&mut self, note_mode: bool) {
        self.note_mode = note_mode;
    }

    /// Return whether the operation deposits all items.
    pub fn deposit_all(&self) -> bool {
        self.deposit_all
    }

    /// Set whether the operation deposits all items.
    pub fn set_deposit_all(&mut self, deposit_all: bool) {
        self.deposit_all = deposit_all;
    }

    /// Return whether common junk is kept.
    pub fn common_junk(&self) -> bool {
        self.common_junk
    }

    /// Set whether common junk is kept.
    pub fn set_common_junk(&mut self, common_junk: bool) {
        self.common_junk = common_junk;
    }

    /// Return the callback-presence mask.
    pub fn hooks_present(&self) -> u32 {
        self.hooks_present
    }

    /// Set the callback-presence mask.
    pub fn set_hooks_present(&mut self, hooks_present: u32) {
        self.hooks_present = hooks_present;
    }

    /// Return the optional `BackpackReady` expectation.
    pub fn expected_pack(&self) -> Option<&[BankPackRow]> {
        self.expected_pack.as_deref()
    }

    /// Set the optional `BackpackReady` expectation.
    pub fn set_expected_pack(&mut self, expected_pack: Option<Vec<BankPackRow>>) {
        self.expected_pack = expected_pack;
    }

    /// Return the `Sort` category overrides in caller order.
    pub fn category_overrides(&self) -> &[BankCategoryOverride] {
        &self.category_overrides
    }

    /// Set the `Sort` category overrides.
    pub fn set_category_overrides(&mut self, overrides: Vec<BankCategoryOverride>) {
        self.category_overrides = overrides;
    }
}
