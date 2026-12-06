#[cfg(feature = "js")]
use std::fmt::Write as _;

use crate::operations::OperationId;

use super::starts::SettingsCard;
use super::Scripts;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NoticeKind {
    Show,
    Clear,
    Retract,
}

/// Operator-facing message from the last script operation.
#[derive(Debug, PartialEq, Eq)]
pub struct Notice {
    kind: NoticeKind,
    text: Option<String>,
    with: Option<String>,
}

impl Notice {
    pub const CLEAR: Self = Self {
        kind: NoticeKind::Clear,
        text: None,
        with: None,
    };

    /// Show `text` on the banner.
    pub fn show(text: impl Into<String>) -> Self {
        Self {
            kind: NoticeKind::Show,
            text: Some(text.into()),
            with: None,
        }
    }

    /// Replace the banner with `with` only while it still shows `shown`:
    /// an asynchronous update (a Start settling) never erases a newer
    /// message the front end or another command put there.
    pub fn retract(shown: impl Into<String>, with: Option<String>) -> Self {
        Self {
            kind: NoticeKind::Retract,
            text: Some(shown.into()),
            with,
        }
    }

    /// The banner text this notice would show, if any.
    pub fn text(&self) -> Option<&str> {
        match self.kind {
            NoticeKind::Show => self.text.as_deref(),
            NoticeKind::Clear => None,
            NoticeKind::Retract => self.with.as_deref(),
        }
    }

    /// Apply this notice to a front end's banner (the one both the panel
    /// and the TUI use).
    pub fn apply(self, banner: &mut Option<String>) {
        match self.kind {
            NoticeKind::Show => *banner = self.text,
            NoticeKind::Clear => *banner = None,
            NoticeKind::Retract => {
                if banner.as_deref() == self.text.as_deref() {
                    *banner = self.with;
                }
            }
        }
    }
}

impl Scripts {
    pub(super) fn track_settings_card(
        &mut self,
        op: OperationId,
        selection: script::ScriptSel,
        name: &str,
    ) {
        self.settings_cards.insert(
            op,
            SettingsCard {
                selection,
                name: name.to_string(),
            },
        );
    }

    /// The message to show since the last take.
    pub fn take_notice(&mut self) -> Option<Notice> {
        self.notice.take()
    }
    /// Show `text` on the banner, cut to its first line; the whole text goes to the
    /// log once. The retained notice keeps the short line, so a later retract finds it.
    pub(crate) fn show(&mut self, text: impl Into<String>) {
        let text = text.into();
        let line = crate::Brief::from_text(&text).publish(&crate::LogTarget::script_notice());
        self.shown = Some(line.clone());
        self.notice = Some(Notice::show(line));
    }

    pub(super) fn clear_notice(&mut self) {
        self.shown = None;
        self.notice = Some(Notice::CLEAR);
    }

    #[cfg(feature = "js")]
    /// Show the library's load-failure list (or clear the banner when there
    /// is none): what an operator Start reports once it is accepted.
    pub fn show_load_failures(&mut self) {
        match self.publish_load_failures() {
            Some(line) => self.show(line),
            None => self.clear_notice(),
        }
    }

    #[cfg(feature = "js")]
    /// One short banner line for the load failures, `None` when there are none
    /// (`7 scripts failed to load: Jive, Green +5 more`). Pure: it logs nothing.
    pub fn load_failure_line(&self) -> Option<String> {
        let summary = self.load_failure_summary()?;
        let pointer = api::hostlog::logged(api::hostlog::Category::ScriptLifecycle);
        Some(if pointer {
            format!("{summary}{}", crate::LOG_POINTER)
        } else {
            summary
        })
    }

    #[cfg(feature = "js")]
    /// [`Self::load_failure_line`], after logging each failure the log lacks. Each
    /// `(identity, fingerprint)` is logged once, so showing the list again adds no line.
    pub fn publish_load_failures(&mut self) -> Option<String> {
        let summary = self.load_failure_summary()?;
        let fresh = self.fresh_load_failure_lines();
        let brief = crate::Brief::new(summary);
        let brief = if fresh.is_empty() {
            brief.logged_by_producer()
        } else {
            brief.with_detail(fresh)
        };
        Some(brief.publish(&crate::LogTarget::script_load()))
    }

    #[cfg(feature = "js")]
    /// The summary of the recorded failures: the count and the first two
    /// card names.
    fn load_failure_summary(&self) -> Option<String> {
        const NAMES_SHOWN: usize = 2;
        const NAME_CHARS: usize = 24;
        let failures = self.js.load_failures();
        let count = failures.len();
        if count == 0 {
            return None;
        }
        let names: Vec<std::borrow::Cow<'_, str>> = failures
            .iter()
            .take(NAMES_SHOWN)
            .map(|failure| api::hostlog::cut_chars(&failure.name, NAME_CHARS))
            .collect();
        let mut text = format!(
            "{count} script{} failed to load: {}",
            if count == 1 { "" } else { "s" },
            names.join(", ")
        );
        if count > NAMES_SHOWN {
            let _ = write!(text, " +{} more", count - NAMES_SHOWN);
        }
        Some(text)
    }

    #[cfg(feature = "js")]
    /// The named lines of the failures not yet logged; marks them logged.
    pub(super) fn fresh_load_failure_lines(&mut self) -> Vec<String> {
        let mut fresh = Vec::new();
        for failure in self.js.load_failures() {
            let key = (failure.identity_key.clone(), failure.fingerprint.clone());
            if self.logged_load_failures.insert(key) {
                fresh.push(failure.named_line());
            }
        }
        fresh
    }

    /// Operator Start setup failures (profile, `script: …` text) since the
    /// last take, for callers that attribute them further.
    pub fn take_start_failures(&mut self) -> Vec<(String, String)> {
        std::mem::take(&mut self.start_failures)
    }
}
