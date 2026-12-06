//! The operator-session seam: live methods the front ends call on
//! `OperatorSession`.
use std::time::Duration;

#[cfg(feature = "js")]
use std::path::Path;
#[cfg(feature = "js")]
use std::time::Instant;

#[cfg(feature = "js")]
use super::shots::{materialize_external_loader_source, resolve_external_loader_source};
use super::{CoreWitnesses, LiveCoreMode, Runner, Scenario};
use crate::OperatorSession;

impl<Io> OperatorSession<Io> {
    /// Validate and retain the selected live core-witness mode.
    pub fn resolve_live_core(
        &self,
        scenario_name: &str,
        profile_count: usize,
        catalog_enabled: bool,
        pair_enabled: bool,
    ) -> Result<LiveCoreMode, String> {
        self.live_runner().resolve_core(
            scenario_name,
            profile_count,
            CoreWitnesses {
                catalog_enabled,
                pair_enabled,
            },
        )
    }

    /// Configure the retained witness mode against the current Play.
    pub fn configure_live_core(&self, names: &[String]) -> Result<(), String> {
        let play = self
            .play()
            .ok_or_else(|| "live core watch needs the unlocked play".to_string())?;
        self.live_runner().configure_core(play, names)
    }

    /// Build a scenario runner with the current Play's world and diagnostics.
    pub fn live_scenario_runner(
        &self,
        scenario: Scenario,
        names: &[String],
        host: &str,
        port: u16,
        budget: Option<Duration>,
    ) -> Runner {
        let world = self.play().and_then(|play| play.world());
        let mut runner = Runner::with_world(scenario, world);
        runner.configure_for_play(self, host, port);
        runner.set_live_names(names);
        if let Some(budget) = budget {
            runner.set_deadline(budget);
        }
        runner
    }
    #[cfg(feature = "js")]
    /// Resolve, freeze, and arm the external-loader source for one account.
    pub fn configure_live_external_loader(
        &self,
        account: String,
        source: Option<&Path>,
    ) -> Result<(), String> {
        let source = resolve_external_loader_source(source)?;
        let owned = materialize_external_loader_source(&source)?;
        self.live_runner().configure_external_loader(account, owned);
        Ok(())
    }

    #[cfg(feature = "js")]
    /// Pump one pending external-loader proof operation.
    pub fn pump_live_external_loader(
        &mut self,
        scripts: &mut crate::Scripts,
        selection: &mut Option<crate::scripts::ScriptChoice>,
        statuses: &crate::StatusBuf,
        now: Instant,
    ) {
        let runner = self.live_runner().share();
        runner.pump_external_loader(scripts, self, selection, statuses, now);
    }

    /// Prepare the headed stress-wall profiles before their slots spawn.
    pub fn prepare_live_stress_profiles(&mut self, entries: &[(String, String)], full_rate: bool) {
        for (index, (name, _)) in entries.iter().enumerate() {
            if let Some(mut profile) = self.vault().and_then(|vault| vault.get(name)).cloned() {
                profile.settings.lowmem = true;
                profile.settings.raster = if full_rate || index == 0 {
                    vault::RasterMode::Gpu
                } else {
                    vault::RasterMode::Off
                };
                let _ = self.save_profile(profile, crate::ArmMirror::none(), "stress");
            }
        }
    }

    /// Observe the scenario-named clean-stop receipt for one profile.
    /// Match a clean natural stop to the execution retained by the scenario
    /// table, not to lifecycle text from an arbitrary slot generation.
    pub fn live_script_self_stop_observed(&self, profile: &str, needle: &str) -> bool {
        self.live_runner().table_self_stop_observed(profile, needle)
    }

    /// Copy lifecycle receipt details for the TUI's optional failure trace.
    pub fn live_script_lifecycle_debug(&self, profile: &str) -> Option<String> {
        let receipt = self.play()?.script_lifecycle_receipt(profile)?;
        Some(format!(
            "generation={} state={:?} tick={} reason={:?}",
            receipt.runtime_generation, receipt.state, receipt.tick, receipt.reason
        ))
    }
}
