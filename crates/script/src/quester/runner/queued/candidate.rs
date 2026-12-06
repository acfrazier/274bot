//! The next candidate of the queue: its pair role, its operator loadouts, and
//! its Path compile submitted off the pump.
use super::*;
use crate::local_state::OperatorLoadouts;
use crate::native::ScriptFailure;
use crate::preparation::{PreparationInput, PreparationKind, PreparedTask};
use crate::quester::registry::PathBytes;
use api::game_data::SelectedGameData;
use api::identity::{Scope, SlotKey};
use api::quest_facts::QuestCatalog;
use api::selected::FamilyPreparation;
use nav_planner::contract::NavLease;
use std::task::Poll;

/// The worker a candidate's preparation submitted, or the error it stopped with.
type PreparedWorker =
    Result<PreparedTask<Result<Arc<CompiledPath>, Arc<str>>>, preparation::PreparationError>;

impl QueuedQuester {
    pub(super) fn tick_candidate(
        &mut self,
        tick: &mut NativeTick<'_>,
    ) -> Result<Option<ScriptFlow>, ScriptFailure> {
        let Some(index) = self.queue.next_candidate() else {
            return Ok(None);
        };
        let gang = match self.candidate_gang(tick, index) {
            Ok(gang) => gang,
            Err(flow) => return Ok(Some(flow)),
        };
        let id: Arc<str> = Arc::from(self.queue.id(index).expect("selected queue row"));
        let operator = match self.candidate_operator(tick, index, &id) {
            Ok(operator) => operator,
            Err(flow) => return Ok(Some(flow)),
        };
        self.submit_candidate(tick, index, id, gang, operator)
    }

    /// The pair role of a candidate: `Ok(None)` for an unpaired Path. `Err`
    /// ends the tick with its flow.
    fn candidate_gang(
        &mut self,
        tick: &mut NativeTick<'_>,
        index: usize,
    ) -> Result<Option<crate::quester::pair::Gang>, ScriptFlow> {
        let paired = crate::quester::pair::PairQuest::from_path(
            self.queue.id(index).expect("selected queue row"),
        )
        .is_some();
        if !paired {
            return Ok(None);
        }
        match self.prepare_pair_role(index, tick) {
            Poll::Pending => {
                self.publish(tick.output, NativePhase::Waiting);
                Err(ScriptFlow::Continue)
            }
            Poll::Ready(Ok(gang)) => Ok(Some(gang)),
            Poll::Ready(Err(error)) => {
                self.queue
                    .mark_blocked(index, Arc::from(format!("partner admission: {error:?}")));
                self.refresh_fields();
                Err(ScriptFlow::Continue)
            }
        }
    }

    /// The operator's loadouts for a candidate. `Err` ends the tick with its flow.
    fn candidate_operator(
        &mut self,
        tick: &mut NativeTick<'_>,
        index: usize,
        id: &Arc<str>,
    ) -> Result<crate::local_state::OperatorLoadouts, ScriptFlow> {
        match tick.operator_loadouts() {
            Ok(operator) => Ok(operator),
            Err(code @ api::local_state::ErrorCode::NotReady { .. }) => {
                tick.output.log(
                    api::hostlog::Level::Info,
                    &format!("quester queue: Path {id} waits for operator loadouts: {code}"),
                );
                self.publish(tick.output, NativePhase::Waiting);
                Err(ScriptFlow::Continue)
            }
            Err(code) => {
                self.queue
                    .mark_blocked(index, Arc::from(format!("operator loadouts: {code}")));
                self.refresh_fields();
                Err(ScriptFlow::Continue)
            }
        }
    }

    /// Submits the candidate's Path compile off the pump, and traces the submission.
    fn submit_candidate(
        &mut self,
        tick: &mut NativeTick<'_>,
        index: usize,
        id: Arc<str>,
        gang: Option<crate::quester::pair::Gang>,
        operator: crate::local_state::OperatorLoadouts,
    ) -> Result<Option<ScriptFlow>, ScriptFailure> {
        let bytes = self.queue.path_bytes(index);
        let selected = Arc::clone(&self.selected);
        let quests = Arc::clone(&self.quests);
        let nav = tick.frame().compiled().nav.cloned();
        self.active_index = Some(index);
        let input = PreparationInput::new(
            self.run.run,
            bytes.as_ref().map_or(0, |source| source.as_ref().len()),
            2 * 1024 * 1024,
            2 * 1024 * 1024,
        );
        let slot = SlotKey::from_incarnation(self.run.slot);
        let worker = match (input, slot) {
            (Ok(input), Some(slot)) => preparation::submit(
                PreparationKind::Profile,
                Scope::Slot(slot),
                input.with_quester_progress_compile(),
                move |cap| {
                    compile_candidate(
                        cap,
                        CandidateCompile {
                            id: &id,
                            bytes,
                            selected: &selected,
                            quests: &quests,
                            gang,
                            operator: &operator,
                            nav: nav.as_ref(),
                        },
                    )
                },
            ),
            (Err(error), _) => Err(error.into()),
            (_, None) => {
                self.queue
                    .mark_blocked(index, "Path preparation: slot not bound".into());
                self.refresh_fields();
                self.dirty = true;
                self.publish(tick.output, NativePhase::Preparing);
                return Ok(Some(ScriptFlow::Continue));
            }
        };
        self.note_submission(tick, index, worker);
        self.dirty = true;
        self.publish(tick.output, NativePhase::Preparing);
        Ok(Some(ScriptFlow::Continue))
    }

    /// Keeps the submitted worker, or records why the candidate waits or is
    /// blocked.
    fn note_submission(&mut self, tick: &mut NativeTick<'_>, index: usize, worker: PreparedWorker) {
        match worker {
            Ok(worker) => {
                tick.output.log(
                    api::hostlog::Level::Info,
                    &format!(
                        "quester queue: preparing next Path {}",
                        self.queue.id(index).expect("selected queue row")
                    ),
                );
                self.preparing = Some(worker);
            }
            Err(preparation::PreparationError::Refused(api::work::SubmissionRefusal::Full)) => {
                // No Path failed. The bounded queue retains this candidate
                // and the next game tick retries admission without blocking.
                self.active_index = None;
            }
            Err(error) => {
                self.queue
                    .mark_blocked(index, Arc::from(format!("Path preparation: {error}")));
                self.refresh_fields();
            }
        }
    }
}

/// The inputs of one candidate's Path compile.
struct CandidateCompile<'a> {
    id: &'a str,
    bytes: Option<PathBytes>,
    selected: &'a SelectedGameData,
    quests: &'a QuestCatalog,
    gang: Option<crate::quester::pair::Gang>,
    operator: &'a OperatorLoadouts,
    nav: Option<&'a NavLease>,
}

/// The Path compile the preparation thread runs for a candidate; its failure
/// is the reason the queue shows.
fn compile_candidate(
    cap: &mut FamilyPreparation,
    job: CandidateCompile<'_>,
) -> Result<Arc<CompiledPath>, Arc<str>> {
    let Some(bytes) = job.bytes else {
        return Err(Arc::from(format!("Path {} is unavailable", job.id)));
    };
    crate::quester::compile::compile_path_for_gang(
        bytes.as_ref(),
        crate::quester::compile::CompileSources {
            selected: job.selected,
            quests: job.quests,
            operator: job.operator,
            zones: job.nav.and_then(NavLease::zones),
        },
        cap,
        job.gang,
    )
    .map_err(compile_failure)
}

/// The reason a Path compile failed, as the queue shows it.
fn compile_failure(error: crate::quester::compile::CompileError) -> Arc<str> {
    let detail = error.detail.as_deref().unwrap_or("Path compilation failed");
    Arc::from(match &error.step {
        Some(step) => format!("{} [{}]: {detail}", error.code, step.0),
        None => format!("{}: {detail}", error.code),
    })
}
