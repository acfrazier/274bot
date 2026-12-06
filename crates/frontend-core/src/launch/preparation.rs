//! The profile preparation pipeline: the owned inputs captured on the UI
//! thread, the cooperative preparation and final validation jobs waiting on
//! the shared worker, and their completions.

use std::sync::Arc;

use host_play::{SharedClientTemplate, ValidatedTemplate};

use super::errors::{ProfileError, ProfileFault, SubmitError};
use super::play::{ProfileTemplate, ValidatedProfile};
use super::progress::{latest_view, progress_channel, LatestProgress, ProgressView};

/// One capped process-profile reservation for captured inputs, decode
/// scratch, and the prepared shared-client template. Inline quest preparation
/// shares the profile's 32 MiB scratch and 32 MiB result caps. Its former
/// 8 MiB scratch / 2 MiB result charge is not reserved separately.
/// The combined peak is unmeasured.
const PROFILE_PREPARATION_INPUT_BYTES: usize = 64 * 1024 * 1024;
const PROFILE_PREPARATION_SCRATCH_BYTES: usize = 32 * 1024 * 1024;
const PROFILE_PREPARATION_RESULT_BYTES: usize = 32 * 1024 * 1024;

fn submit_error(error: script::preparation::PreparationError) -> SubmitError {
    match error {
        script::preparation::PreparationError::Refused(api::work::SubmissionRefusal::Full) => {
            SubmitError::full()
        }
        error => SubmitError::refused(error.to_string()),
    }
}

/// Owned inputs captured on the UI thread for one profile preparation.
pub(super) struct PreparationInputs {
    pub(super) options: host_play::ProfileOptions,
    pub(super) environment: host_play::profile::ProfileEnvironment,
    pub(super) state_root: host_play::local_state::StateRoot,
    pub(super) local_state: Arc<host_play::local_state::LocalStateService>,
    pub(super) saved_revision: u16,
}

/// A profile preparation waiting for the worker: the server profile is
/// resolved and its client template prepared, cooperatively, on the
/// WorkAdmission worker.
pub struct ProfilePreparation {
    pub(super) generation: u64,
    pub(super) inputs: Arc<PreparationInputs>,
    pub(super) observer: Box<host_play::progress::ProfileProgressObserver>,
    pub(super) latest: LatestProgress,
}

impl ProfilePreparation {
    /// The launcher generation these inputs were captured at.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The latest reported progress.
    pub fn progress(&self) -> Option<ProgressView> {
        latest_view(&self.latest)
    }

    /// Submit the preparation to the shared worker.
    pub fn submit(&self) -> Result<PreparationJob, SubmitError> {
        let input = script::preparation::PreparationInput::new(
            self.generation,
            PROFILE_PREPARATION_INPUT_BYTES,
            PROFILE_PREPARATION_SCRATCH_BYTES,
            PROFILE_PREPARATION_RESULT_BYTES,
        )
        .map_err(|error| SubmitError::refused(error.to_string()))?;
        let mut steps = PreparationSteps::new(Arc::clone(&self.inputs), (*self.observer).clone());
        let task = script::preparation::submit_cooperative(
            script::preparation::PreparationKind::Profile,
            api::identity::Scope::Process,
            input,
            move |worker| steps.step(worker),
        )
        .map_err(submit_error)?;
        Ok(PreparationJob {
            generation: self.generation,
            task,
            latest: Arc::clone(&self.latest),
        })
    }

    /// Submit the whole preparation and wait outside the worker (tests).
    #[cfg(any(test, feature = "test-support"))]
    pub fn run_blocking(&self) -> Result<ProfileTemplate, ProfileError> {
        self.submit()
            .map_err(|error| ProfileError(ProfileFault::Worker(error.to_string())))?
            .join()
    }
}

/// A submitted profile preparation.
pub struct PreparationJob {
    generation: u64,
    task: script::preparation::PreparedTask<Result<Arc<SharedClientTemplate>, ProfileError>>,
    latest: LatestProgress,
}

impl PreparationJob {
    /// A job whose worker returns `result` at once (tests), reporting
    /// `progress` as its latest progress.
    #[cfg(any(test, feature = "test-support"))]
    pub fn settled_for_test(
        generation: u64,
        result: Result<ProfileTemplate, ProfileError>,
        progress: ProgressView,
    ) -> Self {
        let result = result.map(|template| template.0);
        let result_bytes = std::mem::size_of_val(&result)
            + match &result {
                Ok(_) => 0,
                Err(error) => error.owned_bytes(),
            };
        let input = script::preparation::PreparationInput::new(generation, 0, 0, result_bytes)
            .expect("a tiny preparation input");
        let task = script::preparation::submit(
            script::preparation::PreparationKind::Profile,
            api::identity::Scope::Process,
            input,
            move |_| result,
        )
        .expect("the test worker admits one job");
        let (_, latest) = progress_channel(progress.to_host());
        Self {
            generation,
            task,
            latest,
        }
    }

    /// The launcher generation the job was captured at.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The latest reported progress.
    pub fn progress(&self) -> Option<ProgressView> {
        latest_view(&self.latest)
    }

    /// Whether the worker finished.
    pub fn is_finished(&self) -> bool {
        self.task.is_finished()
    }

    /// The prepared template, or why preparation failed.
    pub fn join(self) -> Result<ProfileTemplate, ProfileError> {
        self.task
            .join()
            .map_err(|error| ProfileError(ProfileFault::Worker(error.to_string())))
            .and_then(|result| result)
            .map(ProfileTemplate)
    }
}

/// A final resource validation waiting for the worker.
pub struct ValidationPending {
    generation: u64,
    template: ProfileTemplate,
    observer: Box<host_play::progress::ProfileProgressObserver>,
    latest: LatestProgress,
}

impl ValidationPending {
    /// Validate `template` before play, captured at launcher `generation`.
    pub fn new(generation: u64, template: ProfileTemplate) -> Self {
        let (observer, latest) = progress_channel(host_play::progress::ProfileProgress::steps(
            host_play::progress::ProfileProgressStage::FinalChecks,
            0,
            1,
        ));
        Self {
            generation,
            template,
            observer: Box::new(observer),
            latest,
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The latest reported progress.
    pub fn progress(&self) -> Option<ProgressView> {
        latest_view(&self.latest)
    }

    /// Submit the validation to the shared worker.
    pub fn submit(&self) -> Result<ValidationJob, SubmitError> {
        let input = script::preparation::PreparationInput::new(
            self.generation,
            std::mem::size_of::<Arc<SharedClientTemplate>>(),
            0,
            std::mem::size_of::<ValidatedTemplate>(),
        )
        .map_err(|error| SubmitError::refused(error.to_string()))?;
        let template = Arc::clone(&self.template.0);
        let observer = (*self.observer).clone();
        let task = script::preparation::submit(
            script::preparation::PreparationKind::Profile,
            api::identity::Scope::Process,
            input,
            move |_| validate_template(&template, &observer),
        )
        .map_err(submit_error)?;
        Ok(ValidationJob {
            generation: self.generation,
            task,
            latest: Arc::clone(&self.latest),
        })
    }
}

/// A submitted final validation.
pub struct ValidationJob {
    generation: u64,
    task: script::preparation::PreparedTask<Result<ValidatedTemplate, ProfileError>>,
    latest: LatestProgress,
}

impl ValidationJob {
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The latest reported progress.
    pub fn progress(&self) -> Option<ProgressView> {
        latest_view(&self.latest)
    }

    /// Whether the worker finished.
    pub fn is_finished(&self) -> bool {
        self.task.is_finished()
    }

    /// The validated template, or why validation failed.
    pub fn join(self) -> Result<ValidatedProfile, ProfileError> {
        self.task
            .join()
            .map_err(|error| ProfileError(ProfileFault::Worker(error.to_string())))
            .and_then(|result| result)
            .map(ValidatedProfile)
    }
}

/// One cooperative profile preparation on the WorkAdmission worker: the
/// first step resolves the server profile, later steps drive the template
/// preparation. No step waits on the network or the cache lock past the
/// template step wait, so a slow first-launch download never holds one
/// step long enough to look like a lost worker.
struct PreparationSteps {
    inputs: Arc<PreparationInputs>,
    observer: host_play::progress::ProfileProgressObserver,
    template: Option<host_play::TemplatePreparation>,
}

impl PreparationSteps {
    fn new(
        inputs: Arc<PreparationInputs>,
        observer: host_play::progress::ProfileProgressObserver,
    ) -> Self {
        Self {
            inputs,
            observer,
            template: None,
        }
    }

    fn step(
        &mut self,
        worker: &mut api::selected::FamilyPreparation,
    ) -> script::preparation::CooperativePreparationStep<
        Result<Arc<SharedClientTemplate>, ProfileError>,
    > {
        use host_play::progress::{ProfileProgress, ProfileProgressStage};
        use script::preparation::CooperativePreparationStep as Step;
        let Some(template) = self.template.as_mut() else {
            self.observer.report(ProfileProgress::steps(
                ProfileProgressStage::SelectingServerProfile,
                0,
                1,
            ));
            let inputs = &self.inputs;
            return match inputs.local_state.server_roster() {
                Err(host_play::local_state::ServerRosterError::NotReady) => Step::Continue {
                    completed: 0,
                    total: Some(1),
                },
                Err(error) => Step::Complete {
                    output: Err(ProfileError(ProfileFault::Resolve(error.to_string()))),
                    completed: 0,
                    total: Some(1),
                },
                Ok(roster) => match inputs.options.resolve_with_roster(
                    Some(inputs.saved_revision),
                    &inputs.environment,
                    &inputs.state_root,
                    &roster,
                ) {
                    Ok(selection) => {
                        self.observer.report(ProfileProgress::steps(
                            ProfileProgressStage::SelectingServerProfile,
                            1,
                            1,
                        ));
                        self.template = Some(selection.begin_template_preparation());
                        Step::Continue {
                            completed: 0,
                            total: None,
                        }
                    }
                    Err(error) => Step::Complete {
                        output: Err(ProfileError(ProfileFault::Resolve(error))),
                        completed: 0,
                        total: Some(1),
                    },
                },
            };
        };
        match template.step_on_worker(
            std::time::Instant::now() + host_play::TEMPLATE_STEP_WAIT,
            &self.observer,
            worker,
        ) {
            host_play::TemplateStep::Continue { completed, total } => {
                Step::Continue { completed, total }
            }
            host_play::TemplateStep::Complete(output) => Step::Complete {
                output: output.map_err(|error| ProfileError(ProfileFault::Prepare(error))),
                completed: 1,
                total: Some(1),
            },
        }
    }
}

/// How a finished preparation landed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreparationCompletion {
    /// The template is installed.
    Installed,
    /// The inputs changed while it ran; the result was dropped.
    Stale,
    /// Preparation failed (the error is returned beside this).
    Failed,
}

/// Validate the template with the captured observer (the worker body).
fn validate_template(
    template: &Arc<SharedClientTemplate>,
    observer: &host_play::progress::ProfileProgressObserver,
) -> Result<ValidatedTemplate, ProfileError> {
    template
        .validate_for_play_with_progress(observer)
        .map_err(|error| ProfileError(ProfileFault::Prepare(error)))
}
