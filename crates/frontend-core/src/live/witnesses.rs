//! Core-witness resolution and the proof-gate decisions a live run makes.
use std::time::{Duration, Instant};

use super::{
    LiveCoreMode, LiveTimingView, PassHold, PassHoldKind, ProofGate, ProofGateKind, RunnerHandle,
    RunnerStatus, WatchDecision,
};

/// The catalog and pair witness selection for one [`RunnerHandle::resolve_core`]
/// call, so the two flags never travel as loose booleans.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoreWitnesses {
    /// Select the catalog-core witness.
    pub catalog_enabled: bool,
    /// Select the paired-core witness.
    pub pair_enabled: bool,
}

/// The catalog-core and pair-witness methods of a runner handle.
impl RunnerHandle {
    /// Validate and retain the core-witness selection for this run.
    pub fn resolve_core(
        &self,
        scenario_name: &str,
        profile_count: usize,
        witnesses: CoreWitnesses,
    ) -> Result<LiveCoreMode, String> {
        let mode = host_play::live_gate::LiveCore::resolve(
            scenario_name,
            profile_count,
            witnesses.catalog_enabled,
            witnesses.pair_enabled,
        )?;
        let view = match mode {
            host_play::live_gate::LiveCore::Off => LiveCoreMode::Off,
            host_play::live_gate::LiveCore::Catalog(_) => LiveCoreMode::Catalog,
            host_play::live_gate::LiveCore::Pair(_) => LiveCoreMode::Pair,
        };
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .core_mode = Some(mode);
        Ok(view)
    }

    pub(crate) fn configure_core(
        &self,
        play: &host_play::Play,
        names: &[String],
    ) -> Result<(), String> {
        let mut state = self.0.lock().expect("live harness state lock poisoned");
        let mode = state
            .core_mode
            .ok_or_else(|| "live core mode was not resolved".to_string())?;
        mode.configure(play, names)?;
        state.catalog = Some(play.catalog_core_watch());
        state.pair = Some(play.paired_core_watch());
        Ok(())
    }

    /// Compute the shared witness deadline for a run.
    pub fn core_deadline(
        &self,
        budget: Option<Duration>,
        scenario_deadline: Duration,
        now: Instant,
    ) -> Option<Instant> {
        let state = self.0.lock().expect("live harness state lock poisoned");
        host_play::live_gate::core_deadline(
            state.catalog.as_ref(),
            state.pair.as_ref(),
            budget,
            scenario_deadline,
            now,
        )
    }

    /// Evaluate all configured native watches and produce their terminal records.
    pub fn watch_decision(&self, deadline: Option<Instant>, now: Instant) -> WatchDecision {
        let state = self.0.lock().expect("live harness state lock poisoned");
        let catalog =
            host_play::live_gate::catalog_core_gate(state.catalog.as_ref(), deadline, now);
        let pair = host_play::live_gate::pair_core_gate(state.pair.as_ref(), deadline, now);
        #[cfg(feature = "js")]
        let external = host_play::live_gate::external_core_gate(state.external.as_ref());
        WatchDecision {
            catalog_record: host_play::live_gate::catalog_core_record(
                state.catalog.as_ref(),
                &catalog,
            ),
            pair_record: host_play::live_gate::pair_core_record(state.pair.as_ref(), &pair),
            #[cfg(feature = "js")]
            external_record: host_play::live_gate::external_core_record(
                state.external.as_ref(),
                &external,
            ),
            catalog: proof_gate(catalog),
            pair: proof_gate(pair),
            #[cfg(feature = "js")]
            external: proof_gate(external),
        }
    }

    /// Whether the paired-core witness was configured for this run.
    pub fn pair_core_configured(&self) -> bool {
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .pair
            .as_ref()
            .is_some_and(host_play::paired_core::PairWatch::configured)
    }
    /// Start the bounded pair-fixture setup clock when this is a configured Flax run.
    pub fn configure_pair_setup_timing(&self, started_at: Instant, core_deadline: Option<Instant>) {
        let mut state = self.0.lock().expect("live harness state lock poisoned");
        let required = matches!(
            state.core_mode,
            Some(host_play::live_gate::LiveCore::Pair(
                host_play::paired_core::PairCase::Flax
            ))
        ) && state
            .pair
            .as_ref()
            .is_some_and(host_play::paired_core::PairWatch::configured);
        state.live_timing =
            required.then(|| host_play::live_gate::LiveTiming::new(started_at, core_deadline));
    }

    /// Whether the bounded paired-fixture setup period has expired.
    pub fn pair_setup_expired(&self, now: Instant) -> bool {
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .live_timing
            .as_ref()
            .is_some_and(|timing| {
                timing.setup_expired(host_play::live_gate::PAIR_FIXTURE_SETUP_DEADLINE, now)
            })
    }

    /// Copy the timing values needed for a TUI proof receipt.
    pub fn timing_view(&self, now: Instant) -> Option<LiveTimingView> {
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .live_timing
            .as_ref()
            .map(|timing| LiveTimingView {
                setup_elapsed: timing.setup_elapsed(now),
                script_elapsed: timing.script_elapsed(now),
            })
    }

    /// Whether the catalog-core witness was configured for this run.
    pub fn catalog_core_configured(&self) -> bool {
        self.0
            .lock()
            .expect("live harness state lock poisoned")
            .catalog
            .as_ref()
            .is_some_and(host_play::catalog_core::CoreWatch::configured)
    }

    /// Find a terminal asset-start failure among this runner's owned slots.
    pub(crate) fn terminal_startup_failure(
        &self,
        statuses: &[host_play::SlotStatus],
    ) -> Option<String> {
        let names = self.owned_profile_names();
        statuses
            .iter()
            .find_map(|status| owned_startup_error(&names, status))
    }
}

/// Find the first owned slot's terminal asset-start failure line.
fn owned_startup_error(names: &[String], status: &host_play::SlotStatus) -> Option<String> {
    let owned = names
        .iter()
        .any(|name| name.as_str() == status.username.as_str());
    if !owned {
        return None;
    }
    status
        .terminal_startup_error()
        .map(|error| format!("{}: {error}", status.username))
}

impl ProofGate {
    pub fn is_disabled(&self) -> bool {
        self.kind == ProofGateKind::Disabled
    }
    pub fn is_pending(&self) -> bool {
        self.kind == ProofGateKind::Pending
    }
    pub fn is_qualified(&self) -> bool {
        self.kind == ProofGateKind::Qualified
    }
    pub fn failure_message(&self) -> Option<&str> {
        self.failure.as_deref()
    }
}

impl WatchDecision {
    pub fn catalog(&self) -> &ProofGate {
        &self.catalog
    }
    pub fn pair(&self) -> &ProofGate {
        &self.pair
    }
    #[cfg(feature = "js")]
    pub fn external(&self) -> &ProofGate {
        &self.external
    }
    pub fn catalog_record(&self) -> Option<&str> {
        self.catalog_record.as_deref()
    }
    pub fn pair_record(&self) -> Option<&str> {
        self.pair_record.as_deref()
    }
    #[cfg(feature = "js")]
    pub fn external_record(&self) -> Option<&str> {
        self.external_record.as_deref()
    }

    /// Decide whether scenario PASS remains held by a gate or clean-stop.
    pub fn pass_hold(
        &self,
        wait_script_stop: Option<&str>,
        stopped: impl FnOnce(&str) -> bool,
        grace_started: &mut Option<Instant>,
        now: Instant,
    ) -> PassHold {
        let pending = self.catalog.is_pending() || self.pair.is_pending();
        #[cfg(feature = "js")]
        let pending = pending || self.external.is_pending();
        if pending {
            return PassHold {
                kind: PassHoldKind::Core,
                failure: None,
                clean_stop: false,
            };
        }
        let Some(needle) = wait_script_stop else {
            return PassHold {
                kind: PassHoldKind::Release,
                failure: None,
                clean_stop: false,
            };
        };
        if stopped(needle) {
            return PassHold {
                kind: PassHoldKind::Release,
                failure: None,
                clean_stop: true,
            };
        }
        let started = *grace_started.get_or_insert(now);
        if now.saturating_duration_since(started) >= host_play::live_gate::SCRIPT_STOP_WAIT {
            PassHold {
                kind: PassHoldKind::TimedOut,
                failure: Some(format!(
                    "timed out waiting for script Idle and clean stop reason {needle:?}"
                )),
                clean_stop: false,
            }
        } else {
            PassHold {
                kind: PassHoldKind::CleanStop,
                failure: None,
                clean_stop: false,
            }
        }
    }

    /// Emit each configured proof record with its stable headed proof tag.
    pub fn for_each_record(&self, mut emit: impl FnMut(&str, &str)) {
        for (tag, record) in [
            ("CATALOG_CORE", self.catalog_record.as_deref()),
            ("PAIRED_CORE", self.pair_record.as_deref()),
            #[cfg(feature = "js")]
            ("EXTERNAL_LOADER", self.external_record.as_deref()),
        ] {
            if let Some(record) = record {
                emit(tag, record);
            }
        }
    }
}

impl PassHold {
    pub fn kind(&self) -> PassHoldKind {
        self.kind
    }
    pub fn failure_message(&self) -> Option<&str> {
        self.failure.as_deref()
    }
    pub fn clean_stop(&self) -> bool {
        self.clean_stop
    }
}

pub(super) fn project_runner_status(
    status: scenario::RunnerStatus,
    outcome: Option<&str>,
) -> RunnerStatus {
    match status {
        scenario::RunnerStatus::Seeding => RunnerStatus::Seeding,
        scenario::RunnerStatus::Running { step, total } => RunnerStatus::Running { step, total },
        scenario::RunnerStatus::Retiring => RunnerStatus::Retiring,
        scenario::RunnerStatus::Passed if outcome == Some("PASS") => RunnerStatus::Passed,
        scenario::RunnerStatus::Passed | scenario::RunnerStatus::Failed(_) => RunnerStatus::Failed,
    }
}

fn proof_gate(gate: host_play::live_gate::CoreGate) -> ProofGate {
    let (kind, failure) = match gate {
        host_play::live_gate::CoreGate::Disabled => (ProofGateKind::Disabled, None),
        host_play::live_gate::CoreGate::Pending => (ProofGateKind::Pending, None),
        host_play::live_gate::CoreGate::Qualified(_) => (ProofGateKind::Qualified, None),
        host_play::live_gate::CoreGate::Failed(message) => (ProofGateKind::Failed, Some(message)),
    };
    ProofGate { kind, failure }
}
