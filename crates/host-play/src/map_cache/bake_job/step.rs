//! One cooperative step of the map bake job.

use crate::map_cache::bake_job::MapBakeJob;
#[cfg(test)]
use crate::map_cache::bake_job::MapBakeTestStepTimer;
use crate::map_cache::demand::{BakePlan, DEMAND_BAKE_IMAGES};
use crate::map_cache::error::MapCacheError;
use crate::map_cache::job::{ExclusiveAcquire, MapBakeJobStage, MutationLock, OpenReady};
use crate::map_cache::manager::publish_partial;
use crate::map_cache::profile::{cache_root_key, ArtifactKind};
use crate::map_cache::prune::PruneAdvance;
use crate::map_cache::ready::real_directory;
use crate::map_cache::request::{MapBakeCursorStep, MapBakeResult};
#[cfg(test)]
use crate::map_cache::MAP_BAKE_TEST_UNITS;
use api::work::{
    Checkpoint as WorkCheckpoint, CooperativeJob, MapBakePhase, RetainedState, StepContext,
    StepOutcome,
};
use nav_planner::map::MapError;
use std::sync::atomic::Ordering as AtomicOrdering;

impl MapBakeJob {
    pub(in crate::map_cache) fn step_once(
        &mut self,
        context: &mut StepContext<'_, MapBakePhase>,
        cursor_lock: &mut Option<MutationLock>,
    ) -> StepOutcome<MapBakeResult, MapCacheError> {
        if let Some(outcome) = self.checkpoint_gate(context) {
            return outcome;
        }
        if !matches!(self.stage, MapBakeJobStage::Cursor) {
            *cursor_lock = None;
        }
        self.dispatch_stage(context, cursor_lock)
    }

    fn checkpoint_gate(
        &mut self,
        context: &mut StepContext<'_, MapBakePhase>,
    ) -> Option<StepOutcome<MapBakeResult, MapCacheError>> {
        match context.checkpoint() {
            WorkCheckpoint::Continue => None,
            WorkCheckpoint::Yield => Some(StepOutcome::Yielded),
            WorkCheckpoint::Cancel(_) => Some(self.cancel()),
        }
    }

    fn dispatch_stage(
        &mut self,
        context: &mut StepContext<'_, MapBakePhase>,
        cursor_lock: &mut Option<MutationLock>,
    ) -> StepOutcome<MapBakeResult, MapCacheError> {
        match self.stage {
            MapBakeJobStage::PreparePaths => self.step_prepare_paths(context),
            MapBakeJobStage::Census => self.step_census(context),
            MapBakeJobStage::Prune => self.step_prune(context),
            MapBakeJobStage::OpenExisting => self.step_open_existing(context),
            MapBakeJobStage::PrepareCursor => self.step_prepare_cursor(context),
            MapBakeJobStage::Cursor => self.step_cursor(context, cursor_lock),
            MapBakeJobStage::Serialize => self.step_serialize(context),
            MapBakeJobStage::Finish => self.step_finish(context),
            MapBakeJobStage::Publish => self.step_publish(context),
            MapBakeJobStage::OpenPublished | MapBakeJobStage::Complete => {
                self.step_published(context)
            }
        }
    }

    fn step_prepare_paths(
        &mut self,
        context: &mut StepContext<'_, MapBakePhase>,
    ) -> StepOutcome<MapBakeResult, MapCacheError> {
        match self.prepare_paths() {
            Ok(true) => {
                self.stage = MapBakeJobStage::Census;
                self.consume_host_unit(context)
            }
            Ok(false) => self.consume_host_unit(context),
            Err(error) => self.fail(error),
        }
    }

    fn step_census(
        &mut self,
        context: &mut StepContext<'_, MapBakePhase>,
    ) -> StepOutcome<MapBakeResult, MapCacheError> {
        let result = match self.census_cursor.as_mut() {
            Some(cursor) => cursor.advance(),
            None => return self.fail(MapCacheError::Map(MapError::Path)),
        };
        match result {
            Ok(Some(census)) => match self.accept_census(census) {
                Ok(()) => self.consume_host_unit(context),
                Err(error) => self.fail(error),
            },
            Ok(None) => self.consume_host_unit(context),
            Err(error) => self.fail(error),
        }
    }

    fn step_prune(
        &mut self,
        context: &mut StepContext<'_, MapBakePhase>,
    ) -> StepOutcome<MapBakeResult, MapCacheError> {
        let result = match self.prune_cursor.as_mut() {
            Some(cursor) => cursor.advance(),
            None => return self.fail(MapCacheError::Map(MapError::Path)),
        };
        match result {
            Ok(PruneAdvance::Pending) => self.consume_host_unit(context),
            Ok(PruneAdvance::Stale) => {
                self.prune_cursor = None;
                self.start_census();
                self.consume_host_unit(context)
            }
            Ok(PruneAdvance::Complete) => {
                self.prune_cursor = None;
                self.roots_pruned = match self.roots_pruned.checked_add(1) {
                    Some(roots) => roots,
                    None => {
                        return self.fail(MapCacheError::Map(MapError::Limit(
                            "map-cache pruned roots",
                        )))
                    }
                };
                self.start_census();
                self.consume_host_unit(context)
            }
            Err(error) => self.fail(error),
        }
    }

    fn step_open_existing(
        &mut self,
        context: &mut StepContext<'_, MapBakePhase>,
    ) -> StepOutcome<MapBakeResult, MapCacheError> {
        match self.open_ready() {
            Ok(OpenReady::Busy) => self.consume_host_unit(context),
            Ok(OpenReady::Ready(Some(ready))) if self.ready_satisfies(&ready) => {
                self.ready_result = Some(ready);
                self.stage = MapBakeJobStage::Complete;
                self.consume_host_unit(context)
            }
            Ok(OpenReady::Ready(_)) => {
                self.stage = MapBakeJobStage::PrepareCursor;
                self.consume_host_unit(context)
            }
            Ok(OpenReady::Stale) => {
                self.start_census();
                self.consume_host_unit(context)
            }
            Err(error) => self.fail(error),
        }
    }

    fn step_prepare_cursor(
        &mut self,
        context: &mut StepContext<'_, MapBakePhase>,
    ) -> StepOutcome<MapBakeResult, MapCacheError> {
        if !self.paths_prepared {
            return self.restart_for_paths(context);
        }
        let lock = match self.acquire_stage_lock(context) {
            Ok(lock) => lock,
            Err(outcome) => return outcome,
        };
        let lock = match self.lock_unpublished(context, lock) {
            Ok(lock) => lock,
            Err(outcome) => return outcome,
        };
        match self.begin_cursor() {
            Ok(false) => {
                drop(lock);
                self.stage = MapBakeJobStage::OpenPublished;
                self.consume_host_unit(context)
            }
            Err(error) => self.fail(error),
            Ok(true) => self.enter_cursor_stage(context),
        }
    }

    fn restart_for_paths(
        &mut self,
        context: &mut StepContext<'_, MapBakePhase>,
    ) -> StepOutcome<MapBakeResult, MapCacheError> {
        if self.demand.load(AtomicOrdering::Acquire) == DEMAND_BAKE_IMAGES {
            self.start_census();
            self.stage = MapBakeJobStage::PreparePaths;
        } else {
            self.stage = MapBakeJobStage::OpenPublished;
        }
        self.consume_host_unit(context)
    }

    /// Opens the cursor's writer when its plan is known, then enters the cursor stage.
    fn enter_cursor_stage(
        &mut self,
        context: &mut StepContext<'_, MapBakePhase>,
    ) -> StepOutcome<MapBakeResult, MapCacheError> {
        if let Some(plan) = self.cursor.as_ref().and_then(|cursor| cursor.plan()) {
            if let Some(writer) = &self.writer {
                if writer.checkpoint().planned_units != plan.planned_units {
                    return self.fail(MapCacheError::Map(MapError::Invalid(
                        "shipped and local image plans differ",
                    )));
                }
            } else if let Err(error) = self.open_writer(plan) {
                return self.fail(error);
            }
        }
        self.stage = MapBakeJobStage::Cursor;
        self.consume_host_unit(context)
    }

    /// Acquires the cache mutation lock, or returns the outcome that defers or fails the step.
    fn acquire_stage_lock(
        &mut self,
        context: &mut StepContext<'_, MapBakePhase>,
    ) -> Result<MutationLock, StepOutcome<MapBakeResult, MapCacheError>> {
        match self.acquire_exclusive() {
            Ok(ExclusiveAcquire::Locked(lock)) => Ok(lock),
            Ok(ExclusiveAcquire::Busy) => Err(self.consume_host_unit(context)),
            Ok(ExclusiveAcquire::Stale) => {
                self.start_census();
                Err(self.consume_host_unit(context))
            }
            Err(error) => Err(self.fail(error)),
        }
    }

    /// Keeps the cache lock only while the ready directory is still unpublished.
    fn lock_unpublished(
        &mut self,
        context: &mut StepContext<'_, MapBakePhase>,
        lock: MutationLock,
    ) -> Result<MutationLock, StepOutcome<MapBakeResult, MapCacheError>> {
        match real_directory(&self.ready_path) {
            Ok(true) => {
                drop(lock);
                self.stage = MapBakeJobStage::OpenPublished;
                Err(self.consume_host_unit(context))
            }
            Ok(false) => Ok(lock),
            Err(error) => Err(self.fail(error)),
        }
    }

    fn step_cursor(
        &mut self,
        context: &mut StepContext<'_, MapBakePhase>,
        cursor_lock: &mut Option<MutationLock>,
    ) -> StepOutcome<MapBakeResult, MapCacheError> {
        if let Err(outcome) = self.ensure_cursor_lock(context, cursor_lock) {
            return outcome;
        }
        if let Some(outcome) = self.prepare_cursor_writer(context) {
            return outcome;
        }
        self.advance_cursor(context)
    }

    /// Output-capable cursor work keeps the cache lock for the whole batch; input-only
    /// preflight needs no cache ownership.
    fn ensure_cursor_lock(
        &mut self,
        context: &mut StepContext<'_, MapBakePhase>,
        cursor_lock: &mut Option<MutationLock>,
    ) -> Result<(), StepOutcome<MapBakeResult, MapCacheError>> {
        let planned = self
            .cursor
            .as_ref()
            .and_then(|cursor| cursor.plan())
            .is_some();
        if cursor_lock.is_some() || (self.writer.is_none() && !planned) {
            return Ok(());
        }
        let lock = self.acquire_stage_lock(context)?;
        let lock = self.lock_unpublished(context, lock)?;
        *cursor_lock = Some(lock);
        Ok(())
    }

    /// Opens the writer for a planned cursor, verifies one resumed unit, and checks
    /// that the writer and cursor agree on the plan. `None` means work continues.
    fn prepare_cursor_writer(
        &mut self,
        context: &mut StepContext<'_, MapBakePhase>,
    ) -> Option<StepOutcome<MapBakeResult, MapCacheError>> {
        if self.writer.is_none() {
            if let Some(plan) = self.cursor.as_ref().and_then(|cursor| cursor.plan()) {
                let outcome = match self.open_writer(plan) {
                    Ok(()) => self.consume_host_unit(context),
                    Err(error) => self.fail(error),
                };
                return Some(outcome);
            }
        }
        if let Err(error) = self.check_writer_plan() {
            return Some(self.fail(error));
        }
        let writer = self.writer.as_mut()?;
        match writer.verify_next_checkpoint_unit() {
            Ok(true) => Some(self.consume_host_unit(context)),
            Ok(false) => None,
            Err(error) => Some(self.fail(error)),
        }
    }

    fn check_writer_plan(&self) -> Result<(), MapCacheError> {
        if let (Some(plan), Some(writer)) = (
            self.cursor.as_ref().and_then(|cursor| cursor.plan()),
            self.writer.as_ref(),
        ) {
            if writer.checkpoint().planned_units != plan.planned_units {
                return Err(MapCacheError::Map(MapError::Invalid(
                    "shipped and local image plans differ",
                )));
            }
        }
        Ok(())
    }

    fn advance_cursor(
        &mut self,
        context: &mut StepContext<'_, MapBakePhase>,
    ) -> StepOutcome<MapBakeResult, MapCacheError> {
        let (result, completed, progress, plan) = {
            let writer = self.writer.as_mut();
            let cursor = match self.cursor.as_mut() {
                Some(cursor) => cursor,
                None => {
                    return self.fail(MapCacheError::Map(MapError::Invalid("map cursor absent")))
                }
            };
            #[cfg(test)]
            let units_before = context.units_this_slice();
            let result = cursor.step(context, writer);
            #[cfg(test)]
            MAP_BAKE_TEST_UNITS.fetch_add(
                u64::from(context.units_this_slice().saturating_sub(units_before)),
                AtomicOrdering::Relaxed,
            );
            (
                result,
                cursor.take_completed_units(),
                cursor.progress(),
                cursor.plan(),
            )
        };
        if let Err(error) = self.record_completed_units(completed) {
            return self.fail(error);
        }
        let final_progress = matches!(&result, Ok(MapBakeCursorStep::Completed(_)));
        self.publish_cursor_progress(context, progress, final_progress);
        self.settle_cursor_step(context, result, plan)
    }

    fn settle_cursor_step(
        &mut self,
        context: &mut StepContext<'_, MapBakePhase>,
        result: Result<MapBakeCursorStep, MapCacheError>,
        plan: Option<BakePlan>,
    ) -> StepOutcome<MapBakeResult, MapCacheError> {
        match result {
            Err(MapCacheError::Cancelled) => {
                if let Err(error) = self.persist_checkpoint() {
                    return self.fail(error);
                }
                self.fail(MapCacheError::Cancelled)
            }
            Err(error) => self.fail(error),
            Ok(MapBakeCursorStep::Cancelled) => self.cancel(),
            Ok(MapBakeCursorStep::Rejected(error)) if self.cursor_is_shipped => {
                self.fall_back_from_shipped(error)
            }
            Ok(MapBakeCursorStep::Rejected(error)) => self.fail(error),
            Ok(MapBakeCursorStep::Yielded) => self.yield_cursor_step(context, plan),
            Ok(MapBakeCursorStep::Completed(output)) => {
                self.cursor_output = Some(output);
                self.stage = MapBakeJobStage::Serialize;
                if let Err(error) = self.persist_checkpoint() {
                    return self.fail(error);
                }
                StepOutcome::Yielded
            }
        }
    }

    fn fall_back_from_shipped(
        &mut self,
        error: MapCacheError,
    ) -> StepOutcome<MapBakeResult, MapCacheError> {
        // Preserve the verified shipped prefix before either
        // a consented native fallback or a later demand.
        if let Err(error) = self.persist_checkpoint() {
            return self.fail(error);
        }
        if let Some(source) = &self.shipped {
            let key = cache_root_key(self.descriptor.revision(), self.input.artifact);
            let what = match self.input.artifact {
                ArtifactKind::Catalogue => "catalogue",
                ArtifactKind::Images => "terrain",
            };
            source.reject(key, what, &error);
        }
        self.shipped_bundle = None;
        self.shipped_catalogue_bundle = None;
        self.cursor = None;
        self.cursor_is_shipped = false;
        // The catalogue derive needs no consent, so it falls
        // back at once. Terrain falls back only with consent;
        // without it the demand settles catalogue-only.
        if self.input.artifact == ArtifactKind::Catalogue
            || self.demand.load(AtomicOrdering::Acquire) == DEMAND_BAKE_IMAGES
        {
            self.stage = MapBakeJobStage::PrepareCursor;
        } else {
            self.stage = MapBakeJobStage::OpenPublished;
        }
        StepOutcome::Yielded
    }

    fn yield_cursor_step(
        &mut self,
        context: &mut StepContext<'_, MapBakePhase>,
        plan: Option<BakePlan>,
    ) -> StepOutcome<MapBakeResult, MapCacheError> {
        if let Some(plan) = plan {
            if self
                .writer
                .as_ref()
                .is_some_and(|writer| writer.checkpoint().planned_units != plan.planned_units)
            {
                return self.fail(MapCacheError::Map(MapError::Invalid(
                    "shipped and local image plans differ",
                )));
            }
        }
        if let Some(outcome) = self.checkpoint_gate(context) {
            return outcome;
        }
        StepOutcome::Yielded
    }

    fn step_serialize(
        &mut self,
        context: &mut StepContext<'_, MapBakePhase>,
    ) -> StepOutcome<MapBakeResult, MapCacheError> {
        // The completed cursor result is owned separately; release its
        // scratch before host serialization allocates bounded JSON buffers.
        self.cursor = None;
        self.cursor_is_shipped = false;
        let lock = match self.acquire_stage_lock(context) {
            Ok(lock) => lock,
            Err(outcome) => return outcome,
        };
        if let Err(error) = self.serialize_output() {
            return self.fail(error);
        }
        self.stage = MapBakeJobStage::Finish;
        drop(lock);
        self.consume_host_unit(context)
    }

    fn step_finish(
        &mut self,
        context: &mut StepContext<'_, MapBakePhase>,
    ) -> StepOutcome<MapBakeResult, MapCacheError> {
        let lock = match self.acquire_stage_lock(context) {
            Ok(lock) => lock,
            Err(outcome) => return outcome,
        };
        let output = match self.bake_output.take() {
            Some(output) => output,
            None => {
                return self.fail(MapCacheError::Map(MapError::Invalid(
                    "map artifact manifest absent",
                )))
            }
        };
        let writer = match self.writer.take() {
            Some(writer) => writer,
            None => {
                return self.fail(MapCacheError::Map(MapError::Invalid(
                    "map artifact writer absent",
                )))
            }
        };
        if let Err(error) = writer.finish(output) {
            return self.fail(error);
        }
        self.stage = MapBakeJobStage::Publish;
        drop(lock);
        self.consume_host_unit(context)
    }

    fn step_publish(
        &mut self,
        context: &mut StepContext<'_, MapBakePhase>,
    ) -> StepOutcome<MapBakeResult, MapCacheError> {
        let lock = match self.acquire_stage_lock(context) {
            Ok(lock) => lock,
            Err(outcome) => return outcome,
        };
        if let Err(error) = publish_partial(&self.request.partial_dir, &self.ready_path) {
            return self.fail(error);
        }
        self.stage = MapBakeJobStage::OpenPublished;
        drop(lock);
        self.consume_host_unit(context)
    }

    fn step_published(
        &mut self,
        context: &mut StepContext<'_, MapBakePhase>,
    ) -> StepOutcome<MapBakeResult, MapCacheError> {
        if matches!(self.stage, MapBakeJobStage::Complete) {
            return self.step_complete(context);
        }
        match self.open_ready() {
            Ok(OpenReady::Busy) => self.consume_host_unit(context),
            Ok(OpenReady::Ready(Some(ready))) if self.ready_satisfies(&ready) => {
                self.ready_result = Some(ready);
                self.stage = MapBakeJobStage::Complete;
                self.consume_host_unit(context)
            }
            Ok(OpenReady::Ready(Some(_)))
                if self.input.artifact == ArtifactKind::Images
                    && self.demand.load(AtomicOrdering::Acquire) == DEMAND_BAKE_IMAGES
                    && !self.local_bake_started =>
            {
                self.stage = MapBakeJobStage::PrepareCursor;
                self.consume_host_unit(context)
            }
            Ok(OpenReady::Ready(_)) => self.fail(MapCacheError::Busy),
            Ok(OpenReady::Stale) => {
                self.start_census();
                self.consume_host_unit(context)
            }
            Err(error) => self.fail(error),
        }
    }

    fn step_complete(
        &mut self,
        context: &mut StepContext<'_, MapBakePhase>,
    ) -> StepOutcome<MapBakeResult, MapCacheError> {
        match context.checkpoint() {
            WorkCheckpoint::Continue => match self.take_work_result() {
                Ok(result) => StepOutcome::Completed(result),
                Err(error) => self.fail(error),
            },
            WorkCheckpoint::Yield => StepOutcome::Yielded,
            WorkCheckpoint::Cancel(_) => self.cancel(),
        }
    }
}

impl CooperativeJob for MapBakeJob {
    type Output = MapBakeResult;
    type Error = MapCacheError;
    type Phase = MapBakePhase;

    fn request_thread(&self) -> Option<api::work::RequestThread<'_>> {
        Some(api::work::RequestThread::new("274bot-map-bake"))
    }

    fn step(
        &mut self,
        context: &mut StepContext<'_, Self::Phase>,
    ) -> StepOutcome<Self::Output, Self::Error> {
        #[cfg(test)]
        let _step_timer = MapBakeTestStepTimer::start();
        // This guard is local to one invocation. It cannot survive a yield.
        let mut cursor_lock = None;
        loop {
            let outcome = self.step_once(context, &mut cursor_lock);
            match outcome {
                StepOutcome::Yielded => {
                    let progress_boundary = std::mem::take(&mut self.progress_boundary);
                    let needs_cursor_lock = matches!(self.stage, MapBakeJobStage::Cursor)
                        && cursor_lock.is_none()
                        && (self.writer.is_some()
                            || self
                                .cursor
                                .as_ref()
                                .and_then(|cursor| cursor.plan())
                                .is_some());
                    match context.checkpoint() {
                        WorkCheckpoint::Continue if self.cancel.load(AtomicOrdering::Acquire) => {
                            drop(cursor_lock);
                            return self.finish_cancel();
                        }
                        WorkCheckpoint::Continue if progress_boundary || needs_cursor_lock => {
                            return StepOutcome::Yielded;
                        }
                        WorkCheckpoint::Continue => {}
                        WorkCheckpoint::Yield => return StepOutcome::Yielded,
                        WorkCheckpoint::Cancel(_) => {
                            drop(cursor_lock);
                            return self.finish_cancel();
                        }
                    }
                }
                outcome => return outcome,
            }
        }
    }

    fn retained(&self) -> RetainedState {
        RetainedState::clean(self.input.charge.total_bytes().unwrap_or(usize::MAX))
    }
}
