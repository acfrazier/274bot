use super::*;

/// The closed process-service availability codes (§26 §3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProcessServiceCode {
    /// The game transport service: no new game connection, login, reconnect
    /// or transport-dependent acceptance; existing sessions lose usable
    /// network authority.
    ReactorUnavailable,
    /// The name-resolution service: no new resolve admission, including
    /// cache hits through that service; already-resolved addresses and
    /// established sessions need no new resolution.
    ResolverUnavailable,
    /// The shared background work service: no new preparation, route,
    /// inspection, bank-pick, bake or decode admission; unrelated services
    /// continue.
    WorkAdmissionUnavailable,
}

impl ProcessServiceCode {
    /// All three codes.
    pub const ALL: [ProcessServiceCode; 3] = [
        ProcessServiceCode::ReactorUnavailable,
        ProcessServiceCode::ResolverUnavailable,
        ProcessServiceCode::WorkAdmissionUnavailable,
    ];

    /// The stable code string carried by logs and reports.
    pub const fn code(self) -> &'static str {
        match self {
            Self::ReactorUnavailable => "ReactorUnavailable",
            Self::ResolverUnavailable => "ResolverUnavailable",
            Self::WorkAdmissionUnavailable => "WorkAdmissionUnavailable",
        }
    }

    /// The exact operator text (§26 §3.1).
    pub const fn operator_text(self) -> &'static str {
        match self {
            Self::ReactorUnavailable => {
                "Game transport is unavailable. Restart the application process. \
                 Retrying login or restarting a script will not restore transport."
            }
            Self::ResolverUnavailable => {
                "Name resolution is unavailable. Restart the application process. \
                 Retrying the request or restarting a script will not restore name resolution."
            }
            Self::WorkAdmissionUnavailable => {
                "Background work is unavailable. Restart the application process. \
                 Retrying the job or restarting a script will not restore background work."
            }
        }
    }

    /// Whether `capability` depends on the failed service (§26 §3.1
    /// "affected capability"; §3.2 consumer-event table).
    pub const fn affects(self, capability: ProcessCapability) -> bool {
        match (self, capability) {
            (
                Self::ReactorUnavailable,
                ProcessCapability::NewConnection
                | ProcessCapability::Login
                | ProcessCapability::Reconnect
                | ProcessCapability::NetworkEffect,
            ) => true,
            (Self::ReactorUnavailable, _) => false,
            (Self::ResolverUnavailable, ProcessCapability::NameResolution) => true,
            (Self::ResolverUnavailable, _) => false,
            (Self::WorkAdmissionUnavailable, ProcessCapability::BackgroundWork) => true,
            (Self::WorkAdmissionUnavailable, _) => false,
        }
    }

    /// Restart is always required for these codes: an invariant of the
    /// type, not a recovery choice.
    pub const fn restart_required(self) -> bool {
        true
    }

    /// The recoverability class: never transient (§26 §2.2 "Full means
    /// temporary capacity pressure; Unavailable means process restart").
    pub const fn recoverability(self) -> Recoverability {
        Recoverability::RestartRequired
    }
}

impl fmt::Display for ProcessServiceCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// How a refusal or failure can be recovered from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Recoverability {
    /// Temporary capacity pressure: retry after a capacity notification or
    /// a later ordinary demand turn.
    TransientCapacity,
    /// Only a process restart restores the capability; automatic retries
    /// that need it are suppressed until then.
    RestartRequired,
}

/// A capability an operation may need from a process service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProcessCapability {
    /// Opening a new game connection.
    NewConnection,
    /// A fresh login handshake.
    Login,
    /// A reconnect handshake.
    Reconnect,
    /// Sending on an established session (network effect authority).
    NetworkEffect,
    /// Resolving a host name, including through the resolver's cache.
    NameResolution,
    /// Admitting a background job.
    BackgroundWork,
    /// Reading an already-resolved address.
    ResolvedAddress,
    /// Local, non-network work on an established session or a slot.
    LocalOnly,
}

impl ProcessCapability {
    /// Every capability, for exhaustive checks.
    pub const ALL: [ProcessCapability; 8] = [
        ProcessCapability::NewConnection,
        ProcessCapability::Login,
        ProcessCapability::Reconnect,
        ProcessCapability::NetworkEffect,
        ProcessCapability::NameResolution,
        ProcessCapability::BackgroundWork,
        ProcessCapability::ResolvedAddress,
        ProcessCapability::LocalOnly,
    ];
}

/// Why the service became unavailable (§26 §3.1 `cause`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConditionCause {
    /// The service never started.
    StartFailed,
    /// The service panicked.
    Panicked,
    /// The gate determined service progress unavailable; it does not assert
    /// that an OS thread exited.
    ProgressLost,
}

impl ConditionCause {
    /// The stable cause string.
    pub const fn label(self) -> &'static str {
        match self {
            Self::StartFailed => "start_failed",
            Self::Panicked => "panicked",
            Self::ProgressLost => "progress_lost",
        }
    }
}
