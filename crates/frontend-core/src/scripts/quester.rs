use std::sync::Arc;

use crate::session::OperatorSession;

use super::prestart_zones;
use super::util::sel_from_assignment;
use super::{CompiledCardId, QuesterStartZones, ScriptChoice, Scripts};

impl Scripts {
    /// Refresh the Quester start-zone cache from the focused profile's durable
    /// state.
    pub fn refresh_quester_start_zones<Io>(
        &mut self,
        core: &OperatorSession<Io>,
        profile: Option<&str>,
    ) -> bool {
        let generation = core.profiles_generation();
        let Some(profile) = profile else {
            return self.quester_start_zone_cache.update_unavailable(
                crate::selection::ProfileIdentity::synthetic("quester-no-focused-profile"),
                generation,
                "Quester settings are unavailable without a focused profile",
            );
        };
        let identity = core.profile_identity_or_synthetic(profile);
        if self
            .quester_start_zone_cache
            .settings_match(identity, generation)
        {
            return self.quester_start_zone_cache.refresh_registry();
        }
        let settings = self
            .compiled_bag(core, profile, CompiledCardId::QUESTER)
            .map_err(|error| format!("Quester settings are unavailable: {error}"));
        self.quester_start_zone_cache
            .update_settings(identity, generation, settings)
    }

    /// Clear a previously selected Quester disclosure.
    pub fn clear_quester_start_zones(&mut self) -> bool {
        self.quester_start_zone_cache.clear()
    }

    /// The cached selected queue disclosure, or its explicit failure.
    pub fn quester_start_zone_view(&self) -> Option<Result<&QuesterStartZones, &str>> {
        self.quester_start_zone_cache.view()
    }

    /// Share the immutable versioned disclosure with a front end.
    pub fn shared_quester_start_zone_view(&self) -> Option<Arc<Result<QuesterStartZones, String>>> {
        self.quester_start_zone_cache.shared_view()
    }

    /// Freeze the declaration list for one card and profile in a fleet plan.
    pub(crate) fn quester_start_zones_for_card<Io>(
        &self,
        core: &OperatorSession<Io>,
        profile: &str,
        card: Option<&ScriptChoice>,
        registry: &script::quester::registry::PathRegistry,
    ) -> Result<Option<QuesterStartZones>, String> {
        let is_quester = card.map_or_else(
            || Self::assignment_is_quester(core, profile),
            |card| card.compiled_id() == Some(CompiledCardId::QUESTER),
        );
        if !is_quester {
            return Ok(None);
        }
        let settings = self
            .compiled_bag(core, profile, CompiledCardId::QUESTER)
            .map_err(|error| format!("Quester settings are unavailable: {error}"))?;
        prestart_zones::resolve_selected_zones(registry, &settings).map(Some)
    }

    fn assignment_is_quester<Io>(core: &OperatorSession<Io>, profile: &str) -> bool {
        Self::assignment(core, profile)
            .and_then(|assignment| sel_from_assignment(&assignment))
            .is_some_and(|selection| {
                matches!(selection, script::ScriptSel::Compiled(id) if id.0 == "Quester")
            })
    }
}
