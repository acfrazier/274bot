//! Test-only Native output recorder for moved fixture assertions.

#[cfg(any(test, feature = "test-hooks"))]
use crate::native::{NativeOutput, ScriptStatus};
#[cfg(any(test, feature = "test-hooks"))]
use std::sync::Arc;

/// Test-only Native output recorder for moved fixture assertions.
#[cfg(any(test, feature = "test-hooks"))]
#[derive(Default)]
pub struct TestOutput {
    pub(crate) statuses: Vec<ScriptStatus>,
    pub(crate) paints: Vec<Arc<crate::paint::ScriptPaint>>,
    pub(crate) logs: Vec<String>,
}

#[cfg(any(test, feature = "test-hooks"))]
impl TestOutput {
    /// Test-only view of the paint frames recorded by this output.
    pub fn paints(&self) -> &[Arc<crate::paint::ScriptPaint>] {
        &self.paints
    }
}

#[cfg(any(test, feature = "test-hooks"))]
impl NativeOutput for TestOutput {
    fn status(&mut self, status: ScriptStatus) {
        self.statuses.push(status);
    }
    fn paint(&mut self, paint: Arc<crate::paint::ScriptPaint>) {
        self.paints.push(paint);
    }
    fn log(&mut self, _level: api::hostlog::Level, message: &str) {
        self.logs.push(message.into());
    }
    fn settings_applied(&mut self, _revision: u64) {}
}
