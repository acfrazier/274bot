//! The newest-operation projection ([`OpBrief`]) and the operation routing
//! helpers the log and the rows share.

use std::fmt;

use crate::operations::{write_op, ActionKind, OpChange, OperationId, Outcome};

use api::hostlog::{Level, Source};

/// The newest operation that targeted a slot, with this slot's outcome.
#[derive(Debug, PartialEq, Eq)]
pub struct OpBrief {
    id: OperationId,
    action: ActionKind,
    outcome: Outcome,
}

impl OpBrief {
    pub fn new(id: OperationId, action: ActionKind, outcome: Outcome) -> Self {
        Self {
            id,
            action,
            outcome,
        }
    }

    /// The operation identity.
    pub fn id(&self) -> OperationId {
        self.id
    }

    /// The action this brief is for.
    pub fn action(&self) -> ActionKind {
        self.action
    }

    /// This slot's outcome for that operation.
    pub fn outcome(&self) -> &Outcome {
        &self.outcome
    }

    pub(crate) fn duplicate(&self) -> Self {
        Self {
            id: self.id,
            action: self.action,
            outcome: self.outcome.duplicate(),
        }
    }
}

impl fmt::Display for OpBrief {
    /// `op#41 Start completed`, `op#42 Log in failed: <reason>`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_op(f, self.id, self.action, &self.outcome)
    }
}

/// Operations the log and the rows record: lifecycle commands, and profile
/// writes only when they failed (a parameter edit saves per keystroke).
pub(crate) fn tracked(change: &OpChange) -> bool {
    match change.action {
        ActionKind::Select => false,
        ActionKind::SaveProfile | ActionKind::DeleteProfile => change.outcome.is_failed(),
        _ => true,
    }
}

/// Where an operation line lands in the log, and how loud it is.
pub(crate) fn log_class(change: &OpChange) -> (Source, Level) {
    let source = match change.action {
        ActionKind::ScriptStart
        | ActionKind::ScriptPause
        | ActionKind::ScriptResume
        | ActionKind::ScriptStop
        | ActionKind::SyncSettings => Source::Script,
        ActionKind::Login | ActionKind::Logout => Source::Login,
        ActionKind::Select
        | ActionKind::Load
        | ActionKind::Remove
        | ActionKind::SaveProfile
        | ActionKind::DeleteProfile => Source::Host,
    };
    let level = if change.outcome.is_failed() {
        Level::Error
    } else {
        Level::Info
    };
    (source, level)
}
