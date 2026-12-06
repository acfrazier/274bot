use std::sync::Arc;
use std::time::Instant;

use api::local_state::{DomainEdit, DomainIdentity, DomainLease, ErrorCode, LocalStateDomain};

use super::files::StoreKey;
#[cfg(test)]
use super::knowledge;
#[cfg(test)]
use super::operator_settings::OperatorJob;
use super::store::{
    Cached, FileState, InFlight, Job, PendingRuntimeSetting, Readback, State, Store, WriteIntent,
};
use super::FILE_JOB_BURST;

/// Whether a preference job (its readback, or the save at the front of its
/// queue) could be taken now.
pub(crate) fn preference_job_due(state: &State, now: Instant) -> bool {
    state
        .stores
        .get(&StoreKey::Preferences)
        .is_some_and(|store| preference_store_due(store, state, now))
}

fn preference_store_due(store: &Store, state: &State, now: Instant) -> bool {
    (matches!(store.readback, Readback::Queued | Readback::QueuedAgain)
        && state.preference_readback_retry.due(now))
        || (store.in_flight.is_none()
            && !matches!(store.file, FileState::Cold)
            && store
                .queue
                .front()
                .is_some_and(|queued| queued.retry.due(now)))
}

/// The next job, or (as `Err`) when the earliest delayed retry falls due.
/// File stores come first in FIFO order, at most [`FILE_JOB_BURST`] in a row
/// while a preference job is due; then the preferences' readback, save, and
/// idle TRUNCATE checkpoint.
pub(crate) fn take_job(state: &mut State, now: Instant) -> Result<Job, Option<Instant>> {
    if state.shutdown {
        abandon_idle_readbacks(state);
    }
    let mut next: Option<Instant> = None;
    if state.servers.queued && !state.shutdown {
        earlier(&mut next, state.servers.retry.at);
    }
    if let Some(front) = state.servers.edits.front() {
        earlier(&mut next, front.retry.at);
    }
    let ctx = schedule_ctx(state, now);
    if let Some(job) = servers_job(state, now) {
        return Ok(job);
    }
    if let Some(job) = file_readback_job(state, now, &ctx) {
        return Ok(job);
    }
    if !ctx.bank_due
        && state
            .stores
            .iter()
            .any(|(key, store)| is_bank(key) && readback_queued(store))
    {
        earlier(&mut next, state.bank_readback_retry.at);
    }
    if let Some(job) = file_write_job(state, now, &ctx) {
        return Ok(job);
    }
    accumulate_file_retries(state, &mut next, now);
    if let Some(job) = file_turn_job(state, now, &ctx, &mut next) {
        return Ok(job);
    }
    if let Some(job) = preference_job(state, now, &mut next) {
        return Ok(job);
    }
    checkpoint_job(state, now, &mut next)
}

struct ScheduleCtx {
    bank_due: bool,
    pref_due: bool,
    file_turn: bool,
}

fn schedule_ctx(state: &State, now: Instant) -> ScheduleCtx {
    let pref_due = preference_job_due(state, now);
    ScheduleCtx {
        bank_due: state.bank_readback_retry.due(now),
        pref_due,
        file_turn: !(pref_due && state.file_job_streak >= FILE_JOB_BURST),
    }
}

fn earlier(next: &mut Option<Instant>, at: Option<Instant>) {
    if let Some(at) = at {
        *next = Some(next.map_or(at, |next| next.min(at)));
    }
}

fn files_only(key: &StoreKey) -> bool {
    !matches!(key, StoreKey::Preferences)
}

fn is_bank(key: &StoreKey) -> bool {
    matches!(key, StoreKey::BankHint { .. })
}

fn readback_queued(store: &Store) -> bool {
    matches!(store.readback, Readback::Queued | Readback::QueuedAgain)
}

fn runtime_scope(key: &StoreKey) -> bool {
    matches!(
        key,
        StoreKey::ScriptRuntimeSettings { .. }
            | StoreKey::Loadouts
            | StoreKey::AccountLoadouts { .. }
    )
}

fn abandon_idle_readbacks(state: &mut State) {
    let State {
        stores,
        preference_readback_retry,
        bank_readback_retry,
        runtime_readback_retries,
        ..
    } = &mut *state;
    for (key, store) in stores {
        let needed_by_write = matches!(store.file, FileState::Cold) && !store.queue.is_empty();
        if store.readback != Readback::Idle && !needed_by_write {
            store.readback = Readback::Idle;
            store.readbacks += 1;
            match key {
                StoreKey::Preferences => preference_readback_retry.at = None,
                StoreKey::BankHint { .. } => bank_readback_retry.at = None,
                StoreKey::ScriptRuntimeSettings { .. }
                | StoreKey::Loadouts
                | StoreKey::AccountLoadouts { .. } => {
                    runtime_readback_retries.remove(key);
                }
            }
        }
    }
}

fn servers_job(state: &mut State, now: Instant) -> Option<Job> {
    if state.servers.queued && !state.shutdown && state.servers.retry.due(now) {
        return Some(Job::Servers);
    }
    if let Some(mut job) = state
        .servers
        .edits
        .pop_front_if(|front| front.retry.due(now))
    {
        job.retry.first.get_or_insert(now);
        return Some(Job::ServerEdit(job));
    }
    None
}

fn file_readback_due(
    key: &StoreKey,
    store: &Store,
    ctx: &ScheduleCtx,
    now: Instant,
    state: &State,
) -> bool {
    ctx.file_turn
        && files_only(key)
        && readback_queued(store)
        && (ctx.bank_due || !is_bank(key))
        && (!runtime_scope(key)
            || state
                .runtime_readback_retries
                .get(key)
                .is_none_or(|retry| retry.due(now)))
}

fn file_readback_job(state: &mut State, now: Instant, ctx: &ScheduleCtx) -> Option<Job> {
    let key = state
        .stores
        .iter()
        .filter(|(key, store)| file_readback_due(key, store, ctx, now, state))
        .min_by_key(|(_, store)| store.readback_seq)
        .map(|(key, _)| key.clone())?;
    let store = state.stores.get_mut(&key).expect("found above");
    store.readback = match store.readback {
        Readback::QueuedAgain => Readback::InFlightAgain,
        _ => Readback::InFlight,
    };
    if ctx.pref_due {
        state.file_job_streak += 1;
    }
    Some(Job::Readback(key))
}

fn file_write_due(key: &StoreKey, store: &Store, ctx: &ScheduleCtx) -> bool {
    ctx.file_turn
        && files_only(key)
        && store.in_flight.is_none()
        && !matches!(store.file, FileState::Cold)
}

fn front_write_due(store: &Store, now: Instant) -> bool {
    store
        .queue
        .front()
        .is_some_and(|queued| queued.retry.due(now))
}

fn front_write_seq<'a>(
    key: &'a StoreKey,
    store: &Store,
    now: Instant,
) -> Option<(&'a StoreKey, u64)> {
    if front_write_due(store, now) {
        Some((key, store.queue.front().expect("checked due front").seq))
    } else {
        None
    }
}

fn file_write_job(state: &mut State, now: Instant, ctx: &ScheduleCtx) -> Option<Job> {
    let key = state
        .stores
        .iter()
        .filter(|(key, store)| file_write_due(key, store, ctx))
        .filter_map(|(key, store)| front_write_seq(key, store, now))
        .min_by_key(|(_, seq)| *seq)
        .map(|(key, _)| key.clone())?;
    if ctx.pref_due {
        state.file_job_streak += 1;
    }
    Some(take_write(state, key, now))
}

fn accumulate_file_retries(state: &State, next: &mut Option<Instant>, now: Instant) {
    for (key, store) in &state.stores {
        if !files_only(key) {
            continue;
        }
        if readback_queued(store) && runtime_scope(key) {
            earlier(
                next,
                state
                    .runtime_readback_retries
                    .get(key)
                    .and_then(|retry| retry.at),
            );
        }
        if store.in_flight.is_none() && !matches!(store.file, FileState::Cold) {
            if let Some(front) = store.queue.front().filter(|queued| !queued.retry.due(now)) {
                earlier(next, front.retry.at);
            }
        }
    }
}

fn file_turn_job(
    state: &mut State,
    now: Instant,
    ctx: &ScheduleCtx,
    next: &mut Option<Instant>,
) -> Option<Job> {
    if !ctx.file_turn {
        return None;
    }
    if let Some(job) = profile_job(state, now, ctx, next) {
        return Some(job);
    }
    match state.knowledge.take_job(now, state.shutdown) {
        Ok(job) => {
            if ctx.pref_due {
                state.file_job_streak += 1;
            }
            return Some(Job::Knowledge(job));
        }
        Err(at) => earlier(next, at),
    }
    match state.operator_settings.take_job(now, state.shutdown) {
        Ok(job) => {
            if ctx.pref_due {
                state.file_job_streak += 1;
            }
            return Some(Job::OperatorSettings(job));
        }
        Err(at) => earlier(next, at),
    }
    None
}

fn profile_job(
    state: &mut State,
    now: Instant,
    ctx: &ScheduleCtx,
    next: &mut Option<Instant>,
) -> Option<Job> {
    let front = state.profile_jobs.front()?;
    if front.retry.due(now) {
        let mut job = state.profile_jobs.pop_front().expect("front exists");
        job.retry.first.get_or_insert(now);
        if ctx.pref_due {
            state.file_job_streak += 1;
        }
        return Some(Job::Profiles(job));
    }
    earlier(next, front.retry.at);
    None
}

fn preference_job(state: &mut State, now: Instant, next: &mut Option<Instant>) -> Option<Job> {
    let store = state.stores.get_mut(&StoreKey::Preferences)?;
    if readback_queued(store) {
        if state.preference_readback_retry.due(now) {
            store.readback = match store.readback {
                Readback::QueuedAgain => Readback::InFlightAgain,
                _ => Readback::InFlight,
            };
            state.file_job_streak = 0;
            return Some(Job::Readback(StoreKey::Preferences));
        }
        earlier(next, state.preference_readback_retry.at);
    }
    if store.in_flight.is_none() && !matches!(store.file, FileState::Cold) {
        if let Some(front) = store.queue.front() {
            if front.retry.due(now) {
                state.file_job_streak = 0;
                return Some(take_write(state, StoreKey::Preferences, now));
            }
            earlier(next, front.retry.at);
        }
    }
    None
}

fn checkpoint_job(
    state: &State,
    now: Instant,
    next: &mut Option<Instant>,
) -> Result<Job, Option<Instant>> {
    if state.truncate.due && !state.shutdown {
        if state.truncate.retry_at.is_none_or(|at| at <= now) {
            return Ok(Job::Checkpoint);
        }
        earlier(next, state.truncate.retry_at);
    }
    Err(next.take())
}

/// The class a complete writer job is measured under: preference open or
/// refresh, preference save, the idle TRUNCATE, and file-store readbacks and
/// writes.
#[cfg(test)]
pub(crate) fn job_class(job: &Job) -> &'static str {
    match job {
        Job::Readback(StoreKey::Preferences) => "pref-readback",
        Job::Servers => "servers-readback",
        Job::ServerEdit(_) => "servers-edit",
        Job::Profiles(job) if job.what.starts_with("catalogue ") => job.what,
        Job::Profiles(_) => "profiles",
        Job::Write(StoreKey::Preferences, _) => "pref-save",
        Job::Checkpoint => "wal-truncate",
        Job::Readback(StoreKey::BankHint { .. }) => "bank-readback",
        Job::Write(StoreKey::BankHint { .. }, _) => "bank-write",
        Job::Readback(StoreKey::ScriptRuntimeSettings { .. }) => "runtime-settings-readback",
        Job::Write(StoreKey::ScriptRuntimeSettings { .. }, _) => "runtime-settings-save",
        Job::OperatorSettings(OperatorJob::Read) => "script-settings-readback",
        Job::OperatorSettings(OperatorJob::Edit(_)) => "script-settings-save",
        Job::Knowledge(knowledge::KnowledgeJob::Read { .. }) => "knowledge-readback",
        Job::Knowledge(knowledge::KnowledgeJob::Write(write)) => {
            if write.invalidating() {
                "knowledge-invalidate"
            } else {
                "knowledge-write"
            }
        }
        Job::Readback(_) => "loadouts-readback",
        Job::Write(..) => "loadouts-save",
    }
}

/// Take the front write of `key` into flight; a preference save's deadline
/// starts at its first attempt.
pub(crate) fn take_write(state: &mut State, key: StoreKey, now: Instant) -> Job {
    let store = state
        .stores
        .get_mut(&key)
        .expect("the caller found the store");
    let mut queued = store.queue.pop_front().expect("the caller found a write");
    queued.retry.first.get_or_insert(now);
    let setting = match &queued.intent {
        WriteIntent::Port(DomainEdit::ScriptRuntimeSettings(edit)) => Some(PendingRuntimeSetting {
            namespace: edit.namespace().to_string(),
            key: edit.key().to_string(),
            value: edit.value().map(Arc::from),
        }),
        _ => None,
    };
    store.in_flight = Some(InFlight {
        terminal: queued.terminal(),
        setting,
        publishing: false,
    });
    Job::Write(key, Box::new(queued))
}

pub(crate) fn lease_of(
    identity: &DomainIdentity,
    cached: &Cached,
) -> Result<DomainLease, ErrorCode> {
    DomainLease::try_new(
        identity.clone(),
        cached.version,
        cached.at,
        cached.snapshot.clone(),
    )
}

pub(crate) const fn domain_index(domain: LocalStateDomain) -> usize {
    match domain {
        LocalStateDomain::Preferences => 0,
        LocalStateDomain::BankHints => 1,
        LocalStateDomain::LoadoutsReferences => 2,
        LocalStateDomain::Knowledge => 3,
        LocalStateDomain::ScriptRuntimeSettings => 4,
        LocalStateDomain::OperatorScriptSettings => 5,
        LocalStateDomain::Servers => 6,
    }
}
