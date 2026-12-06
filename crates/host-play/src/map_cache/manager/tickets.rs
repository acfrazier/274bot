//! Work-admission ticket lifecycle for the map demand manager: submit, refresh and settle.

use crate::map_cache::bake_job::MapBakeJob;
use crate::map_cache::demand::{MapJobStatus, MapProgress, DEMAND_CATALOGUE};
use crate::map_cache::job::{
    ActiveJob, JobKey, ManagerJobs, MapBakeSpec, MapBakeTicket, PendingJob,
};
use crate::map_cache::manager::{is_terminal, status_for_job_error, MapDemandManager};
use crate::map_cache::profile::ArtifactKind;
use crate::map_cache::ready::ReadyMap;
use crate::map_cache::request::map_stage_from_progress;
use crate::map_cache::request::MapBakeResult;
use api::identity::{Scope, Settlement};
use api::process_condition::ProcessConditions;
use api::work::{JobSettlement, SubmissionRefusal, WorkAdmission};
use parking_lot::Mutex;
use script::work_admission::WorkService;
use std::collections::BTreeMap;
use std::sync::atomic::Ordering as AtomicOrdering;
use std::sync::{Arc, Weak};

impl MapDemandManager {
    pub(in crate::map_cache) fn try_submit_pending(&self, ordinary_turn: bool) {
        let shared = match WorkService::shared() {
            Ok(shared) => shared,
            Err(error) => {
                self.fail_pending(format!("WorkAdmission unavailable: {error}"));
                return;
            }
        };
        let capacity_sequence = shared.lock().publications().capacity().sequence();
        let mut jobs = self.inner.jobs.lock();
        if jobs.active.is_some() {
            return;
        }
        let Some(pending) = jobs.pending.take() else {
            return;
        };
        if !ordinary_turn && pending.capacity_sequence == Some(capacity_sequence) {
            jobs.pending = Some(pending);
            return;
        }
        self.submit_pending(&shared, &mut jobs, pending);
    }

    fn submit_pending(
        &self,
        shared: &Arc<Mutex<WorkService>>,
        jobs: &mut ManagerJobs,
        mut pending: PendingJob,
    ) {
        let job = match MapBakeJob::new(
            pending.input,
            self.inner.root.clone(),
            Arc::clone(&self.inner.producer),
            self.inner.shipped.clone(),
            pending.request,
            Arc::clone(&pending.active.demand),
        ) {
            Ok(job) => job,
            Err(error) => {
                mark_failed(&pending.active, error.to_string());
                return;
            }
        };
        let input = job.input;
        let mut service = shared.lock();
        let identity = match service.mint_identity(Scope::Process, None) {
            Ok(identity) => identity,
            Err(error) => {
                mark_failed(&pending.active, format!("WorkAdmission identity: {error}"));
                return;
            }
        };
        let conditions = ProcessConditions::new(service.incarnation());
        match service.try_submit::<MapBakeSpec, _>(identity, &input, job, &conditions) {
            Ok(ticket) => {
                pending.active.ticket = Some(MapBakeTicket::new(ticket));
                pending.active.progress_sequence = 0;
                *pending.active.status.lock() = MapJobStatus::Queued;
                jobs.active = Some(pending.active);
            }
            Err(refused) => {
                let (refusal, job) = refused.into_parts();
                if refusal == SubmissionRefusal::Full {
                    pending.request = job.request;
                    pending.capacity_sequence = Some(service.publications().capacity().sequence());
                    jobs.pending = Some(pending);
                } else {
                    mark_failed(
                        &pending.active,
                        format!("WorkAdmission refused map bake: {refusal}"),
                    );
                }
            }
        }
    }

    pub(in crate::map_cache) fn refresh_active(&self, ordinary_turn: bool) {
        let ticket = self
            .inner
            .jobs
            .lock()
            .active
            .as_ref()
            .and_then(|active| active.ticket);
        if let Some(ticket) = ticket {
            if !self.poll_active_ticket(ticket) {
                return;
            }
        }
        self.drop_settled_active();
        self.try_submit_pending(ordinary_turn);
        self.prune_ready_cache();
    }

    /// Returns `false` when WorkAdmission is unavailable and the refresh must stop.
    fn poll_active_ticket(&self, ticket: MapBakeTicket) -> bool {
        let shared = match WorkService::shared() {
            Ok(shared) => shared,
            Err(error) => {
                self.fail_active_ticket(ticket, format!("WorkAdmission unavailable: {error}"));
                return false;
            }
        };
        let (progress, terminal) = {
            let mut service = shared.lock();
            let work_ticket = ticket.work_ticket();
            let progress = service.progress(&work_ticket).cloned();
            let terminal = match service.borrow_terminal(&work_ticket) {
                Ok(Some(_)) => Some(service.consume(&work_ticket)),
                Ok(None) => None,
                Err(error) => Some(Err(error)),
            };
            (progress, terminal)
        };
        match terminal {
            Some(Ok(settlement)) => self.finish_ticket(ticket, settlement),
            Some(Err(error)) => {
                self.fail_active_ticket(ticket, format!("WorkAdmission terminal custody: {error}"))
            }
            None => {
                if let Some(progress) = progress {
                    self.record_progress(ticket, &progress);
                }
            }
        }
        true
    }

    fn record_progress(&self, ticket: MapBakeTicket, progress: &api::work::WorkProgress) {
        let mut jobs = self.inner.jobs.lock();
        let Some(active) = jobs
            .active
            .as_mut()
            .filter(|active| active.ticket == Some(ticket))
        else {
            return;
        };
        if progress.sequence() <= active.progress_sequence {
            return;
        }
        let Some(stage) = map_stage_from_progress(progress.phase()) else {
            return;
        };
        active.progress_sequence = progress.sequence();
        let completed = progress.completed();
        let total = progress.total();
        let message = match total {
            Some(total) => format!("completed {completed}/{total} units"),
            None => format!("completed {completed} units"),
        };
        let total = total.unwrap_or(completed);
        *active.status.lock() = MapJobStatus::Running(MapProgress {
            stage,
            completed,
            total,
            message,
        });
    }

    fn drop_settled_active(&self) {
        let mut jobs = self.inner.jobs.lock();
        if jobs.active.as_ref().is_some_and(|active| {
            active.ticket.is_none()
                && active.consumers.load(AtomicOrdering::Acquire) == 0
                && is_terminal(&active.status.lock())
        }) {
            jobs.active.take();
        }
    }

    fn prune_ready_cache(&self) {
        let mut cache = self.inner.ready.lock();
        cache.catalogues.retain(|_, ready| ready.strong_count() > 0);
        cache.images.retain(|_, ready| ready.strong_count() > 0);
        if cache.catalogues.is_empty() {
            cache.catalogues = BTreeMap::new();
        }
        if cache.images.is_empty() {
            cache.images = BTreeMap::new();
        }
    }

    pub(in crate::map_cache) fn fail_active_ticket(&self, ticket: MapBakeTicket, message: String) {
        let mut jobs = self.inner.jobs.lock();
        let Some(mut active) = jobs.active.take() else {
            return;
        };
        if active.ticket != Some(ticket) {
            jobs.active = Some(active);
            return;
        }
        active.ticket = None;
        active.descriptor = active.descriptor.clone().without_input();
        *active.status.lock() = MapJobStatus::Failed(message);
        if active.cancel_requested && active.consumers.load(AtomicOrdering::Acquire) == 0 {
            active.ready.lock().take();
        }
        if jobs.pending.is_none() {
            jobs.active = Some(active);
        }
    }

    pub(in crate::map_cache) fn finish_ticket(
        &self,
        ticket: MapBakeTicket,
        mut settlement: JobSettlement<MapBakeSpec>,
    ) {
        // Cache validation stays in the admitted worker. Reuse any immutable
        // owner still retained by a consumer when publishing that validated
        // identity, without nesting the cache and manager locks.
        if let Settlement::Completed(result) = &mut settlement {
            self.reuse_retained_owners(result);
        }
        let mut jobs = self.inner.jobs.lock();
        let Some(mut active) = jobs.active.take() else {
            return;
        };
        if active.ticket != Some(ticket) {
            jobs.active = Some(active);
            return;
        }
        active.ticket = None;
        let consumers = active.consumers.load(AtomicOrdering::Acquire);
        let ready_for_cache = match settlement {
            Settlement::Completed(result) => {
                self.settle_completed(&mut jobs, active, result, consumers)
            }
            Settlement::Failed(error) => {
                Self::settle_with_status(&mut jobs, active, status_for_job_error(error), consumers);
                None
            }
            Settlement::Cancelled(_) => {
                Self::settle_with_status(&mut jobs, active, MapJobStatus::Paused, consumers);
                None
            }
        };
        drop(jobs);
        if let Some((key, ready)) = ready_for_cache {
            self.cache_ready(key, &ready);
        }
    }

    fn reuse_retained_owners(&self, result: &mut MapBakeResult) {
        let (catalogue, images) = {
            let cache = self.inner.ready.lock();
            (
                cache
                    .catalogues
                    .get(&result.key.catalogue)
                    .and_then(Weak::upgrade),
                cache.images.get(&result.key.image).and_then(Weak::upgrade),
            )
        };
        if let Some(catalogue) = catalogue {
            result.ready.catalogue = catalogue;
        }
        if result.ready.images.is_some() {
            if let Some(images) = images {
                result.ready.images = Some(images);
            }
        }
    }

    fn settle_completed(
        &self,
        jobs: &mut ManagerJobs,
        mut active: ActiveJob,
        result: MapBakeResult,
        consumers: usize,
    ) -> Option<(JobKey, ReadyMap)> {
        if result.key != active.key
            || result.generation != active.generation
            || result.artifact != active.artifact
        {
            *active.status.lock() = MapJobStatus::Failed("stale map bake result rejected".into());
            active.descriptor = active.descriptor.clone().without_input();
            return None;
        }
        let ready_for_cache = if consumers != 0 {
            *active.ready.lock() = Some(result.ready.clone());
            Some((active.key, result.ready))
        } else {
            None
        };
        let wants_images = active.demand.load(AtomicOrdering::Acquire) != DEMAND_CATALOGUE;
        if active.artifact == ArtifactKind::Catalogue
            && wants_images
            && !active.cancel_requested
            && consumers != 0
            && jobs.pending.is_none()
        {
            self.queue_images_job(jobs, active);
        } else {
            Self::park_or_ready(jobs, active, consumers);
        }
        ready_for_cache
    }

    fn queue_images_job(&self, jobs: &mut ManagerJobs, mut active: ActiveJob) {
        active.artifact = ArtifactKind::Images;
        active.progress_sequence = 0;
        *active.status.lock() = MapJobStatus::Queued;
        match self.input_for(
            &active.descriptor,
            active.key,
            active.generation,
            ArtifactKind::Images,
        ) {
            Ok((input, request)) => {
                jobs.pending = Some(PendingJob {
                    active,
                    input,
                    request,
                    capacity_sequence: None,
                });
            }
            Err(error) => {
                *active.status.lock() = MapJobStatus::Failed(error.to_string());
                active.descriptor = active.descriptor.clone().without_input();
                if jobs.pending.is_none() {
                    jobs.active = Some(active);
                }
            }
        }
    }

    fn park_or_ready(jobs: &mut ManagerJobs, mut active: ActiveJob, consumers: usize) {
        active.descriptor = active.descriptor.clone().without_input();
        if active.cancel_requested && consumers == 0 {
            active.ready.lock().take();
            *active.status.lock() = MapJobStatus::Paused;
        } else {
            *active.status.lock() = MapJobStatus::Ready;
        }
        if jobs.pending.is_none() {
            jobs.active = Some(active);
        }
    }

    fn settle_with_status(
        jobs: &mut ManagerJobs,
        mut active: ActiveJob,
        status: MapJobStatus,
        consumers: usize,
    ) {
        *active.status.lock() = status;
        active.descriptor = active.descriptor.clone().without_input();
        if active.cancel_requested && consumers == 0 {
            active.ready.lock().take();
        }
        if jobs.pending.is_none() {
            jobs.active = Some(active);
        }
    }

    fn cache_ready(&self, key: JobKey, ready: &ReadyMap) {
        let mut cache = self.inner.ready.lock();
        cache
            .catalogues
            .insert(key.catalogue, Arc::downgrade(&ready.catalogue));
        if let Some(images) = &ready.images {
            cache.images.insert(key.image, Arc::downgrade(images));
        }
    }
}

fn mark_failed(active: &ActiveJob, message: String) {
    *active.status.lock() = MapJobStatus::Failed(message);
    active.ready.lock().take();
}
