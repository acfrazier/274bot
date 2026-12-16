//! Startup boot sequence: boot steps, profile validation and the startup progress view.

use super::*;

/// Deferred boot work for [`run_panel`]. Runs after GPU init: an earlier slot would create its
/// own wgpu device instead of the shared one injected by `on_gpu_init`.
#[derive(Debug)]
pub(super) enum Boot {
    #[cfg(feature = "memory-profile")]
    Memory(frontend_core::bench::BenchConfig),
    /// The vault passphrase from the in-panel prompt or `--vault-pass-stdin`.
    /// Failure is non-fatal: the in-panel prompt covers typing. `Debug` never
    /// prints it.
    Unlock { pass: Passphrase },
    /// Legacy live harnesses spawn. Failure is fatal (`FAIL:` + exit).
    #[cfg(feature = "live-harness")]
    Live(LiveBoot),
    #[cfg(all(feature = "live-harness", feature = "scenario-luau"))]
    File {
        options: frontend_core::launch::FileOptions,
        purpose: FilePurpose,
    },
}

pub(super) struct ProfileValidateJob {
    boot: Boot,
    job: ValidationJob,
}

pub(super) struct ProfileValidatePending {
    boot: Boot,
    pending: ValidationPending,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ProgressPhase {
    Preparing,
    FinalChecks,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct StartupProgressView {
    pub(super) phase: ProgressPhase,
    pub(super) progress: ProgressView,
}

pub(super) struct StartupPreparation {
    pub(super) prepare: Option<PreparationJob>,
    pub(super) prepare_pending: Option<ProfilePreparation>,
    pub(super) validate: Option<ProfileValidateJob>,
    pub(super) validate_pending: Option<ProfileValidatePending>,
    pub(super) pending_boot: Option<Boot>,
    pub(super) failed_generation: Option<u64>,
}

impl StartupPreparation {
    pub(super) fn new(pending_boot: Option<Boot>) -> Self {
        Self {
            prepare: None,
            prepare_pending: None,
            validate: None,
            validate_pending: None,
            pending_boot,
            failed_generation: None,
        }
    }

    pub(super) fn in_flight(&self) -> bool {
        self.prepare.is_some()
            || self.prepare_pending.is_some()
            || self.validate.is_some()
            || self.validate_pending.is_some()
    }

    pub(super) fn needs_redraw(&self, first_frame: bool) -> bool {
        first_frame
            || self.in_flight()
            || (self.pending_boot.is_some() && self.failed_generation.is_none())
    }
}

pub(super) fn startup_progress(
    startup: &StartupPreparation,
    generation: u64,
) -> Option<StartupProgressView> {
    let (phase, progress) = if let Some(job) = startup
        .validate
        .as_ref()
        .filter(|job| job.job.generation() == generation)
    {
        (ProgressPhase::FinalChecks, job.job.progress())
    } else if let Some(pending) = startup
        .validate_pending
        .as_ref()
        .filter(|pending| pending.pending.generation() == generation)
    {
        (ProgressPhase::FinalChecks, pending.pending.progress())
    } else if let Some(job) = startup
        .prepare
        .as_ref()
        .filter(|job| job.generation() == generation)
    {
        (ProgressPhase::Preparing, job.progress())
    } else {
        let pending = startup
            .prepare_pending
            .as_ref()
            .filter(|pending| pending.generation() == generation)?;
        (ProgressPhase::Preparing, pending.progress())
    };
    Some(StartupProgressView {
        phase,
        progress: progress?,
    })
}

/// The deferred boot for a [`run_panel`] call, from the run mode and `--vault-pass-stdin`. Pure,
/// so the mapping is testable; nothing here spawns or unlocks.
pub(super) fn boot_for(mode: &RunMode, vault_pass: Option<Passphrase>) -> Option<Boot> {
    #[cfg(not(all(feature = "live-harness", feature = "scenario-luau")))]
    let _ = mode;
    #[cfg(all(feature = "live-harness", feature = "scenario-luau"))]
    match mode {
        RunMode::File(options) => {
            return Some(Boot::File {
                options: options.clone(),
                purpose: FilePurpose::Standard,
            });
        }
        RunMode::Smoke(options) => {
            return Some(Boot::File {
                options: options.clone(),
                purpose: FilePurpose::Smoke,
            });
        }
        RunMode::Qualify { file, .. } => {
            return Some(Boot::File {
                options: file.clone(),
                purpose: FilePurpose::Qualify,
            });
        }
        _ => {}
    }
    #[cfg(feature = "live-harness")]
    {
        match mode.live_name() {
            Some("null_raster") => Some(Boot::Live(LiveBoot::NullRaster)),
            Some("stress50") => Some(Boot::Live(LiveBoot::Stress50)),
            Some("stress50_full") => Some(Boot::Live(LiveBoot::Stress50Full)),
            Some(name) if name.starts_with("script_") => Some(Boot::Live(LiveBoot::Script {
                name: name.to_string(),
            })),
            _ => vault_pass.map(|pass| Boot::Unlock { pass }),
        }
    }
    #[cfg(not(feature = "live-harness"))]
    vault_pass.map(|pass| Boot::Unlock { pass })
}

/// Execute a deferred [`Boot`] after GPU init. Returns the fatal `FAIL:` message for live-harness
/// failures; a vault unlock failure is non-fatal (the in-panel prompt covers typing).
fn boot_execute(state: &mut PanelState, boot: Boot) -> Result<(), String> {
    state
        .session
        .ensure_profile_bound()
        .map_err(|error| error.to_string())?;
    state
        .session
        .require_bot_operation()
        .map_err(|error| error.to_string())?;
    match boot {
        #[cfg(feature = "memory-profile")]
        Boot::Memory(config) => {
            let run = state.session.prepare_memory_run(config)?;
            state.session.prepare_memory(&run)?;
            state.memory = Some(run);
            Ok(())
        }
        Boot::Unlock { pass } => {
            if !state.session.unlock(&pass) {
                eprintln!(
                    "panel: vault: {}",
                    state.session.error.clone().unwrap_or_default()
                );
            }
            Ok(())
        }
        #[cfg(feature = "live-harness")]
        Boot::Live(live) => {
            state.live = Some(live.start(
                &mut state.session,
                Arc::clone(&state.shot_state),
                &mut state.shot_dir,
            )?);
            Ok(())
        }
        #[cfg(all(feature = "live-harness", feature = "scenario-luau"))]
        Boot::File {
            mut options,
            purpose,
        } => {
            if options.evidence.is_none() && !matches!(purpose, FilePurpose::Standard) {
                options.evidence = Some(frontend_core::live::create_shot_run_dir()?);
            }
            if let Some(directory) = &options.evidence {
                std::fs::create_dir_all(directory).map_err(|error| error.to_string())?;
                state.shot_dir = Some(directory.clone());
            }
            let run = state.session.live_prepare_file(options)?;
            state.live = Some(LiveHarness::File(LiveFile::new(run, purpose)));
            Ok(())
        }
    }
}

fn boot_failure_is_fatal(boot: &Boot) -> bool {
    !matches!(boot, Boot::Unlock { .. })
}

pub(super) fn exit_after_work_shutdown(code: i32) -> ! {
    let code = match frontend_core::process::shutdown_background_work() {
        Ok(()) => code,
        Err(error) => {
            api::host_log!(stderr; api::hostlog::Category::Lifecycle, api::hostlog::Level::Error, "background work shutdown: {error}");
            1
        }
    };
    api::hostlog::exit_process(code)
}

fn fail_startup(session: &mut Session, fatal: bool, error: String) -> Option<window::PanelError> {
    session.set_profile_preparing(false);
    session.error = Some(error.clone());
    if fatal {
        session.retire_play();
        eprintln!("FAIL: {error}");
        Some(window::PanelError::StartupFailure(error))
    } else {
        None
    }
}

/// Poll the two sequential WorkAdmission preparations. Heavy phases run off the event loop;
/// profile install, vault, GPU, JS-store and slot ownership stay on this UI thread.
pub(super) fn drive_startup(
    state: &mut PanelState,
    startup: &mut StartupPreparation,
) -> Option<window::PanelError> {
    apply_requested_unlock(state, startup);
    reset_stale_preparation(state, startup);
    let generation = state.session.profile_generation();
    if let Some(error) = poll_prepared_profile(state, startup) {
        return Some(error);
    }
    match poll_validated_profile(state, startup) {
        PhaseOutcome::Continue => {}
        PhaseOutcome::Stop => return None,
        PhaseOutcome::Failed(error) => return Some(error),
    }
    if let Some(error) = begin_profile_preparation(state, startup, generation) {
        return Some(error);
    }
    if let Some(error) = begin_validation(state, startup, generation) {
        return Some(error);
    }
    poll_validation_submission(state, startup)
}

/// The outcome of one startup phase: carry on to the next phase, end the
/// startup drive without an error, or fail with a startup error.
enum PhaseOutcome {
    Continue,
    Stop,
    Failed(window::PanelError),
}

/// Route a requested vault unlock into the startup slot that will consume it:
/// the in-flight unlock job, its pending replacement, or the pending boot.
fn apply_requested_unlock(state: &mut PanelState, startup: &mut StartupPreparation) {
    let Some(pass) = state.session.take_requested_unlock() else {
        return;
    };
    if let Some(job) = startup
        .validate
        .as_mut()
        .filter(|job| matches!(&job.boot, Boot::Unlock { .. }))
    {
        job.boot = Boot::Unlock { pass };
    } else if let Some(pending) = startup
        .validate_pending
        .as_mut()
        .filter(|pending| matches!(&pending.boot, Boot::Unlock { .. }))
    {
        pending.boot = Boot::Unlock { pass };
    } else if startup
        .pending_boot
        .as_ref()
        .is_none_or(|boot| matches!(boot, Boot::Unlock { .. }))
    {
        startup.pending_boot = Some(Boot::Unlock { pass });
        startup.failed_generation = None;
    }
}

/// Drop any preparation job whose profile generation no longer matches the
/// session's current generation.
fn reset_stale_preparation(state: &mut PanelState, startup: &mut StartupPreparation) {
    let generation = state.session.profile_generation();
    if startup
        .prepare
        .as_ref()
        .is_some_and(|job| job.generation() != generation)
        || startup
            .prepare_pending
            .as_ref()
            .is_some_and(|pending| pending.generation() != generation)
    {
        startup.prepare = None;
        startup.prepare_pending = None;
        startup.failed_generation = None;
        state.session.set_profile_preparing(false);
    }
}

/// Poll the finished profile-preparation job and install its template, or
/// record the failure. Returns the startup error when the failure is fatal.
fn poll_prepared_profile(
    state: &mut PanelState,
    startup: &mut StartupPreparation,
) -> Option<window::PanelError> {
    let prepared = startup
        .prepare
        .as_ref()
        .is_some_and(PreparationJob::is_finished);
    if !prepared {
        return None;
    }
    let job = startup.prepare.take().expect("polled preparation job");
    let job_generation = job.generation();
    let result = job.join();
    match state
        .session
        .finish_profile_preparation(job_generation, result)
    {
        PreparationCompletion::Installed | PreparationCompletion::Stale => {
            startup.failed_generation = None;
        }
        PreparationCompletion::Failed => {
            startup.failed_generation = Some(job_generation);
            let fatal = startup
                .pending_boot
                .as_ref()
                .is_some_and(boot_failure_is_fatal);
            let error = state.session.error.clone().unwrap_or_default();
            if let Some(error) = fail_startup(&mut state.session, fatal, error) {
                return Some(error);
            }
            if !fatal {
                startup.pending_boot = None;
            }
        }
    }
    None
}

/// Poll the finished profile-validation job and execute its deferred boot.
/// A generation mismatch ends the startup drive without an error; a fatal
/// boot or install failure returns the startup error.
fn poll_validated_profile(
    state: &mut PanelState,
    startup: &mut StartupPreparation,
) -> PhaseOutcome {
    let validated = startup
        .validate
        .as_ref()
        .is_some_and(|job| job.job.is_finished());
    if !validated {
        return PhaseOutcome::Continue;
    }
    let job = startup.validate.take().expect("polled validation job");
    let job_generation = job.job.generation();
    let result = job.job.join();
    state.session.set_profile_preparing(false);
    if job_generation != state.session.profile_generation() {
        return PhaseOutcome::Stop;
    }
    let fatal = boot_failure_is_fatal(&job.boot);
    match result.and_then(|ticket| state.session.install_validated_template(ticket)) {
        Ok(()) => {
            if let Err(error) = boot_execute(state, job.boot) {
                if let Some(error) = fail_startup(&mut state.session, fatal, error) {
                    return PhaseOutcome::Failed(error);
                }
            }
        }
        Err(error) => {
            if let Some(error) = fail_startup(&mut state.session, fatal, error.to_string()) {
                return PhaseOutcome::Failed(error);
            }
        }
    }
    PhaseOutcome::Continue
}

/// Start profile preparation when the profile is unbound and nothing is in
/// flight: request the preparation, then submit any pending demand. Returns
/// the startup error when a fatal failure is recorded.
fn begin_profile_preparation(
    state: &mut PanelState,
    startup: &mut StartupPreparation,
    generation: u64,
) -> Option<window::PanelError> {
    if state.session.profile_bound()
        || startup.prepare.is_some()
        || startup.failed_generation == Some(generation)
    {
        return None;
    }
    if startup.prepare_pending.is_none() {
        match state.session.profile_preparation() {
            Ok(preparation) => {
                state.session.clear_message();
                state.session.set_profile_preparing(true);
                startup.prepare_pending = Some(preparation);
            }
            Err(error) => {
                startup.failed_generation = Some(generation);
                let fatal = startup
                    .pending_boot
                    .as_ref()
                    .is_some_and(boot_failure_is_fatal);
                if let Some(error) = fail_startup(&mut state.session, fatal, error.to_string()) {
                    return Some(error);
                }
            }
        }
    }
    if let Some(pending) = startup.prepare_pending.as_ref() {
        match pending.submit() {
            Ok(job) => {
                startup.prepare_pending = None;
                startup.prepare = Some(job);
            }
            Err(error) if error.is_full() => {}
            Err(error) => {
                startup.prepare_pending = None;
                startup.failed_generation = Some(generation);
                let fatal = startup
                    .pending_boot
                    .as_ref()
                    .is_some_and(boot_failure_is_fatal);
                if let Some(error) = fail_startup(&mut state.session, fatal, error.to_string()) {
                    return Some(error);
                }
            }
        }
    }
    None
}

/// Begin validation for the pending boot when the profile is bound and no
/// validation is in flight: take the boot and queue its validation demand.
/// Returns the startup error when the template lookup fails fatally.
fn begin_validation(
    state: &mut PanelState,
    startup: &mut StartupPreparation,
    generation: u64,
) -> Option<window::PanelError> {
    if !(state.session.profile_bound()
        && startup.validate.is_none()
        && startup.validate_pending.is_none()
        && startup.pending_boot.is_some())
    {
        return None;
    }
    let boot = startup.pending_boot.take().expect("pending boot");
    let fatal = boot_failure_is_fatal(&boot);
    match state.session.template_for_validation() {
        Ok(template) => {
            state.session.clear_message();
            state.session.set_profile_preparing(true);
            startup.validate_pending = Some(ProfileValidatePending {
                boot,
                pending: ValidationPending::new(generation, template),
            });
        }
        Err(error) => {
            if let Some(error) = fail_startup(&mut state.session, fatal, error.to_string()) {
                return Some(error);
            }
        }
    }
    None
}

/// Submit the pending validation demand, promoting it to an in-flight job or
/// recording a non-full submit failure. Returns the startup error on failure.
fn poll_validation_submission(
    state: &mut PanelState,
    startup: &mut StartupPreparation,
) -> Option<window::PanelError> {
    let pending = startup.validate_pending.as_ref()?;
    match pending.pending.submit() {
        Ok(job) => {
            let pending = startup
                .validate_pending
                .take()
                .expect("validation demand retained");
            startup.validate = Some(ProfileValidateJob {
                boot: pending.boot,
                job,
            });
        }
        Err(error) if error.is_full() => {}
        Err(error) => {
            let pending = startup
                .validate_pending
                .take()
                .expect("validation demand retained");
            let fatal = boot_failure_is_fatal(&pending.boot);
            if let Some(error) = fail_startup(&mut state.session, fatal, error.to_string()) {
                return Some(error);
            }
        }
    }
    None
}
