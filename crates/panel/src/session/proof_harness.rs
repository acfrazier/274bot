//! Proof-harness entry points: catalog/pair core toggles, memory override
//! and the external (JS) loader controls.

use super::*;

impl Session {
    /// Enable full-core proof only for the dedicated catalog_watch entry.
    pub fn set_catalog_core_enabled(&mut self, enabled: bool) {
        self.catalog_core_enabled = enabled;
    }

    #[cfg(test)]
    pub fn install_catalog_core_watch(&self, watch: Option<host_play::catalog_core::CoreWatch>) {
        *self
            .catalog_core_watch
            .lock()
            .expect("catalog_core_watch lock is never poisoned") = watch.clone();
        self.core
            .live_runner()
            .install_catalog_watch_for_test(watch);
    }

    #[cfg(test)]
    pub fn install_paired_core_watch(&self, watch: Option<host_play::paired_core::PairWatch>) {
        self.core.live_runner().install_pair_watch_for_test(watch);
    }

    /// Apply a session-only memory choice to every slot, including companions.
    pub fn set_memory_override(&mut self, memory_override: Option<bool>) {
        self.memory_override = memory_override;
    }

    /// Enable pair proof only for the dedicated pair_watch entry.
    pub fn set_pair_core_enabled(&mut self, enabled: bool) {
        self.pair_core_enabled = enabled;
    }

    #[cfg(feature = "js")]
    pub fn set_external_core_enabled(&mut self, enabled: bool) {
        self.external_core_enabled = enabled;
    }

    #[cfg(feature = "js")]
    pub fn external_core_enabled(&self) -> bool {
        self.external_core_enabled
    }

    #[cfg(feature = "js")]
    pub fn set_external_ts(&mut self, path: Option<PathBuf>) {
        self.external_ts = path;
    }

    #[cfg(all(test, feature = "js"))]
    pub fn external_core_watch(&self) -> Option<host_play::external_loader::ExternalWatch> {
        self.external_core_watch
            .lock()
            .expect("external_core_watch lock is never poisoned")
            .clone()
    }

    #[cfg(all(test, feature = "js"))]
    pub fn pump_external_loader(&mut self) {
        self.core.pump_live_external_loader(
            &mut self.scripts,
            &mut self.script_sel,
            &self.statuses,
            Instant::now(),
        );
    }
}
