//! Assignment snapshots over one durable batch: which profile assignment
//! transitions the last owning job made, in submission order.

use vault::{Profile, ScriptAssignment, VaultChange};

use super::{AssignmentChange, Job};
use crate::operations::OperationId;

struct AssignmentNameState<'a> {
    username: &'a str,
    uid: Option<i32>,
}

/// Assignment snapshots are keyed by the profile UID, which is unchanged
/// across a rename. References point into the durable store or queued changes;
/// only the final log records clone assignment fields.
struct AssignmentState<'a> {
    uid: i32,
    initial: Option<&'a ScriptAssignment>,
    current: Option<&'a ScriptAssignment>,
    current_name: Option<&'a str>,
    log_name: Option<&'a str>,
    owner: Option<(OperationId, &'static str)>,
}

pub(super) fn durable_assignment_changes<'a>(
    store: &'a host_play::profile_vault::ProfileStore,
    batch: &'a [Job],
) -> Vec<(OperationId, &'static str, AssignmentChange)> {
    // Keep parameter-only batches allocation-free. The conservative check
    // allows rename pairs through when their destination does not exist yet.
    if !might_change_assignment(store, batch) {
        return Vec::new();
    }
    let (mut names, mut states) = collect_assignment_names(store, batch);
    apply_batch_changes(batch, &mut names, &mut states);
    final_assignment_changes(states)
}

/// Whether any job in the batch can change an assignment.
fn might_change_assignment(store: &host_play::profile_vault::ProfileStore, batch: &[Job]) -> bool {
    batch.iter().any(|job| job_changes_assignment(store, job))
}

/// Whether one job's changes can change an assignment.
fn job_changes_assignment(store: &host_play::profile_vault::ProfileStore, job: &Job) -> bool {
    job.changes
        .iter()
        .any(|change| change_changes_assignment(store, change))
}

/// Whether one queued change touches an assignment.
fn change_changes_assignment(
    store: &host_play::profile_vault::ProfileStore,
    change: &VaultChange,
) -> bool {
    match change {
        VaultChange::Upsert(profile) => {
            let after = profile.settings.script_assignment.as_ref();
            match store.get(&profile.username) {
                Some(before) => {
                    before.uid != profile.uid || before.settings.script_assignment.as_ref() != after
                }
                None => after.is_some(),
            }
        }
        VaultChange::Remove(username) => store
            .get(username)
            .is_some_and(|profile| profile.settings.script_assignment.is_some()),
    }
}

/// The changed profile names and the assignment states they seed, in the
/// order the batch first touches them.
fn collect_assignment_names<'a>(
    store: &'a host_play::profile_vault::ProfileStore,
    batch: &'a [Job],
) -> (Vec<AssignmentNameState<'a>>, Vec<AssignmentState<'a>>) {
    let mut names: Vec<AssignmentNameState<'a>> = Vec::new();
    let mut states: Vec<AssignmentState<'a>> = Vec::new();
    for job in batch {
        for change in &job.changes {
            let username = change.username();
            if names.iter().any(|name| name.username == username) {
                continue;
            }
            let profile = store.get(username);
            names.push(AssignmentNameState {
                username,
                uid: profile.map(|profile| profile.uid),
            });
            if let Some(profile) = profile {
                if !states.iter().any(|state| state.uid == profile.uid) {
                    let assignment = profile.settings.script_assignment.as_ref();
                    states.push(AssignmentState {
                        uid: profile.uid,
                        initial: assignment,
                        current: assignment,
                        current_name: Some(profile.username.as_str()),
                        log_name: Some(profile.username.as_str()),
                        owner: None,
                    });
                }
            }
        }
    }
    (names, states)
}

/// Walk the batch's changes, moving each assignment state's ownership to
/// the job that last changed it.
fn apply_batch_changes<'a>(
    batch: &'a [Job],
    names: &mut Vec<AssignmentNameState<'a>>,
    states: &mut Vec<AssignmentState<'a>>,
) {
    for job in batch {
        for change in &job.changes {
            match change {
                VaultChange::Upsert(profile) => {
                    apply_upsert(job, profile, names, states);
                }
                VaultChange::Remove(username) => {
                    apply_remove(job, username, names, states);
                }
            }
        }
    }
}

/// The index of a changed profile name in the collected names.
fn name_index(names: &[AssignmentNameState<'_>], username: &str) -> usize {
    names
        .iter()
        .position(|name| name.username == username)
        .expect("every changed profile name was collected")
}

/// Drop the state a rename's source name owned when its value moves to the
/// destination uid, and re-point the name at the destination.
fn rehome_renamed_state<'a>(
    job: &Job,
    profile: &Profile,
    names: &mut Vec<AssignmentNameState<'a>>,
    states: &mut Vec<AssignmentState<'a>>,
) {
    let index = name_index(names, profile.username.as_str());
    if let Some(previous_uid) = names[index].uid {
        if previous_uid != profile.uid {
            release_owned_state(job, profile.username.as_str(), previous_uid, states);
        }
    }
    names[index].uid = Some(profile.uid);
}

/// Hand the value the state of `uid` still holds for `username` to its
/// owner job, then empty the state.
fn release_owned_state<'a>(
    job: &Job,
    username: &str,
    uid: i32,
    states: &mut Vec<AssignmentState<'a>>,
) {
    let Some(state_index) = states.iter().position(|state| state.uid == uid) else {
        return;
    };
    let state = &mut states[state_index];
    if state.current_name != Some(username) {
        return;
    }
    if state.current.is_some() {
        state.owner = Some((job.op, job.assignment_action));
    }
    state.current = None;
    state.current_name = None;
}

/// Apply one upsert: rehome a rename source first, then own the state of
/// the destination uid when its assignment differs.
fn apply_upsert<'a>(
    job: &Job,
    profile: &'a Profile,
    names: &mut Vec<AssignmentNameState<'a>>,
    states: &mut Vec<AssignmentState<'a>>,
) {
    rehome_renamed_state(job, profile, names, states);
    let state_index = match states.iter().position(|state| state.uid == profile.uid) {
        Some(index) => index,
        None => {
            states.push(AssignmentState {
                uid: profile.uid,
                initial: None,
                current: None,
                current_name: None,
                log_name: None,
                owner: None,
            });
            states.len() - 1
        }
    };
    let state = &mut states[state_index];
    let after = profile.settings.script_assignment.as_ref();
    if state.current != after {
        state.owner = Some((job.op, job.assignment_action));
    }
    state.current = after;
    state.current_name = Some(profile.username.as_str());
    state.log_name = Some(profile.username.as_str());
}

/// Apply one remove: the state owned under the removed name loses its
/// value to its owner job.
fn apply_remove<'a>(
    job: &Job,
    username: &str,
    names: &mut Vec<AssignmentNameState<'a>>,
    states: &mut Vec<AssignmentState<'a>>,
) {
    let index = name_index(names, username);
    if let Some(uid) = names[index].uid.take() {
        release_owned_state(job, username, uid, states);
    }
}

/// The states whose assignment changed, each with its owning job.
fn final_assignment_changes(
    states: Vec<AssignmentState<'_>>,
) -> Vec<(OperationId, &'static str, AssignmentChange)> {
    states
        .into_iter()
        .filter_map(|state| {
            if state.initial == state.current {
                return None;
            }
            let (op, action) = state.owner?;
            let username = state.current_name.or(state.log_name)?;
            Some((
                op,
                action,
                AssignmentChange::new(username, state.initial, state.current),
            ))
        })
        .collect()
}
