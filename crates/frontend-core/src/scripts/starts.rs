use std::path::Path;

use api::hostlog::{Level, Source};

use crate::operations::OperationId;
use crate::session::{OperatorSession, ScriptStart};
use crate::QueuePlace;

#[cfg(feature = "luau")]
use super::luau;
use super::staging::PendingStartCommand;
use super::start_admit::QueuedStart;
use super::start_tally::{Outcome, StartTally};
#[cfg(feature = "luau")]
use super::util::luau_runtime_enabled;
use super::util::{arm_flags, is_luau_identity, script_active, sel_from_assignment, wall_member};
use super::{CompiledCardId, ScriptChoice, Scripts};

/// Which operator action a pending Start came from: it decides where a
/// setup failure is reported and whether the saved assignment may change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StartKind {
    Start,
    #[cfg(feature = "js")]
    Reload,
    RestartSettings,
}

/// A Start rejected before or while admitting its script: the kind and the
/// sentence the front end shows.
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct ScriptStartError {
    kind: ScriptStartErrorKind,
    message: String,
}

/// The kind of a [`ScriptStartError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptStartErrorKind {
    /// The Start was refused (no assignment, already active, missing card).
    Refused,
    /// The saved loadout selection is required, but no loadouts exist.
    NoLoadouts,
    /// The Start waits on another decision (uncommitted settings, a
    /// blocked sync).
    Waiting,
    /// The script runtime could not load the card.
    RuntimeLoad,
    /// The Luau runtime is disabled for this installation.
    LuauDisabled,
}

impl ScriptStartError {
    pub(super) fn refused(message: impl Into<String>) -> Self {
        Self {
            kind: ScriptStartErrorKind::Refused,
            message: message.into(),
        }
    }

    pub(super) fn waiting(message: impl Into<String>) -> Self {
        Self {
            kind: ScriptStartErrorKind::Waiting,
            message: message.into(),
        }
    }

    #[cfg(feature = "luau")]
    pub(super) fn luau_disabled() -> Self {
        Self {
            kind: ScriptStartErrorKind::LuauDisabled,
            message: crate::luau_prefs::DISABLED_REFUSAL.into(),
        }
    }

    /// The kind of rejection.
    pub fn kind(&self) -> ScriptStartErrorKind {
        self.kind
    }
}

impl From<script::StartLoadError> for ScriptStartError {
    fn from(error: script::StartLoadError) -> Self {
        let (kind, message) = match error {
            script::StartLoadError::Refused(reason) => (ScriptStartErrorKind::Refused, reason),
            script::StartLoadError::NoLoadouts(reason) => {
                (ScriptStartErrorKind::NoLoadouts, reason)
            }
            script::StartLoadError::Waiting(reason) => (ScriptStartErrorKind::Waiting, reason),
            script::StartLoadError::RuntimeLoad(reason)
            | script::StartLoadError::Surface(script::surface::SurfaceError::Spawn(reason)) => {
                (ScriptStartErrorKind::RuntimeLoad, reason)
            }
            script::StartLoadError::SettingValue(error) => {
                (ScriptStartErrorKind::Refused, error.to_string())
            }
            script::StartLoadError::Surface(error) => {
                (ScriptStartErrorKind::Refused, error.to_string())
            }
        };
        Self { kind, message }
    }
}

/// A Start whose worker has not settled. Assignment changes only on Ready.
#[derive(Debug, Clone)]
pub(super) enum PendingCard {
    Compiled(script::CompiledId),
    #[cfg(feature = "js")]
    Loaded(Box<script_js::JsCard>),
    #[cfg(feature = "luau")]
    Luau(Box<luau::LuauCard>),
}

#[derive(Debug, Clone)]
pub(super) struct PendingStart {
    pub(super) card: PendingCard,
    pub(super) kind: StartKind,
    /// Counted as started in the running Start tally: a setup failure
    /// moves it to failed there.
    pub(super) tallied: bool,
}

#[derive(Debug, Clone)]
pub(super) struct SettingsCard {
    pub(super) selection: script::ScriptSel,
    pub(super) name: String,
}

/// Where a new skip or failure in the running tally is logged.
#[derive(Debug, Clone, Copy)]
pub(super) enum LogTo {
    /// The bot's own log.
    Slot,
    /// The process log (a marked row with no profile).
    Process,
    /// Already logged (a settled Start's operation line) or not a skip.
    None,
}

/// A Start dispatch, bundled for the shared start path.
pub(super) struct StartAttempt<'a> {
    pub(super) profile: &'a str,
    pub(super) sel: &'a script::ScriptSel,
    pub(super) catalog_root: Option<&'a Path>,
    pub(super) kind: StartKind,
    pub(super) tallied: bool,
}

fn restart_matches(profile: Option<&str>, restart: bool, name: &str) -> bool {
    restart && profile.is_none_or(|p| p == name)
}

impl Scripts {
    /// Whether any Start has not settled, including paced Starts still
    /// waiting for a permit or loaded-card preparation.
    pub fn starts_pending(&self) -> bool {
        let pending = !self.starts.is_empty() || !self.admit.is_empty();
        #[cfg(feature = "js")]
        let pending = pending || self.start_preparation_pending();
        #[cfg(feature = "luau")]
        let pending = pending || self.luau_start_preparation_pending();
        pending
    }

    /// k-of-n place while `profile` waits for a Start-all (or marked) permit.
    pub fn start_queue_place(&self, profile: &str) -> Option<QueuePlace> {
        self.admit.status(profile)
    }

    /// Whether a Start of `profile` still waits before its slot runs it: a paced
    /// place, a card preparation, or an Assign & restart. [`Self::cancel_queued_as`]
    /// withdraws each of these.
    pub fn start_waiting(&self, profile: &str) -> bool {
        let waiting = self.admit.status(profile).is_some();
        #[cfg(feature = "luau")]
        let waiting = waiting || self.has_luau_start_preparation(profile);
        #[cfg(feature = "js")]
        let waiting = waiting
            || self.has_start_preparation(profile)
            || self.pending_marked_restart(profile)
            || self
                .pending_catalog_assignment_commands
                .iter()
                .any(|command| command.restart && command.profile == profile);
        waiting
            || self
                .pending_assignment_writes
                .values()
                .flatten()
                .any(|command| command.restart && command.profile == profile)
    }

    /// Drop a queued-but-not-yet-admitted Start. Returns whether a place
    /// was removed. Already-dispatched Starts are stopped through the host.
    pub(crate) fn cancel_queued(&mut self, profile: &str) -> bool {
        self.cancel_queued_as(profile, "cancelled")
    }

    /// Withdraw every waiting Start of `profile` (see
    /// [`Self::start_waiting`]), record `reason` in the running Start
    /// tally and settle each withdrawn Start's command on the next poll.
    pub(crate) fn cancel_queued_as(&mut self, profile: &str, reason: &str) -> bool {
        let mut cancelled = false;
        #[cfg(feature = "js")]
        if self
            .cancel_pending_catalog_assignment(Some(profile))
            .is_some()
        {
            self.credit_skipped(profile, reason);
            cancelled = true;
        }
        if self.admit.leave(profile).is_some() {
            self.credit_skipped(profile, reason);
            cancelled = true;
        }
        #[cfg(feature = "js")]
        if let Some((kind, tallied)) = self.cancel_start_preparation(profile) {
            if tallied {
                self.skip_unstarted_tally(profile, reason);
            } else {
                if kind == StartKind::RestartSettings {
                    self.show(format!("Restart cancelled for {profile}: {reason}"));
                }
                self.start_command_skips
                    .push((profile.to_string(), reason.to_string()));
            }
            cancelled = true;
        }
        #[cfg(feature = "luau")]
        if let Some((kind, tallied)) = self.cancel_luau_start_preparation(profile) {
            if tallied {
                self.skip_unstarted_tally(profile, reason);
            } else {
                if kind == StartKind::RestartSettings {
                    self.show(format!("Restart cancelled for {profile}: {reason}"));
                }
                self.start_command_skips
                    .push((profile.to_string(), reason.to_string()));
            }
            cancelled = true;
        }
        if self.withdraw_assignment_restarts(Some(profile), reason) {
            self.publish_bulk();
            cancelled = true;
        }
        cancelled
    }

    /// Drop the waiting Assign & restart Starts of `profile` (all when `None`). One
    /// waiting for the catalog scan is dropped whole; one waiting for its assignment
    /// write keeps the write and drops only the Start. Returns whether any was dropped.
    pub(super) fn withdraw_assignment_restarts(
        &mut self,
        profile: Option<&str>,
        reason: &str,
    ) -> bool {
        let mut withdrawn = Vec::new();
        #[cfg(feature = "js")]
        {
            let mut index = 0;
            while index < self.pending_catalog_assignment_commands.len() {
                let command = &self.pending_catalog_assignment_commands[index];
                if restart_matches(profile, command.restart, &command.profile) {
                    let command = self.pending_catalog_assignment_commands.swap_remove(index);
                    withdrawn.push((command.profile, command.request, command.subject));
                } else {
                    index += 1;
                }
            }
        }
        for commands in self.pending_assignment_writes.values_mut() {
            let mut index = 0;
            while index < commands.len() {
                if restart_matches(profile, commands[index].restart, &commands[index].profile) {
                    let command = commands.swap_remove(index);
                    withdrawn.push((command.profile, command.request, command.subject));
                } else {
                    index += 1;
                }
            }
        }
        self.pending_assignment_writes
            .retain(|_, commands| !commands.is_empty());
        let any = !withdrawn.is_empty();
        for (name, request, subject) in withdrawn {
            self.tally_record(&name, Outcome::Skipped(reason.to_string()), LogTo::Slot);
            self.withdrawn_restart_commands
                .push((PendingStartCommand { request, subject }, reason.to_string()));
        }
        any
    }

    /// Open the running tally for a Start click. A click folds into a tally whose bot
    /// still waits for its permit or setup; otherwise the finished tally is replaced.
    /// A tally a planned fleet action opens is never shown: its result line reports it.
    pub(crate) fn open_tally(&mut self, label: &'static str) {
        let open = self.tally.as_ref().is_some_and(StartTally::waiting)
            || self.starts.values().any(|pending| pending.tallied);
        #[cfg(feature = "js")]
        let open = open || self.tallied_start_preparation_pending();
        #[cfg(feature = "luau")]
        let open = open || self.tallied_luau_start_preparation_pending();
        match self.tally.as_mut() {
            Some(tally) if open => tally.relabel(label),
            _ => self.tally = Some(StartTally::new(label)),
        }
        if let Some(tally) = self.tally.as_mut() {
            tally.set_quiet(self.planned_run);
        }
    }

    /// Mark the dispatch of a planned fleet action ([`crate::Targets::Plan`])
    /// while it runs: see [`Self::open_tally`] and
    /// [`Self::apply_settings_sync`].
    pub(crate) fn set_planned_run(&mut self, planned: bool) {
        self.planned_run = planned;
    }

    /// A click-time skip. A bot this tally already started stays started.
    pub(crate) fn tally_skip(&mut self, profile: &str, reason: &str) {
        self.tally_record(profile, Outcome::Skipped(reason.to_string()), LogTo::Slot);
    }

    /// A click-time skip of a marked row with no profile (no slot to log on).
    pub(crate) fn tally_skip_unavailable(&mut self, row: &str, reason: &str) {
        self.tally_record(row, Outcome::Skipped(reason.to_string()), LogTo::Process);
    }

    pub(crate) fn tally_fail(&mut self, profile: &str, reason: &str) {
        self.tally_record(profile, Outcome::Failed(reason.to_string()), LogTo::Slot);
    }
    #[cfg(feature = "js")]
    pub(crate) fn tally_queued_pending(&mut self, profile: &str) {
        self.tally_record(
            profile,
            Outcome::Held("catalog scan pending".into()),
            LogTo::Slot,
        );
    }

    /// Record `profile`'s outcome in the running tally. A new skip or
    /// failure also goes to the log (`log`), so it survives a later banner.
    pub(super) fn tally_record(&mut self, profile: &str, outcome: Outcome, log: LogTo) {
        let Some(tally) = self.tally.as_mut() else {
            return;
        };
        if !tally.set(profile, outcome) {
            return;
        }
        let (level, verb, reason) = match tally.outcome(profile) {
            Some(Outcome::Skipped(reason)) => (Level::Info, "skipped", reason),
            Some(Outcome::Failed(reason)) => (Level::Error, "failed", reason),
            Some(Outcome::Held(reason)) => (Level::Info, "queued", reason),
            _ => return,
        };
        let label = tally.label();
        match log {
            LogTo::Slot => crate::log::global().slot_line(
                profile,
                Source::Host,
                level,
                &format!("{label} {verb}: {reason}"),
            ),
            LogTo::Process => crate::log::global().process_line(
                Source::Host,
                level,
                &format!("{label} {verb} {profile}: {reason}"),
            ),
            LogTo::None => {}
        }
    }

    /// Operator Start on `profile`: the card its Script section shows (its pending
    /// Browse selection, then the heading, then its assignment). The shared Browse
    /// selection and other profiles' drafts never reach it. Refused while the
    /// profile's script is active.
    pub(crate) fn start_selected<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        profile: &str,
        heading: Option<&ScriptChoice>,
        catalog_root: Option<&Path>,
    ) -> Result<Option<OperationId>, ScriptStartError> {
        let heading = heading.map(ScriptChoice::as_script);
        if script_active(core, profile) {
            return Err(ScriptStartError::refused(
                "script already active: stop it first",
            ));
        }
        let assignment = Self::assignment(core, profile);
        let sel = self
            .pending_browse
            .get(profile)
            .map(|sel| sel.as_script().clone())
            .or_else(|| heading.cloned())
            .or_else(|| assignment.as_ref().and_then(sel_from_assignment))
            .ok_or_else(|| ScriptStartError::refused("no assignment"))?;
        self.start_sel(
            core,
            StartAttempt {
                profile,
                sel: &sel,
                catalog_root,
                kind: StartKind::Start,
                tallied: false,
            },
        )
    }

    #[cfg(feature = "js")]
    /// The loaded card `(source, lookup)` names, if it can start. A file card whose
    /// file is gone is refused as missing on every platform, never run from the copy
    /// loaded earlier. Missing catalog cards name the root whose registry was scanned.
    pub(crate) fn startable_card(
        &self,
        source: script::ScriptSource,
        lookup: &str,
    ) -> Result<&script_js::JsCard, String> {
        self.js
            .get(source, lookup)
            .filter(|card| source != script::ScriptSource::File || card.path.is_file())
            .ok_or_else(|| match source {
                script::ScriptSource::File => format!("missing file: {lookup}"),
                script::ScriptSource::Catalog => match self.catalog_root.as_deref() {
                    Some(root) => format!(
                        "catalog at {} was scanned, but card {lookup} is missing",
                        root.display()
                    ),
                    None => {
                        format!("catalog card {lookup} is missing; no catalog root was scanned")
                    }
                },
                _ => format!("unavailable: {lookup}"),
            })
    }

    pub(super) fn start_sel<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        attempt: StartAttempt<'_>,
    ) -> Result<Option<OperationId>, ScriptStartError> {
        let StartAttempt {
            profile,
            sel,
            catalog_root,
            kind,
            tallied,
        } = attempt;
        if self.parameter_edit_blocks_start(profile) {
            return Err(ScriptStartError::waiting(
                "Settings are uncommitted or saving. In Script prefs, press Enter to save a field or discard unsaved settings.",
            ));
        }
        if core.play().is_none() {
            return Err(ScriptStartError::refused("no play"));
        }
        let tallied = tallied || self.admit.contains(profile);
        let result = self.dispatch_start(
            core,
            StartAttempt {
                profile,
                sel,
                catalog_root,
                kind,
                tallied,
            },
        );
        if result
            .as_ref()
            .is_err_and(|error| error.kind() == ScriptStartErrorKind::Waiting)
        {
            if let Err(error) = &result {
                self.show(error.to_string());
            }
            return result;
        }
        let from_queue = self.admit.leave(profile).is_some();
        match &result {
            Ok(_) => self.credit_queue_outcome(from_queue, profile, Ok(())),
            Err(error) => self.credit_queue_outcome(from_queue, profile, Err(&error.to_string())),
        }
        result
    }

    fn luau_start_refusal<Io>(
        &self,
        core: &OperatorSession<Io>,
        sel: &script::ScriptSel,
    ) -> Option<ScriptStartError> {
        let script::ScriptSel::Loaded(source, lookup) = sel else {
            return None;
        };
        if !is_luau_identity(*source, lookup) {
            return None;
        }
        #[cfg(feature = "luau")]
        {
            if !luau_runtime_enabled(core) {
                return Some(ScriptStartError::luau_disabled());
            }
            None
        }
        #[cfg(not(feature = "luau"))]
        {
            let _ = core;
            Some(ScriptStartError::refused(
                crate::luau_prefs::UNAVAILABLE_REFUSAL,
            ))
        }
    }

    fn dispatch_start<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        attempt: StartAttempt<'_>,
    ) -> Result<Option<OperationId>, ScriptStartError> {
        let StartAttempt {
            profile,
            sel,
            catalog_root,
            kind,
            tallied,
        } = attempt;
        if let Some(error) = self.luau_start_refusal(core, sel) {
            return Err(error);
        }
        if !wall_member(core, profile) {
            return Err(ScriptStartError::refused(format!(
                "{profile} is not loaded"
            )));
        }
        match sel {
            script::ScriptSel::Compiled(id) => {
                self.start_compiled_run(core, profile, *id, kind, tallied)
            }
            #[cfg(any(feature = "js", feature = "luau"))]
            script::ScriptSel::Loaded(source, lookup) => self.start_loaded_run(
                core,
                StartAttempt {
                    profile,
                    sel,
                    catalog_root,
                    kind,
                    tallied,
                },
                *source,
                lookup,
            ),
            #[cfg(not(any(feature = "js", feature = "luau")))]
            script::ScriptSel::Loaded(..) => {
                let _ = catalog_root;
                Err(
                    script::StartLoadError::Surface(script::surface::SurfaceError::NoFactory(
                        script::surface::SurfaceKind::Js,
                    ))
                    .into(),
                )
            }
        }
    }

    fn start_compiled_run<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        profile: &str,
        id: script::CompiledId,
        kind: StartKind,
        tallied: bool,
    ) -> Result<Option<OperationId>, ScriptStartError> {
        let bag = self
            .compiled_bag(core, profile, CompiledCardId::from_script(id))
            .map_err(script::StartLoadError::Refused)?;
        let op = core.start_script(
            profile,
            ScriptStart::compiled(CompiledCardId::from_script(id), bag),
            None,
        )?;
        self.starts.insert(
            profile.to_string(),
            PendingStart {
                card: PendingCard::Compiled(id),
                kind,
                tallied,
            },
        );
        Ok(Some(op))
    }

    #[cfg(any(feature = "js", feature = "luau"))]
    fn start_loaded_run<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        attempt: StartAttempt<'_>,
        source: script::ScriptSource,
        lookup: &str,
    ) -> Result<Option<OperationId>, ScriptStartError> {
        let StartAttempt {
            profile,
            catalog_root,
            kind,
            tallied,
            ..
        } = attempt;
        if is_luau_identity(source, lookup) {
            #[cfg(feature = "luau")]
            {
                return self.start_luau_file(core, profile, lookup, kind, tallied);
            }
            #[cfg(not(feature = "luau"))]
            {
                return Err(ScriptStartError::refused(
                    crate::luau_prefs::UNAVAILABLE_REFUSAL,
                ));
            }
        }
        #[cfg(feature = "js")]
        {
            if let Some(reason) = core
                .play()
                .and_then(host_play::Play::script_start_wait_reason)
            {
                return Err(ScriptStartError::waiting(format!(
                    "{profile}: blocked, {reason}"
                )));
            }
            self.queue_loaded_start(core, profile, attempt.sel, catalog_root, kind, tallied)
                .map(|()| None)
                .map_err(ScriptStartError::from)
        }
        #[cfg(not(feature = "js"))]
        {
            let _ = (source, lookup, catalog_root);
            Err(
                script::StartLoadError::Surface(script::surface::SurfaceError::NoFactory(
                    script::surface::SurfaceKind::Js,
                ))
                .into(),
            )
        }
    }

    /// Start every wall member idle on its last successful assignment, released
    /// through the Start-all permit ([`START_ADMIT_PER_FRAME`] per click). Active
    /// members are skipped; a member whose setup fails later moves from started to failed.
    pub(crate) fn start_all<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        catalog_root: Option<&Path>,
    ) -> Vec<String> {
        let members = core.members().to_vec();
        if members.is_empty() {
            self.show("Start all: no wall members");
            return Vec::new();
        }
        if let Some(root) = catalog_root {
            self.admit_catalog = Some(root.to_path_buf());
        }
        self.open_tally("Start all");
        let mut accepted = Vec::new();
        for name in members {
            let waiting = self.admit.contains(&name);
            #[cfg(feature = "js")]
            let waiting = waiting || self.has_start_preparation(&name);
            if waiting {
                accepted.push(name);
                continue;
            }
            if script_active(core, &name) {
                self.tally_skip(&name, "already active");
                continue;
            }
            let sel = Self::assignment(core, &name).and_then(|a| sel_from_assignment(&a));
            let Some(sel) = sel else {
                self.tally_fail(&name, "no assignment");
                continue;
            };
            match self.queue_start(core, &name, sel.clone(), Some(sel)) {
                Ok(()) => accepted.push(name),
                Err(error) => self.tally_fail(&name, &error),
            }
        }
        self.admit_starts(core, catalog_root);
        self.publish_bulk();
        accepted
    }

    /// Enqueue `profile` for a paced Start in the running tally (opened by
    /// the click). Immediate Start paths call [`Self::start_sel`] instead.
    /// Idempotent per profile.
    pub(crate) fn queue_start<Io>(
        &mut self,
        core: &OperatorSession<Io>,
        profile: &str,
        sel: script::ScriptSel,
        assigned: Option<script::ScriptSel>,
    ) -> Result<(), String> {
        if core.play().is_none() {
            return Err("no play".into());
        }
        if script_active(core, profile) {
            return Err("script already active: stop it first".into());
        }
        if self.admit.contains(profile) {
            return Ok(());
        }
        #[cfg(feature = "js")]
        if self.has_start_preparation(profile) {
            self.tally_skip(profile, "already starting");
            return Ok(());
        }
        let (had_arm, latched) = arm_flags(core, profile);
        self.admit.enqueue(QueuedStart {
            profile: profile.to_string(),
            sel,
            assigned,
            latched,
            had_arm,
            kind: StartKind::Start,
        });
        self.tally_record(profile, Outcome::Queued, LogTo::None);
        Ok(())
    }

    /// Grant up to [`START_ADMIT_PER_FRAME`] waiting Starts.
    pub(crate) fn admit_starts<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        catalog_root: Option<&Path>,
    ) {
        if let Some(root) = catalog_root {
            self.admit_catalog = Some(root.to_path_buf());
        }
        self.admit_ready(core);
        self.publish_start_places(core);
    }
}
