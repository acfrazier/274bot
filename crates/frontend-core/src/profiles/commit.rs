//! One batch segment's durable commit: the audit snapshots taken before
//! the write, the commit itself, and the per-job reports it sends back.

use std::collections::HashMap;
use std::sync::mpsc::Sender;
use std::sync::Arc;

use host_play::profile_vault::ProfileStore;
use vault::{Profile, VaultChange};

use super::{rename_of, Job, ProfileAuditBefore, ProfileAuditKind, Written};

type AuditSnapshots = HashMap<(String, ProfileAuditKind), Arc<ProfileAuditBefore>>;

pub(super) fn commit_segment(
    store: &mut ProfileStore,
    batch: &[Job],
    report: &Sender<Written>,
) -> bool {
    let audit_snapshots = snapshot_audits(store, batch);
    let assignment_changes = super::assignment::durable_assignment_changes(store, batch);

    // Applied in submission order in one commit, so the stores end with
    // each profile's last value.
    let result = commit_batch(store, batch);
    if result.is_ok() {
        for (op, action, change) in &assignment_changes {
            change.log(*op, action);
        }
    }

    report_jobs(batch, &result, &audit_snapshots, store, report)
}

/// Snapshot each audited setting's value before the commit, shared across
/// the jobs that audit the same profile setting in this batch.
fn snapshot_audits(store: &ProfileStore, batch: &[Job]) -> AuditSnapshots {
    let mut audit_snapshots = AuditSnapshots::new();
    for job in batch {
        let Some(kind) = job.audit.as_ref() else {
            continue;
        };
        for change in &job.changes {
            let name = change.username();
            let key = (name.to_string(), kind.clone());
            if let std::collections::hash_map::Entry::Vacant(entry) = audit_snapshots.entry(key) {
                if let Some(profile) = store.get(name) {
                    entry.insert(Arc::new(audit_before(kind, profile)));
                }
            }
        }
    }
    audit_snapshots
}

/// The audited setting's value before the commit.
fn audit_before(kind: &ProfileAuditKind, profile: &Profile) -> ProfileAuditBefore {
    match kind {
        ProfileAuditKind::SurvivalCurePoison => {
            ProfileAuditBefore::SurvivalCurePoison(profile.settings.survival.cure_poison)
        }
        ProfileAuditKind::ScriptSettings(identity) => ProfileAuditBefore::ScriptSettings(
            profile.settings.script_settings.get(identity).cloned(),
        ),
    }
}

/// Commit the batch: a lone rename commits alone, the rest as one write.
fn commit_batch(store: &mut ProfileStore, batch: &[Job]) -> Result<(), String> {
    match batch {
        [job] if rename_of(job).is_some() => {
            let (old, profile) = rename_of(job).expect("checked");
            store.commit_rename(old, profile)
        }
        _ => {
            let changes: Vec<VaultChange> = batch
                .iter()
                .flat_map(|job| job.changes.iter().cloned())
                .collect();
            store.commit(&changes)
        }
    }
}

/// Report every job of the segment; `false` once the session stopped
/// listening.
fn report_jobs(
    batch: &[Job],
    result: &Result<(), String>,
    audit_snapshots: &AuditSnapshots,
    store: &ProfileStore,
    report: &Sender<Written>,
) -> bool {
    for (index, job) in batch.iter().enumerate() {
        let rest = &batch[index + 1..];
        let written = written_for(job, rest, result, audit_snapshots, store);
        if report.send(written).is_err() {
            return false;
        }
    }
    true
}

/// The result of one job of the segment: its commit outcome, whether later
/// jobs superseded it, the later jobs that wrote its profiles, each touched
/// profile's durable value, and its audit snapshot.
fn written_for(
    job: &Job,
    rest: &[Job],
    result: &Result<(), String>,
    audit_snapshots: &AuditSnapshots,
    store: &ProfileStore,
) -> Written {
    Written {
        op: job.op,
        result: result.clone(),
        superseded: superseded_by_rest(job, rest),
        later: later_ops(job, rest),
        durable: durable_values(store, job),
        audit_before: audit_before_of(job, audit_snapshots),
    }
}

/// Whether some later job wrote a profile this job wrote.
fn job_writes_name(next: &Job, name: &str) -> bool {
    next.changes.iter().any(|change| change.username() == name)
}

/// Whether every profile this job wrote is written by some later job.
fn superseded_by_rest(job: &Job, rest: &[Job]) -> bool {
    job.changes
        .iter()
        .all(|change| rest_written(rest, change.username()))
}

/// Whether some later job wrote `name`.
fn rest_written(rest: &[Job], name: &str) -> bool {
    rest.iter().any(|next| job_writes_name(next, name))
}

/// The later jobs that wrote a profile this job wrote, in submission order.
fn later_ops(job: &Job, rest: &[Job]) -> Vec<crate::operations::OperationId> {
    rest.iter()
        .filter(|next| job_writes_any(next, job))
        .map(|next| next.op)
        .collect()
}

/// Whether `next` wrote any profile `job` wrote.
fn job_writes_any(next: &Job, job: &Job) -> bool {
    job.changes
        .iter()
        .any(|change| job_writes_name(next, change.username()))
}

/// Each touched profile's durable value after the commit.
fn durable_values(store: &ProfileStore, job: &Job) -> Vec<(String, Option<Profile>)> {
    job.changes
        .iter()
        .map(|change| {
            let name = change.username();
            (name.to_string(), store.get(name).cloned())
        })
        .collect()
}

/// The job's audit snapshot, when it audits a setting in this batch.
fn audit_before_of(job: &Job, audit_snapshots: &AuditSnapshots) -> Option<Arc<ProfileAuditBefore>> {
    let kind = job.audit.as_ref()?;
    job.changes.iter().find_map(|change| {
        let key = (change.username().to_string(), kind.clone());
        audit_snapshots.get(&key).map(Arc::clone)
    })
}
