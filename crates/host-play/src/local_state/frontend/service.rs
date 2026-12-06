//! The queued update, the service loadouts and the settlement of a preference write.

use super::*;

/// Whether the request was already durable or remains service-owned.
pub enum Update {
    /// The patch was empty and required no write.
    Durable,
    /// The accepted request is owned by the process service.
    Queued(QueuedUpdate),
}

impl std::fmt::Debug for Update {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Durable => f.write_str("Durable"),
            Self::Queued(_) => f.write_str("Queued"),
        }
    }
}

/// A watch on one process-service-owned preference request. Dropping the
/// watch only unsubscribes; it does not cancel the accepted intent.
pub struct QueuedUpdate {
    preferences: Preferences,
    request: RequestId,
}

impl QueuedUpdate {
    pub(in crate::local_state) fn service(preferences: Preferences, request: RequestId) -> Self {
        Self {
            preferences,
            request,
        }
    }

    /// The identity of this accepted service request.
    pub fn request_id(&self) -> RequestId {
        self.request
    }

    /// Check without waiting for the request's retained terminal result.
    pub fn poll(&mut self) -> Option<Result<(), PreferenceError>> {
        self.preferences.poll_preference(self.request)
    }

    /// Test-only bounded wait for a request terminal.
    #[cfg(any(test, feature = "test-support"))]
    pub fn wait(&mut self, wait: Duration) -> Option<Result<(), PreferenceError>> {
        self.preferences.wait_preference(self.request, wait)
    }

    /// Wait for the writer without consuming its terminal result.
    /// Return `false` only when the request remains pending at the timeout.
    #[cfg(any(test, feature = "test-support"))]
    pub fn wait_for_completion(&self, wait: Duration) -> bool {
        !matches!(
            self.preferences
                .shared
                .service
                .wait_request(self.request, wait),
            RequestState::Pending
        )
    }
}

/// The operator loadouts a frontend's form edits ([`script::LoadoutsStore`]
/// over this backing). Loads request a durable writer-thread readback. Saves
/// are typed edits against the loaded version. A rename replaces its row in
/// one transaction.
pub struct ServiceLoadouts {
    service: Arc<LocalStateService>,
    identity: DomainIdentity,
}

impl ServiceLoadouts {
    pub(in crate::local_state) fn new(service: Arc<LocalStateService>) -> Self {
        Self {
            service,
            identity: operator_identity(LocalStateDomain::LoadoutsReferences),
        }
    }

    pub(in crate::local_state) fn describe(&self, what: impl std::fmt::Display) -> String {
        format!(
            "loadouts: {what} ({})",
            self.service.root().database_file().display()
        )
    }
}

impl LoadoutsBacking for ServiceLoadouts {
    fn load(&self) -> Result<LoadoutsBaseline, String> {
        let (lease, _) = self
            .service
            .readback(&self.identity, frontend_readback_wait_limit())
            .map_err(|code| self.describe(code))?;
        Ok(baseline_of(&lease))
    }

    fn commit(
        &self,
        ops: Vec<LoadoutOp>,
        expected: StoreVersion,
    ) -> Result<LoadoutsBaseline, LoadoutsSaveError> {
        let mut expected = expected;
        for op in ops {
            let renamed_to = match &op {
                LoadoutOp::Rename { loadout, .. } => Some(loadout.name.clone()),
                LoadoutOp::Upsert(_) | LoadoutOp::Remove { .. } => None,
            };
            let edit = self.op_edit(op, expected)?;
            match settle(&self.service, DomainEdit::Loadout(edit))
                .map_err(|error| LoadoutsSaveError::Failed(self.describe(error)))?
            {
                Settled::Durable(receipt) => expected = receipt.version(),
                Settled::Refused(code) => {
                    // A rename onto a name another row has: the editors
                    // refuse that first, so that row is another writer's.
                    return Err(LoadoutsSaveError::Failed(
                        self.refused_op_text(code, renamed_to),
                    ));
                }
                Settled::Conflict(code) => {
                    let latest = self.load().map_err(LoadoutsSaveError::Failed)?;
                    return Err(LoadoutsSaveError::Conflict {
                        latest,
                        reason: self.describe(code),
                    });
                }
            }
        }
        let lease = self
            .service
            .lease(&self.identity)
            .map_err(|code| LoadoutsSaveError::Failed(self.describe(code)))?;
        Ok(baseline_of(&lease))
    }
}

pub(in crate::local_state) fn baseline_of(lease: &DomainLease) -> LoadoutsBaseline {
    LoadoutsBaseline {
        rows: lease.snapshot().as_loadouts().unwrap_or(&[]).to_vec(),
        version: lease.version(),
    }
}

/// How a frontend's write ended, short of a failure to settle it.
pub(in crate::local_state) enum Settled {
    Durable(DurableReceipt),
    /// Another writer changed the store first: retry against what it holds.
    Conflict(ErrorCode),
    /// The service refused the edit, at submission or when it decided it.
    Refused(ErrorCode),
}

/// Submit `edit` and wait, bounded, for its terminal.
pub(in crate::local_state) fn settle(
    service: &LocalStateService,
    edit: DomainEdit,
) -> io::Result<Settled> {
    let request = match service.submit(edit) {
        SubmitReceipt::Accepted { request } => request,
        SubmitReceipt::Refused(code) => return Ok(Settled::Refused(code)),
    };
    match service.wait_request(request, FRONTEND_TIMEOUT) {
        RequestState::Settled(Settlement::Completed(receipt)) => Ok(Settled::Durable(receipt)),
        RequestState::Settled(Settlement::Failed(code @ ErrorCode::Conflict { .. })) => {
            Ok(Settled::Conflict(code))
        }
        RequestState::Settled(Settlement::Failed(code)) => Ok(Settled::Refused(code)),
        RequestState::Settled(Settlement::Cancelled(why)) => Err(io::Error::new(
            io::ErrorKind::Interrupted,
            format!("the write was cancelled ({why:?})"),
        )),
        RequestState::Pending => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!(
                "the write was not durable within {FRONTEND_TIMEOUT:?}; it stays queued and \
                 settles later"
            ),
        )),
        RequestState::Forgotten => Err(io::Error::other(
            "the service no longer holds the write's settlement",
        )),
    }
}

impl ServiceLoadouts {
    fn op_edit(
        &self,
        op: LoadoutOp,
        expected: StoreVersion,
    ) -> Result<LoadoutEdit, LoadoutsSaveError> {
        let edit = match op {
            LoadoutOp::Upsert(loadout) => {
                LoadoutEdit::upsert(self.identity.clone(), Some(expected), loadout)
            }
            LoadoutOp::Remove { name } => {
                LoadoutEdit::remove(self.identity.clone(), Some(expected), &name)
            }
            LoadoutOp::Rename { from, loadout } => {
                LoadoutEdit::rename(self.identity.clone(), Some(expected), &from, loadout)
            }
        };
        edit.map_err(|code| LoadoutsSaveError::Failed(self.describe(code)))
    }

    fn refused_op_text(&self, code: ErrorCode, renamed_to: Option<String>) -> String {
        match (code, renamed_to) {
            (
                ErrorCode::Validation {
                    reason: ValidationReason::DuplicateId,
                    ..
                },
                Some(name),
            ) => format!("A loadout named \"{name}\" already exists."),
            (code, _) => self.describe(code),
        }
    }
}
