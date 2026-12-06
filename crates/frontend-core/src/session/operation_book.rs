//! The operation book of the session: the reports the surfaces show, the
//! operations coordinators open and settle, and the settled Load Starts the
//! front end consumes.

use super::types::StartSettled;
use super::OperatorSession;
use crate::operations::{ActionKind, OperationId, OperationReport, Outcome};
use crate::scripts::ScriptSettingsLog;

impl<Io> OperatorSession<Io> {
    pub fn operation(&self, id: OperationId) -> Option<&OperationReport> {
        self.operations.get(id)
    }
    pub fn last_operation(&self) -> Option<&OperationReport> {
        self.operations.last()
    }
    /// Open an operation for a coordinator in this crate (scripts).
    pub(crate) fn open_operation(&mut self, action: ActionKind) -> OperationId {
        self.operations.open(action)
    }
    pub(crate) fn set_outcome(&mut self, op: OperationId, slot: &str, outcome: Outcome) {
        self.operations.set(op, slot, outcome);
    }
    pub(crate) fn track_script_settings_log(&mut self, op: OperationId, audit: ScriptSettingsLog) {
        self.script_settings_logs.insert(op, audit);
    }
    /// Failure text of `id`, for a front end's error line.
    pub fn failure(&self, id: OperationId) -> Option<String> {
        self.operations
            .get(id)
            .and_then(OperationReport::first_failure)
    }
    /// Load Starts settled since the last take.
    pub fn take_settled_starts(&mut self) -> Vec<StartSettled> {
        std::mem::take(&mut self.settled_starts)
    }
}
