//! Slot identity and companion hooks: seed/live names, the driven profile, script-step predicates the live pumps read, and native key-run binding.

use client::client::Client;

use super::types::Phase;
use super::ScenarioRunner;
use crate::StepKind;
use std::sync::Arc;

impl ScenarioRunner {
    /// The login name of seed slot `index` (minted live name when armed,
    /// else the registry's seed name).
    pub(super) fn seed_name(&self, index: usize) -> &str {
        self.live_names
            .get(index)
            .map(String::as_str)
            .unwrap_or(self.scenario.seed.profiles[index].0)
    }

    /// The profile the runner drives (`seed.profiles[0]`, or the minted
    /// live name when armed); client-cycle hooks observe only this slot.
    pub fn profile_name(&self) -> &str {
        self.seed_name(0)
    }

    /// Names of every slot owned by this run, including companion seeds.
    /// Frontends use this to inspect producer status without matching
    /// unrelated user slots.
    pub fn owned_profile_names(&self) -> Vec<String> {
        let mut names = vec![self.profile_name().to_string()];
        names.extend(
            self.scenario
                .companions
                .iter()
                .map(|companion| self.seed_name(companion.profile).to_string()),
        );
        names
    }

    /// Whether `name` is the slot this runner drives.
    pub fn drives(&self, name: &str) -> bool {
        name == self.profile_name()
    }

    pub(super) fn current_step(&self) -> &crate::Step {
        &self.scenario.steps[self.step]
    }

    /// True while the runner is on [`StepKind::StartScript`]: panel/TUI
    /// live pumps call `script_start_load` once, then the step wait.
    pub fn on_start_script(&self) -> bool {
        matches!(self.phase, Phase::Running)
            && self.step < self.scenario.steps.len()
            && matches!(self.current_step().kind, StepKind::StartScript)
    }

    /// True while the live pump must revoke the current script before the
    /// next client-cycle observation.
    pub fn on_stop_script(&self) -> bool {
        matches!(self.phase, Phase::Running)
            && self.step < self.scenario.steps.len()
            && matches!(self.current_step().kind, StepKind::StopScript)
    }

    /// One-based ordinal of the active step for slot-owned table authority.
    pub fn table_step_ordinal(&self) -> u64 {
        u64::try_from(self.step.saturating_add(1)).unwrap_or(u64::MAX)
    }

    /// One-based ordinal of the active StopScript among this plan's Stops.
    pub fn table_stop_ordinal(&self) -> u64 {
        if !self.on_stop_script() {
            return 0;
        }
        let stops = self.scenario.steps[..=self.step]
            .iter()
            .filter(|step| matches!(step.kind, StepKind::StopScript))
            .count();
        u64::try_from(stops).unwrap_or(u64::MAX)
    }

    /// The companion slot at `index`'s profile name
    /// (`seed.profiles[companion.profile].0`).
    pub fn companion_profile_name(&self, index: usize) -> &str {
        let profile = self.scenario.companions[index].profile;
        self.seed_name(profile)
    }

    /// The companion slot whose profile name is `name`, or `None` when no
    /// companion has it. The driven slot (profile 0) is never a companion.
    /// Client-cycle hooks dispatch to [`ScenarioRunner::tick`] for the
    /// driven slot, or [`ScenarioRunner::companion_tick`] for a companion.
    pub fn companion_for(&self, name: &str) -> Option<usize> {
        self.scenario
            .companions
            .iter()
            .position(|c| self.seed_name(c.profile) == name)
    }

    /// Run companion `index`'s hook once per client cycle on `client`. The
    /// caller delivers one frame per call, exactly like [`tick`]. `true`
    /// means the hook pressed this slot's logout and needs the host's
    /// explicit Login (the operator Login intent, a real one-shot command)
    /// posted for it.
    pub fn companion_tick(&mut self, index: usize, client: &mut Client) -> bool {
        (self.scenario.companions[index].per_frame)(client)
    }

    /// Whether the current Relog step still needs the host's explicit Login
    /// (see the `relog_login_wanted` field).
    pub fn relog_login_wanted(&self) -> bool {
        self.relog_login_wanted
    }

    /// Consume the pending host-login request of the current Relog step.
    /// One-shot: a second call is false until another relog logout goes out.
    pub fn take_relog_login(&mut self) -> bool {
        std::mem::take(&mut self.relog_login_wanted)
    }

    /// Whether this scenario needs its slot's ordinary native input authority.
    pub fn needs_key_input(&self) -> bool {
        self.key_run.as_ref().is_some_and(|run| run.input.is_none())
    }

    /// Bind the existing slot input, never a separate shell or packet path.
    pub fn set_key_input(&mut self, input: Arc<api::native_input::NativeInputAuthority>) {
        if let Some(run) = &mut self.key_run {
            if run.input.is_none() {
                run.input = Some(input);
            }
        }
    }

    pub(super) fn cancel_keys(&mut self) {
        if let Some(run) = &mut self.key_run {
            run.cancel();
        }
    }
}
