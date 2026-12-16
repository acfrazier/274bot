//! The Native output sink of a compiled run.

use super::*;

impl NativeOutput for Output {
    fn status(&mut self, status: ScriptStatus) {
        let previous = self.status.as_deref();
        #[cfg(not(test))]
        log_status_change(self.account.as_deref().unwrap_or(""), previous, &status);
        if previous != Some(&status) {
            self.status = Some(Arc::new(status));
        }
    }
    fn paint(&mut self, frame: Arc<crate::paint::ScriptPaint>) {
        if self.paint.as_deref() != Some(frame.as_ref()) {
            self.paint = Some(frame);
        }
    }
    fn log(&mut self, level: api::hostlog::Level, message: &str) {
        let account = self.account.as_deref().unwrap_or("");
        if account.is_empty() {
            api::hostlog::emit(
                api::hostlog::Emit {
                    category: api::hostlog::Category::ScriptLifecycle,
                    level,
                    slot: None,
                    always_stderr: false,
                },
                format_args!("{message}"),
            );
            return;
        }
        api::hostlog::record(&api::hostlog::Record {
            slot: Some(account),
            tick: api::hostlog::slot_tick(account),
            source: api::hostlog::Source::Script,
            level,
            message,
        });
    }
    fn settings_applied(&mut self, revision: u64) {
        self.applied = std::num::NonZeroU64::new(revision);
    }
    fn account(&self) -> Option<&str> {
        self.account.as_deref()
    }
}
