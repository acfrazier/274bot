use std::sync::Arc;

use crate::scripts::{CardSource, Scripts};

use super::work::{TranspileClient, TranspileFault, TranspileJob, TranspileResult};
use super::TranspileError;

impl Scripts {
    /// Request one card's preparation through WorkAdmission for the panel
    /// warmup queue. Full is retained as one bounded demand.
    pub fn request_transpile(
        &mut self,
        source: CardSource,
        lookup: &str,
    ) -> Result<(), TranspileError> {
        let source = source.to_script();
        self.request_transpile_for(TranspileClient::PanelQueue, source, lookup)
            .map(|_| ())
    }

    /// Request one card's preparation for the panel's external file loader.
    /// `Ok(false)` means the single worker slot belongs to another client;
    /// the loader should retain its request and retry on a later dispatch.
    pub fn request_external_loader_transpile(
        &mut self,
        source: CardSource,
        lookup: &str,
    ) -> Result<bool, TranspileError> {
        let source = source.to_script();
        self.request_transpile_for(TranspileClient::ExternalLoader, source, lookup)
    }

    pub fn external_loader_transpile_pending(&self) -> bool {
        self.transpile_pending_for(TranspileClient::ExternalLoader)
    }

    pub fn take_external_loader_transpile_result(
        &mut self,
        source: CardSource,
        lookup: &str,
    ) -> Option<Result<(), TranspileError>> {
        let source = source.to_script();
        self.take_transpile_result_for(TranspileClient::ExternalLoader, source, lookup)
    }

    fn request_transpile_for(
        &mut self,
        client: TranspileClient,
        source: script::ScriptSource,
        lookup: &str,
    ) -> Result<bool, TranspileError> {
        if let Some(job) = self.async_work.transpile.as_ref() {
            let (active_client, active_source, active_lookup) = match job {
                TranspileJob::Pending {
                    client,
                    source,
                    lookup,
                    ..
                }
                | TranspileJob::Running {
                    client,
                    source,
                    lookup,
                    ..
                } => (*client, *source, lookup.as_str()),
            };
            return Ok(active_client == client
                && active_source == source
                && active_lookup == lookup);
        }
        if let Some(result) = self.async_work.transpile_result.as_ref() {
            return Ok(result.client == client
                && result.source == source
                && result.lookup == lookup);
        }
        if self.js.js_is_ready(source, lookup) {
            let generation = self.async_work.next_generation();
            self.async_work.transpile_generation = generation;
            self.async_work.transpile_result = Some(TranspileResult {
                generation,
                client,
                source,
                lookup: lookup.to_string(),
                result: Ok(()),
            });
            return Ok(true);
        }
        let snapshot = self.card_preparation_snapshot_arc(source, lookup)?;
        let generation = self.async_work.next_generation();
        self.async_work.transpile_generation = generation;
        self.async_work.transpile = Some(TranspileJob::Pending {
            generation,
            client,
            source,
            lookup: lookup.to_string(),
            snapshot,
        });
        self.submit_transpile_job();
        match self.async_work.transpile_result.take() {
            Some(result) => match result.result {
                Ok(()) => Ok(true),
                Err(error) => Err(error),
            },
            None => Ok(true),
        }
    }

    pub fn transpile_pending(&self) -> bool {
        self.transpile_pending_for(TranspileClient::PanelQueue)
    }

    fn transpile_pending_for(&self, client: TranspileClient) -> bool {
        self.async_work
            .transpile
            .as_ref()
            .is_some_and(|job| match job {
                TranspileJob::Pending { client: active, .. }
                | TranspileJob::Running { client: active, .. } => *active == client,
            })
    }

    pub fn take_transpile_result(
        &mut self,
    ) -> Option<(CardSource, String, Result<(), TranspileError>)> {
        let result = self.async_work.transpile_result.as_ref()?;
        if result.generation != self.async_work.transpile_generation
            || result.client != TranspileClient::PanelQueue
        {
            return None;
        }
        let result = self.async_work.transpile_result.take()?;
        Some((
            CardSource::from_script(result.source),
            result.lookup,
            result.result,
        ))
    }

    fn take_transpile_result_for(
        &mut self,
        client: TranspileClient,
        source: script::ScriptSource,
        lookup: &str,
    ) -> Option<Result<(), TranspileError>> {
        let matches = self
            .async_work
            .transpile_result
            .as_ref()
            .is_some_and(|result| {
                result.generation == self.async_work.transpile_generation
                    && result.client == client
                    && result.source == source
                    && result.lookup == lookup
            });
        if matches {
            self.async_work
                .transpile_result
                .take()
                .map(|result| result.result)
        } else {
            None
        }
    }
    /// Synchronous receipt for non-interactive live setup before its session
    /// begins pumping. Interactive callers use `request_transpile`.
    pub fn transpile_blocking(
        &mut self,
        source: CardSource,
        lookup: &str,
    ) -> Result<(), TranspileError> {
        let source = source.to_script();
        loop {
            if self.request_transpile_for(TranspileClient::LiveSetup, source, lookup)? {
                break;
            }
            self.poll_transpile_job();
            if self.async_work.transpile_result.is_some()
                && !self.transpile_pending_for(TranspileClient::LiveSetup)
            {
                return Err(TranspileError(TranspileFault::ResultUncollected));
            }
            std::thread::yield_now();
        }
        loop {
            self.poll_transpile_job();
            if let Some(result) =
                self.take_transpile_result_for(TranspileClient::LiveSetup, source, lookup)
            {
                return result;
            }
            if !self.transpile_pending_for(TranspileClient::LiveSetup) {
                return Err(TranspileError(TranspileFault::NoResult));
            }
            std::thread::yield_now();
        }
    }
    fn submit_transpile_job(&mut self) {
        let Some(job) = self.async_work.transpile.take() else {
            return;
        };
        let TranspileJob::Pending {
            generation,
            client,
            source,
            lookup,
            snapshot,
        } = job
        else {
            self.async_work.transpile = Some(job);
            return;
        };
        let input = match script::preparation::PreparationInput::new(
            generation,
            snapshot.input_bytes(),
            snapshot.scratch_bytes(),
            snapshot.result_bytes(),
        ) {
            Ok(input) => input,
            Err(error) => {
                self.async_work.transpile_result = Some(TranspileResult {
                    generation,
                    client,
                    source,
                    lookup,
                    result: Err(TranspileError(TranspileFault::Worker(error.to_string()))),
                });
                return;
            }
        };
        let work = Arc::clone(&snapshot).cooperative_prepare();
        match script::preparation::submit_cooperative(
            script::preparation::PreparationKind::Card,
            api::identity::Scope::Process,
            input,
            work,
        ) {
            Ok(task) => {
                self.async_work.transpile = Some(TranspileJob::Running {
                    generation,
                    client,
                    source,
                    lookup,
                    snapshot,
                    task,
                });
            }
            Err(script::preparation::PreparationError::Refused(
                api::work::SubmissionRefusal::Full,
            )) => {
                self.async_work.transpile = Some(TranspileJob::Pending {
                    generation,
                    client,
                    source,
                    lookup,
                    snapshot,
                });
            }
            Err(error) => {
                self.async_work.transpile_result = Some(TranspileResult {
                    generation,
                    client,
                    source,
                    lookup,
                    result: Err(TranspileError(TranspileFault::Worker(error.to_string()))),
                });
            }
        }
    }

    pub(super) fn poll_transpile_job(&mut self) {
        let Some(job) = self.take_ready_transpile_job() else {
            return;
        };
        let TranspileJob::Running {
            generation,
            client,
            source,
            lookup,
            snapshot,
            task,
        } = job
        else {
            self.async_work.transpile = Some(job);
            return;
        };
        if generation != self.async_work.transpile_generation {
            return;
        }
        let result = self.transpile_join_outcome(source, &lookup, &snapshot, task);
        if let Err(error) = &result {
            self.show(format!("transpile {lookup}: {error}"));
        }
        self.async_work.transpile_result = Some(TranspileResult {
            generation,
            client,
            source,
            lookup,
            result,
        });
    }

    fn take_ready_transpile_job(&mut self) -> Option<TranspileJob> {
        let finished = match self.async_work.transpile.as_ref() {
            Some(TranspileJob::Running { task, .. }) => task.is_finished(),
            Some(TranspileJob::Pending { .. }) => false,
            None => return None,
        };
        if !finished {
            if matches!(
                self.async_work.transpile.as_ref(),
                Some(TranspileJob::Pending { .. })
            ) {
                self.submit_transpile_job();
                if let Some(result) = self.async_work.transpile_result.as_ref() {
                    if let Err(error) = &result.result {
                        self.show(format!("transpile {}: {error}", result.lookup));
                    }
                }
            }
            return None;
        }
        self.async_work.transpile.take()
    }

    fn transpile_join_outcome(
        &mut self,
        source: script::ScriptSource,
        lookup: &str,
        snapshot: &Arc<script_js::CardPreparationSnapshot>,
        task: script::preparation::PreparedTask<Result<script_js::CardPreparationOutcome, String>>,
    ) -> Result<(), TranspileError> {
        match task.join() {
            Ok(Ok(script_js::CardPreparationOutcome::Prepared(prepared))) => {
                self.commit_translated_prepared(prepared, source, lookup, snapshot)
            }
            Ok(Ok(script_js::CardPreparationOutcome::Unchanged)) => {
                if self.card_snapshot_current(source, lookup, snapshot)
                    && self.js.js_is_ready(source, lookup)
                {
                    Ok(())
                } else {
                    Err(TranspileError(TranspileFault::NoJavaScript))
                }
            }
            Ok(Ok(script_js::CardPreparationOutcome::Failed { error, failure })) => {
                self.js.record_failure(failure);
                Err(TranspileError(TranspileFault::Preparation(error)))
            }
            Ok(Ok(script_js::CardPreparationOutcome::Confirmed)) => {
                Err(TranspileError(TranspileFault::UnexpectedConfirmation))
            }
            Ok(Err(error)) => Err(TranspileError(TranspileFault::Preparation(error))),
            Err(error) => Err(TranspileError(TranspileFault::Worker(error.to_string()))),
        }
    }

    fn commit_translated_prepared(
        &mut self,
        prepared: script_js::PreparedCard,
        source: script::ScriptSource,
        lookup: &str,
        snapshot: &Arc<script_js::CardPreparationSnapshot>,
    ) -> Result<(), TranspileError> {
        if !self.card_snapshot_current(source, lookup, snapshot) {
            return Err(TranspileError(TranspileFault::CardChanged));
        }
        let card = self.js.commit_prepared_in_memory(prepared, true);
        if card.source == script::ScriptSource::File {
            self.queue_file_cards_persist(None);
        }
        Ok(())
    }

    fn card_preparation_snapshot_arc(
        &mut self,
        source: script::ScriptSource,
        lookup: &str,
    ) -> Result<Arc<script_js::CardPreparationSnapshot>, TranspileError> {
        Ok(Arc::new(
            self.js
                .card_preparation_snapshot(source, lookup, None)
                .map_err(|error| TranspileError(TranspileFault::Preparation(error)))?
                .force_prepare()
                .cache_even_if_unloadable(),
        ))
    }
}
