//! Test-only preference helpers: the change plan, the update stages and the wait
//! outcomes the live cells observe.

use super::*;

/// The changes that turn `before` into `after`: one per changed or removed
/// top-level member, or, for an object too long for one row, one per
/// changed or removed member of it (`<member>.<nested>`). A value too long
/// for one row that is not an object cannot be written.
#[cfg(any(test, feature = "test-support"))]
pub(in crate::local_state) fn preference_changes(
    before: &Map<String, Value>,
    after: &Map<String, Value>,
) -> Result<Vec<PreferenceChange>, ErrorCode> {
    let mut changes = Vec::new();
    for key in before.keys().filter(|key| !after.contains_key(*key)) {
        changes.push(PreferenceChange::remove(key)?);
    }
    for (key, value) in after {
        let old = before.get(key);
        if old == Some(value) {
            continue;
        }
        let text = value.to_string();
        if text.len() <= MAX_PREF_VALUE_BYTES {
            changes.push(PreferenceChange::set(key, &text)?);
            continue;
        }
        let Value::Object(members) = value else {
            return Err(ErrorCode::Validation {
                domain: LocalStateDomain::Preferences,
                reason: ValidationReason::TooLong,
            });
        };
        let old = match old {
            Some(Value::Object(old)) => Some(old),
            Some(_) => {
                // Not an object before: replace it with the members.
                changes.push(PreferenceChange::remove(key)?);
                None
            }
            None => None,
        };
        if let Some(old) = old {
            for gone in old.keys().filter(|member| !members.contains_key(*member)) {
                changes.push(PreferenceChange::remove(&format!("{key}.{gone}"))?);
            }
        }
        for (member, value) in members {
            if old.and_then(|old| old.get(member)) != Some(value) {
                changes.push(PreferenceChange::set(
                    &format!("{key}.{member}"),
                    &value.to_string(),
                )?);
            }
        }
    }
    Ok(changes)
}

/// One fixture-only preferences update in progress: its read, then write.
#[cfg(any(test, feature = "test-support"))]
pub(in crate::local_state) struct UpdateRun<F> {
    pub(super) merge: F,
    pub(super) stage: Stage,
    pub(super) reads: usize,
}

#[cfg(any(test, feature = "test-support"))]
pub(in crate::local_state) enum Stage {
    Reading(ReadbackTicket),
    Writing(RequestId),
}
#[cfg(any(test, feature = "test-support"))]
pub(in crate::local_state) fn error_kind(code: ErrorCode) -> io::ErrorKind {
    match code {
        ErrorCode::Validation { .. } => io::ErrorKind::InvalidInput,
        ErrorCode::Conflict { .. } => io::ErrorKind::AlreadyExists,
        ErrorCode::NotReady { .. } => io::ErrorKind::TimedOut,
        ErrorCode::Busy { .. } => io::ErrorKind::WouldBlock,
        ErrorCode::Failed { .. } => io::ErrorKind::InvalidData,
        ErrorCode::ProcessService(_) => io::ErrorKind::Other,
    }
}

/// A bounded wait that ended a fixture-only synchronous preference call:
/// either a transient outcome a test retries, or a terminal verdict.
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitOutcome {
    /// Typed [`ErrorCode::NotReady`]: the store was still hydrating when
    /// the frontend's bounded read wait expired. It settles later.
    NotReady,
    /// The fixture's own bound expired on a queued write: it stays queued
    /// and settles later.
    WriteExpired,
    /// Any other outcome: a refusal, a conflict, a store failure, a
    /// cancellation, or an error the fixture did not mint.
    Terminal,
}

/// Test fixture: what ended a synchronous preference helper's wait. The
/// message and the error kind the helpers report are unchanged; this reads
/// the typed outcome a test needs to retry `NotReady` like the write bound
/// and to keep its fast verdict for every other failure.
#[cfg(any(test, feature = "test-support"))]
pub fn wait_outcome(error: &io::Error) -> WaitOutcome {
    let Some(failure) = error
        .get_ref()
        .and_then(|cause| cause.downcast_ref::<PreferenceFailure>())
    else {
        return WaitOutcome::Terminal;
    };
    if failure.wait_expired {
        WaitOutcome::WriteExpired
    } else if matches!(failure.code, Some(ErrorCode::NotReady { .. })) {
        WaitOutcome::NotReady
    } else {
        WaitOutcome::Terminal
    }
}

/// Test fixture: whether a synchronous preference helper's error is a
/// transient wait this suite retries: [`WaitOutcome::NotReady`] (the typed
/// Reading-phase outcome) or [`WaitOutcome::WriteExpired`] (the Writing
/// phase outlasting the frontend's bound). Both settle later.
#[cfg(any(test, feature = "test-support"))]
pub fn transient_wait(error: &io::Error) -> bool {
    matches!(
        wait_outcome(error),
        WaitOutcome::NotReady | WaitOutcome::WriteExpired
    )
}

/// A fixture-only synchronous failure: the message the helpers always
/// reported, the store's typed code when the failure came from one, and
/// whether the fixture's own bound, not a store outcome, ended the call.
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug)]
/// A typed preference failure with the affected preference path and cause.
pub(in crate::local_state) struct PreferenceFailure {
    message: String,
    code: Option<ErrorCode>,
    wait_expired: bool,
}

#[cfg(any(test, feature = "test-support"))]
impl PreferenceFailure {
    pub(in crate::local_state) fn store(message: String, code: ErrorCode) -> Self {
        Self {
            message,
            code: Some(code),
            wait_expired: false,
        }
    }

    pub(in crate::local_state) fn other(message: String) -> Self {
        Self {
            message,
            code: None,
            wait_expired: false,
        }
    }

    pub(in crate::local_state) fn expired_wait(message: String) -> Self {
        Self {
            message,
            code: None,
            wait_expired: true,
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl std::fmt::Display for PreferenceFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

#[cfg(any(test, feature = "test-support"))]
impl std::error::Error for PreferenceFailure {}
