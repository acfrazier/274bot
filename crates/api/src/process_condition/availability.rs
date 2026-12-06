use super::*;

/// Why the ledger refused to admit a new command or job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AdmissionRefusal {
    /// The capability's process service is unavailable until the process
    /// restarts (§26 §3.2 table, row 1).
    #[error("{0}")]
    Unavailable(UnavailableRefusal),
}

impl AdmissionRefusal {
    /// The refusal's data.
    pub const fn refusal(&self) -> &UnavailableRefusal {
        match self {
            Self::Unavailable(refusal) => refusal,
        }
    }
}

/// A new command or job refused because its capability is unavailable
/// (§26 §3.2 table, row 1): it is not Pending, not transient `Full` and not
/// Completed; it keeps the originating identity. Reusable data: other
/// domains' refusal enums (`try_submit`'s `Unavailable`, a command report)
/// embed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnavailableRefusal {
    pub(super) condition: ConditionId,
    pub(super) capability: ProcessCapability,
    pub(super) request: Option<RequestId>,
    pub(super) scope: Scope,
}

impl UnavailableRefusal {
    /// The latched condition.
    pub const fn condition(&self) -> ConditionId {
        self.condition
    }

    /// The capability the operation needed.
    pub const fn capability(&self) -> ProcessCapability {
        self.capability
    }

    /// The refused request's id, if it had one.
    pub const fn request(&self) -> Option<RequestId> {
        self.request
    }

    /// The refused request's scope.
    pub const fn scope(&self) -> Scope {
        self.scope
    }

    /// Never transient.
    pub const fn recoverability(&self) -> Recoverability {
        self.condition.code().recoverability()
    }

    /// The exact operator text.
    pub const fn operator_text(&self) -> &'static str {
        self.condition.code().operator_text()
    }
}

impl fmt::Display for UnavailableRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} ({:?} refused for {:?})",
            self.condition.code().operator_text(),
            self.capability,
            self.scope
        )
    }
}

/// The one logical Failed/Unavailable terminal an accepted command or job
/// receives when the outage makes it impossible (§26 §3.2 table, row 2). It
/// settles result custody and references the condition; it acknowledges no
/// retirement and releases no worker credit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnavailableTerminal {
    condition: ConditionId,
    request: RequestId,
    scope: Scope,
}

impl UnavailableTerminal {
    /// The terminal for `request` in `scope`, referencing `condition`.
    pub const fn new(condition: ConditionId, request: RequestId, scope: Scope) -> Self {
        Self {
            condition,
            request,
            scope,
        }
    }

    /// The latched condition.
    pub const fn condition(&self) -> ConditionId {
        self.condition
    }

    /// The request this terminal settles.
    pub const fn request(&self) -> RequestId {
        self.request
    }

    /// The request's scope.
    pub const fn scope(&self) -> Scope {
        self.scope
    }

    /// The exact operator text.
    pub const fn operator_text(&self) -> &'static str {
        self.condition.code().operator_text()
    }
}
