//! The Luau Start queue: the demands the scripts pile onto one file's
//! preparation, the poll that publishes or refuses them, and the start of
//! a prepared card.

use std::collections::VecDeque;
use std::path::Path;

use super::super::{
    PendingCard, PendingStart, ScriptStart, ScriptStartError, ScriptStartErrorKind, Scripts,
    StartKind,
};
use super::file::PreparedLuauFile;
use super::library::{LuauLibrary, StartDemand, StartPreparation};
use crate::session::OperatorSession;

impl Scripts {
    /// The assignment a Luau card `lookup` names saves: imported or shipped.
    pub(in crate::scripts) fn luau_assignment(
        &self,
        lookup: &str,
    ) -> Result<Option<vault::ScriptAssignment>, String> {
        self.luau
            .card(lookup)
            .map(|card| Some(card.assignment()))
            .ok_or_else(|| LuauLibrary::missing_message(lookup))
    }

    pub(in crate::scripts) fn luau_start_preparation_pending(&self) -> bool {
        self.luau_start_work
            .iter()
            .any(|work| !work.demands.is_empty())
    }

    pub(in crate::scripts) fn has_luau_start_preparation(&self, profile: &str) -> bool {
        self.luau_start_work
            .iter()
            .any(|work| work_carries_profile(work, profile))
    }

    pub(in crate::scripts) fn tallied_luau_start_preparation_pending(&self) -> bool {
        self.luau_start_work.iter().any(work_carries_tallied_demand)
    }

    pub(in crate::scripts) fn cancel_luau_start_preparation(
        &mut self,
        profile: &str,
    ) -> Option<(StartKind, bool)> {
        let index = self
            .luau_start_work
            .iter()
            .position(|work| work_carries_profile(work, profile))?;
        let work = &mut self.luau_start_work[index];
        let place = work
            .demands
            .iter()
            .position(|demand| demand.profile == profile)?;
        let demand = work.demands.remove(place)?;
        if work.demands.is_empty() {
            self.luau_start_work.swap_remove(index);
        }
        Some((demand.kind, demand.tallied))
    }

    pub(in crate::scripts) fn cancel_all_luau_start_preparations(
        &mut self,
    ) -> Vec<(String, StartKind, bool)> {
        std::mem::take(&mut self.luau_start_work)
            .into_iter()
            .flat_map(|work| work.demands)
            .map(|demand| (demand.profile, demand.kind, demand.tallied))
            .collect()
    }

    pub(in crate::scripts) fn retire_luau_start_cache(&mut self) {
        if self.admit.is_empty() {
            self.luau_start_work.retain(|work| !work.demands.is_empty());
        }
    }

    pub(in crate::scripts) fn start_luau_file<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        profile: &str,
        source: script::ScriptSource,
        lookup: &str,
        kind: StartKind,
        tallied: bool,
    ) -> Result<Option<crate::operations::OperationId>, ScriptStartError> {
        if !self.luau.enabled() {
            self.restore_luau_from_preferences(core);
        }
        self.import_gate(source, lookup)?;
        self.play_gate(core, profile)?;
        if let Some(()) = self.pending_demand_gate(profile, lookup, kind)? {
            return Ok(None);
        }
        self.preparation_limit_gate()?;
        self.start_preparation_demand(core, profile, lookup, kind, tallied)?;
        Ok(None)
    }

    /// The card must be known. An imported file may instead still be
    /// restoring with no refusal of its own; a shipped script is compiled in
    /// and never restores, so an unknown one is refused at once.
    fn import_gate(
        &self,
        source: script::ScriptSource,
        lookup: &str,
    ) -> Result<(), ScriptStartError> {
        let shipped = source == script::ScriptSource::Builtin;
        if self.luau.card(lookup).is_none() && (shipped || !self.luau.restore_pending()) {
            if shipped {
                return Err(ScriptStartError::refused(
                    LuauLibrary::unavailable_builtin_message(lookup),
                ));
            }
            if let Some(failure) = self
                .luau
                .last_refusal()
                .filter(|failure| failure.path() == Path::new(lookup))
            {
                return Err(script::StartLoadError::RuntimeLoad(failure.named_line()).into());
            }
            return Err(ScriptStartError::refused(LuauLibrary::missing_message(
                lookup,
            )));
        }
        Ok(())
    }

    /// The host must not be holding Starts back.
    fn play_gate<Io>(
        &self,
        core: &OperatorSession<Io>,
        profile: &str,
    ) -> Result<(), ScriptStartError> {
        if let Some(reason) = core
            .play()
            .and_then(host_play::Play::script_start_wait_reason)
        {
            return Err(ScriptStartError::waiting(format!(
                "{profile}: blocked, {reason}"
            )));
        }
        Ok(())
    }

    /// The queue must have room for one more preparation.
    fn preparation_limit_gate(&self) -> Result<(), ScriptStartError> {
        const MAX_PENDING_STARTS: usize = 64;
        if self
            .luau_start_work
            .iter()
            .map(|work| work.demands.len())
            .sum::<usize>()
            >= MAX_PENDING_STARTS
        {
            return Err(ScriptStartError::refused(format!(
                "script Start preparation limit reached ({MAX_PENDING_STARTS})"
            )));
        }
        Ok(())
    }

    /// The pending-demand gate: `Some(())` when a Start of this exact file
    /// and kind already waits for `profile` (the caller answers `Ok(None)`);
    /// an error while any other demand for `profile` waits; `None` when
    /// nothing waits.
    fn pending_demand_gate(
        &self,
        profile: &str,
        lookup: &str,
        kind: StartKind,
    ) -> Result<Option<()>, ScriptStartError> {
        for work in &self.luau_start_work {
            let Some(demand) = work.demands.iter().find(|demand| demand.profile == profile) else {
                continue;
            };
            if work.lookup == lookup && demand.kind == kind {
                return Ok(Some(()));
            }
            return Err(ScriptStartError::waiting(
                "script Start preparation already pending",
            ));
        }
        Ok(None)
    }

    /// Pile `profile`'s demand onto the file's existing preparation, or
    /// submit the file's first preparation for it.
    fn start_preparation_demand<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        profile: &str,
        lookup: &str,
        kind: StartKind,
        tallied: bool,
    ) -> Result<(), ScriptStartError> {
        let (had_arm, latched) = super::super::arm_flags(core, profile);
        let demand = StartDemand {
            profile: profile.to_owned(),
            kind,
            tallied,
            assignment: Scripts::assignment(core, profile)
                .and_then(|assignment| super::super::sel_from_assignment(&assignment)),
            had_arm,
            latched,
        };
        if let Some(work) = self
            .luau_start_work
            .iter_mut()
            .find(|work| work.lookup == lookup)
        {
            work.demands.push_back(demand);
        } else {
            let mut file = self.luau.preparation(lookup, true);
            file.submit()
                .map_err(|failure| script::StartLoadError::RuntimeLoad(failure.named_line()))?;
            self.luau_start_work.push(StartPreparation {
                lookup: lookup.to_owned(),
                file,
                ready: None,
                published: false,
                demands: VecDeque::from([demand]),
            });
        }
        Ok(())
    }

    pub(in crate::scripts) fn poll_luau_work<Io>(&mut self, core: &mut OperatorSession<Io>) {
        self.luau.poll_restore();
        let Some(index) = self
            .luau_start_work
            .iter()
            .position(|work| !work.demands.is_empty())
        else {
            return;
        };
        let mut work = self.luau_start_work.swap_remove(index);
        match self.settle_prepared_work(core, &mut work) {
            SettleWork::Keep => self.luau_start_work.push(work),
            SettleWork::RequeueIfActive if !work.demands.is_empty() || !self.admit.is_empty() => {
                self.luau_start_work.push(work);
            }
            SettleWork::RequeueIfActive | SettleWork::Drop => {}
        }
    }

    /// Settle one preparation's front demand, or report whether the work stays
    /// pending or should be dropped after a file error.
    fn settle_prepared_work<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        work: &mut StartPreparation,
    ) -> SettleWork {
        if work.ready.is_none() {
            match self.prepare_work_file(work) {
                PrepareFileState::Pending => return SettleWork::Keep,
                PrepareFileState::Failed => return SettleWork::Drop,
                PrepareFileState::Ready => {}
            }
        }
        if self.luau.card(&work.lookup).is_none() && self.luau.restore_pending() {
            return SettleWork::Keep;
        }
        let demand = work.demands.pop_front().expect("pending Luau Start");
        let skip = self.start_skip_reason(core, &demand);
        if let Some(reason) = skip {
            self.note_skipped_start(&demand, reason);
        } else {
            let prepared = work.ready.as_ref().expect("prepared Luau file");
            match self.start_prepared_luau(core, &demand, &work.lookup, prepared) {
                Ok(()) => {
                    if !work.published {
                        self.luau.register(prepared.card.clone());
                        work.published = true;
                    }
                }
                Err(error) if error.kind() == ScriptStartErrorKind::Waiting => {
                    work.demands.push_front(demand);
                }
                Err(error) => self.report_start_failure(
                    &demand.profile,
                    demand.kind,
                    demand.tallied,
                    error.to_string(),
                ),
            }
        }
        SettleWork::RequeueIfActive
    }

    /// Prepare the work's file once.
    fn prepare_work_file(&mut self, work: &mut StartPreparation) -> PrepareFileState {
        match work.file.poll() {
            None => PrepareFileState::Pending,
            Some(Ok(prepared)) => {
                work.ready = Some(prepared);
                PrepareFileState::Ready
            }
            Some(Err(error)) => {
                self.luau.last_refusal = Some(error.clone());
                for demand in &work.demands {
                    self.report_start_failure(
                        &demand.profile,
                        demand.kind,
                        demand.tallied,
                        error.named_line(),
                    );
                }
                PrepareFileState::Failed
            }
        }
    }

    /// Why `demand`'s Start cannot go ahead now, or `None` when it can.
    fn start_skip_reason<Io>(
        &self,
        core: &OperatorSession<Io>,
        demand: &StartDemand,
    ) -> Option<&'static str> {
        if !super::super::wall_member(core, &demand.profile)
            || core.removal_pending(&demand.profile)
        {
            return Some("removed");
        }
        let assigned = Scripts::assignment(core, &demand.profile)
            .and_then(|assignment| super::super::sel_from_assignment(&assignment));
        if assigned != demand.assignment {
            return Some("reassigned");
        }
        self.arm_state_skip(core, demand)
            .or_else(|| self.active_skip(core, demand))
    }

    /// The arm-state gates: a vanished arm, then a fresh logout.
    fn arm_state_skip<Io>(
        &self,
        core: &OperatorSession<Io>,
        demand: &StartDemand,
    ) -> Option<&'static str> {
        let (has_arm, latched_now) = super::super::arm_flags(core, &demand.profile);
        if demand.had_arm && !has_arm {
            return Some("disconnected");
        }
        if !demand.latched && latched_now {
            return Some("logged out");
        }
        None
    }

    /// The active gate: a script of this profile already running.
    fn active_skip<Io>(
        &self,
        core: &OperatorSession<Io>,
        demand: &StartDemand,
    ) -> Option<&'static str> {
        if super::super::script_active(core, &demand.profile) {
            return Some("script already active");
        }
        None
    }

    /// Record a Start the poll skipped: the tally's skip, or the status
    /// line and the command-seam skip list.
    fn note_skipped_start(&mut self, demand: &StartDemand, reason: &str) {
        if demand.tallied {
            self.skip_unstarted_tally(&demand.profile, reason);
        } else {
            self.show(format!("script: {reason}"));
            self.start_command_skips
                .push((demand.profile.clone(), reason.into()));
        }
    }

    fn start_prepared_luau<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        demand: &StartDemand,
        lookup: &str,
        prepared: &PreparedLuauFile,
    ) -> Result<(), ScriptStartError> {
        self.admit_prepared_luau_start(core, demand, lookup, prepared)?;
        self.launch_prepared_luau(core, demand, prepared)
    }

    /// The gates a prepared Start passes before the host starts it.
    fn admit_prepared_luau_start<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        demand: &StartDemand,
        lookup: &str,
        prepared: &PreparedLuauFile,
    ) -> Result<(), ScriptStartError> {
        if self.luau.card(lookup).is_none() {
            return Err(ScriptStartError::refused(LuauLibrary::missing_message(
                lookup,
            )));
        }
        if !prepared.card.identity_matches(lookup) {
            return Err(ScriptStartError::refused(format!(
                "Luau file identity changed: {lookup}"
            )));
        }
        if self.parameter_edit_blocks_start(&demand.profile) {
            return Err(ScriptStartError::waiting(
                "Script settings are uncommitted or saving.",
            ));
        }
        if let Some(reason) = core
            .play()
            .and_then(host_play::Play::script_start_wait_reason)
        {
            return Err(ScriptStartError::waiting(format!(
                "{}: blocked, {reason}",
                demand.profile
            )));
        }
        Ok(())
    }

    /// Start the admitted card: validate the profile's settings against the
    /// card's schema, run it, and queue the pending start.
    fn launch_prepared_luau<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        demand: &StartDemand,
        prepared: &PreparedLuauFile,
    ) -> Result<(), ScriptStartError> {
        let card = &prepared.card;
        let identity = card.identity_id();
        let schema = super::super::SchemaRef::new(card.manifest().settings_schema());
        let overrides = self
            .profile_overrides(core, &demand.profile, &card.identity_key(), &identity)
            .map_err(ScriptStartError::refused)?;
        super::super::parameter_edit::validate_manifest_profile_settings_for_schema(
            core,
            schema.defs(),
            &overrides,
        )?;
        let bag = self.run_bag(core, &demand.profile, schema.defs(), &overrides);
        core.start_script(
            &demand.profile,
            ScriptStart::luau(prepared.source.clone(), bag),
            Some(card.identity_key()),
        )?;
        #[cfg(feature = "js")]
        {
            self.last_refused_load = None;
        }
        self.starts.insert(
            demand.profile.clone(),
            PendingStart {
                card: PendingCard::Luau(Box::new(card.clone())),
                kind: demand.kind,
                tallied: demand.tallied,
            },
        );
        Ok(())
    }
}

/// Whether any of `work`'s demands waits for `profile`.
fn work_carries_profile(work: &StartPreparation, profile: &str) -> bool {
    work.demands.iter().any(|demand| demand.profile == profile)
}

/// Whether any of `work`'s demands is a tallied one.
fn work_carries_tallied_demand(work: &StartPreparation) -> bool {
    work.demands.iter().any(|demand| demand.tallied)
}

enum PrepareFileState {
    Pending,
    Ready,
    Failed,
}

enum SettleWork {
    Keep,
    RequeueIfActive,
    Drop,
}
