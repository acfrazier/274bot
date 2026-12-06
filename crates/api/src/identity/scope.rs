use super::*;

/// The originating scope of an event, request or job: process-wide, or
/// nested under a slot, session, run or execution (B03; §26 §2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scope {
    /// Process-scoped: preparation and map jobs need no fictitious slot.
    Process,
    /// One slot worker lifetime.
    Slot(SlotKey),
    /// One game session of a slot.
    Session(SessionKey),
    /// One operator run (stamped with its current session).
    Run(RunKey),
    /// One execution of a run.
    Execution(ExecutionId),
}

impl Scope {
    /// The slot this scope lies under, if any.
    pub const fn slot(&self) -> Option<SlotKey> {
        match self {
            Self::Process => None,
            Self::Slot(slot) => Some(*slot),
            Self::Session(session) => Some(session.slot()),
            Self::Run(run) => run.slot_key(),
            Self::Execution(execution) => execution.run().slot_key(),
        }
    }

    /// The session this scope lies under, if any.
    pub const fn session(&self) -> Option<SessionKey> {
        match self {
            Self::Process | Self::Slot(_) => None,
            Self::Session(session) => Some(*session),
            Self::Run(run) => run.session_key(),
            Self::Execution(execution) => execution.run().session_key(),
        }
    }

    /// The run this scope lies under, if any.
    pub const fn run(&self) -> Option<RunKey> {
        match self {
            Self::Process | Self::Slot(_) | Self::Session(_) => None,
            Self::Run(run) => Some(*run),
            Self::Execution(execution) => Some(execution.run()),
        }
    }

    /// The execution this scope names, if any.
    pub const fn execution(&self) -> Option<ExecutionId> {
        match self {
            Self::Execution(execution) => Some(*execution),
            _ => None,
        }
    }

    /// Whether `inner` lies within this scope (nesting agreement): a scope
    /// contains itself, the process contains everything, and a narrower scope
    /// is contained only when every identity it names agrees with this one.
    pub fn contains(&self, inner: &Scope) -> bool {
        match self {
            Self::Process => true,
            Self::Slot(slot) => inner.slot() == Some(*slot),
            Self::Session(session) => inner.session() == Some(*session),
            Self::Run(run) => inner.run() == Some(*run),
            Self::Execution(execution) => inner.execution() == Some(*execution),
        }
    }
}

/// B03's event envelope: a payload with the scope it belongs to and the
/// request it answers, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event<T> {
    scope: Scope,
    request: Option<RequestId>,
    payload: T,
}

impl<T> Event<T> {
    /// An event for `scope`, optionally answering `request`.
    pub const fn new(scope: Scope, request: Option<RequestId>, payload: T) -> Self {
        Self {
            scope,
            request,
            payload,
        }
    }

    /// The scope the event belongs to.
    pub const fn scope(&self) -> Scope {
        self.scope
    }

    /// The request this event answers, if any.
    pub const fn request(&self) -> Option<RequestId> {
        self.request
    }

    /// The payload.
    pub const fn payload(&self) -> &T {
        &self.payload
    }

    /// Take the payload.
    pub fn into_payload(self) -> T {
        self.payload
    }
}

/// The job correlation envelope of §26 §2.2: the job id, the process
/// incarnation it was accepted in, its originating scope and the request
/// that submitted it. The registered work family and input revision are
/// per-family values (F0 item 4).
///
/// The job id is host-minted from the composition's one incarnation-wide
/// [`RequestIdMinter`], so it is unique within the process incarnation
/// whatever run submitted it; the submitting request (an isolate-minted id
/// unique per run, or a host-minted one) is kept only as correlation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WorkIdentity {
    job: RequestId,
    incarnation: ProcessIncarnation,
    scope: Scope,
    origin: Option<RequestId>,
}

impl WorkIdentity {
    /// Compose a work identity. `job` must be host-minted
    /// ([`IdentityError::JobIdNotHostMinted`] otherwise); an isolate-minted
    /// `origin` is refused unless the scope names its run or execution
    /// ([`IdentityError::IsolateRequestWithoutRun`]).
    pub fn new(
        job: RequestId,
        incarnation: ProcessIncarnation,
        scope: Scope,
        origin: Option<RequestId>,
    ) -> Result<Self, IdentityError> {
        if job.namespace() != RequestNamespace::Host {
            return Err(IdentityError::JobIdNotHostMinted { raw: job.get() });
        }
        if origin.is_some_and(|origin| origin.namespace() == RequestNamespace::Isolate)
            && scope.run().is_none()
        {
            return Err(IdentityError::IsolateRequestWithoutRun);
        }
        Ok(Self {
            job,
            incarnation,
            scope,
            origin,
        })
    }

    /// The job id: host-minted, unique within the incarnation.
    pub const fn job(&self) -> RequestId {
        self.job
    }

    /// The process incarnation the job was accepted in.
    pub const fn incarnation(&self) -> ProcessIncarnation {
        self.incarnation
    }

    /// The originating scope.
    pub const fn scope(&self) -> Scope {
        self.scope
    }

    /// The request that submitted the job, if one did: correlation only,
    /// never the job's identity.
    pub const fn origin(&self) -> Option<RequestId> {
        self.origin
    }
}
