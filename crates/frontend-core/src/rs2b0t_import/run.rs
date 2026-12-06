//! The confirmed run: its queued writes and its final report.

use std::cell::OnceCell;

use super::preview::AccountStatus;
use super::redact::{shown, Skipped};
use crate::operations::{OperationId, Outcome};
use crate::session::OperatorSession;

#[cfg(feature = "js")]
use std::path::Path;

#[cfg(feature = "js")]
use super::parse::{ImportError, ImportFailure};
#[cfg(feature = "js")]
use super::LABEL;
#[cfg(feature = "js")]
use crate::command::OperatorCommand;
#[cfg(feature = "js")]
use api::host_log;
#[cfg(feature = "js")]
use api::hostlog::{Category, Level};
#[cfg(feature = "js")]
use vault::{Profile, ProfileSettings, ScriptAssignment};

#[cfg(feature = "js")]
/// A prepared account write; the profile is consumed by its writer row.
pub(crate) struct ImportWrite {
    pub(crate) index: usize,
    pub(crate) username: String,
    pub(crate) command: OperatorCommand,
    pub(crate) profile: Option<Profile>,
    pub(crate) summary: String,
}

/// One account's write.
pub(crate) struct RunEntry {
    pub(crate) username: String,
    pub(crate) status: AccountStatus,
    pub(crate) op: Option<OperationId>,
    /// Refused before anything was written.
    pub(crate) refused: Option<String>,
    /// The preview's detail lines for a written account: per parameter
    /// what was written and what stays.
    pub(crate) details: Vec<String>,
}

/// A confirmed import: its queued writes, then its final report.
///
/// Each write's result is kept here the first time it is seen settled, so
/// it never depends on the session's bounded operation history again. A
/// result is read from the session (and kept) whenever the run is asked
/// for one; a write whose record is gone before it was seen settled is
/// [`AccountResult::Unknown`], never a success.
pub struct ImportRun {
    pub(crate) entries: Vec<RunEntry>,
    pub(crate) skipped: Vec<(String, Skipped)>,
    /// Per entry, its settled result once seen.
    pub(crate) seen: Vec<OnceCell<StoredAccountResult>>,
}

/// One account's result, borrowing any failure text from its import run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountResult<'a> {
    /// The import's own write of a new profile is durable.
    Created,
    /// The import's own write into an existing profile is durable.
    Overwritten,
    /// Nothing written: unchanged, kept, duplicate, blank or unusable.
    NotWritten(AccountStatus),
    Failed(&'a str),
    /// A later save of the same profile was written in place of this
    /// import's write, so the import's own data is not confirmed durable.
    Superseded,
    /// The session no longer knows what became of the write (its record
    /// was dropped before the import saw it settle): not confirmed.
    Unknown,
    /// The write is still being saved.
    Saving,
}

impl AccountResult<'_> {
    /// The import's own data for this account is confirmed durable.
    pub fn is_durable(&self) -> bool {
        matches!(self, Self::Created | Self::Overwritten)
    }
}

/// Only terminal results enter the cache; their owning payload never leaves it.
pub(crate) enum StoredAccountResult {
    Created,
    Overwritten,
    NotWritten(AccountStatus),
    Failed(String),
    Superseded,
    Unknown,
}

impl StoredAccountResult {
    fn view(&self) -> AccountResult<'_> {
        match self {
            Self::Created => AccountResult::Created,
            Self::Overwritten => AccountResult::Overwritten,
            Self::NotWritten(status) => AccountResult::NotWritten(*status),
            Self::Failed(error) => AccountResult::Failed(error),
            Self::Superseded => AccountResult::Superseded,
            Self::Unknown => AccountResult::Unknown,
        }
    }
}

#[cfg(feature = "js")]
/// `old -> new` for every field the import writes; the password only as
/// set/changed/unchanged.
pub(crate) fn change_summary(old: Option<&Profile>, new: &Profile) -> String {
    let default = ProfileSettings::default();
    let before = old.map_or(&default, |p| &p.settings);
    let after = &new.settings;
    let mut parts = vec![match old {
        None => "password set".to_string(),
        Some(old) if old.password == new.password => "password unchanged".into(),
        Some(_) => "password changed".into(),
    }];
    parts.push(format!(
        "world {} -> {}",
        world_label(before.world),
        world_label(after.world)
    ));
    if before.lamp_skill != after.lamp_skill {
        parts.push(format!(
            "lamp skill {} -> {}",
            before.lamp_skill, after.lamp_skill
        ));
    }
    if before.clue_duel_partner != after.clue_duel_partner {
        parts.push(format!(
            "clue duel partner '{}' -> '{}'",
            before.clue_duel_partner, after.clue_duel_partner
        ));
    }
    if before.raster != after.raster {
        parts.push(format!("display {:?} -> {:?}", before.raster, after.raster));
    }
    parts.push(format!(
        "script {} -> {}",
        assignment_key(before),
        assignment_key(after)
    ));
    for (card, bag) in &after.script_settings {
        if before.script_settings.get(card) != Some(bag) {
            parts.push(format!("{card} parameters: {} saved", bag.len()));
        }
    }
    parts.join("; ")
}

#[cfg(feature = "js")]
fn world_label(world: Option<u16>) -> String {
    match world {
        None => "auto".to_string(),
        Some(n) => format!("w{n}"),
    }
}

#[cfg(feature = "js")]
fn assignment_key(settings: &ProfileSettings) -> String {
    match &settings.script_assignment {
        None => "None".to_string(),
        Some(assignment) => ScriptAssignment::key(assignment),
    }
}

impl ImportRun {
    /// One entry's result: kept once settled; otherwise read from the
    /// session's record of its own write.
    fn result<Io>(&self, index: usize, core: &OperatorSession<Io>) -> AccountResult<'_> {
        if let Some(result) = self.seen[index].get() {
            return result.view();
        }
        let entry = &self.entries[index];
        let Some(stored) = self.settled_result(entry, core) else {
            return AccountResult::Saving;
        };
        self.seen[index].get_or_init(|| stored).view()
    }

    /// The settled result of one entry, or `None` while its write is
    /// still saving (a saving write is never cached).
    fn settled_result<Io>(
        &self,
        entry: &RunEntry,
        core: &OperatorSession<Io>,
    ) -> Option<StoredAccountResult> {
        if let Some(error) = &entry.refused {
            return Some(StoredAccountResult::Failed(error.clone()));
        }
        let Some(op) = entry.op else {
            return Some(StoredAccountResult::NotWritten(entry.status));
        };
        let Some(outcome) = core.operation(op).and_then(|r| r.outcome(&entry.username)) else {
            return Some(StoredAccountResult::Unknown);
        };
        if outcome.is_pending() {
            return None;
        }
        Some(self.outcome_result(entry, outcome))
    }

    fn outcome_result(&self, entry: &RunEntry, outcome: &Outcome) -> StoredAccountResult {
        if outcome.is_completed() {
            if entry.status == AccountStatus::New {
                return StoredAccountResult::Created;
            }
            return StoredAccountResult::Overwritten;
        }
        if outcome.is_failed() || outcome.is_skipped() {
            return StoredAccountResult::Failed(shown(
                outcome.reason().unwrap_or_default().to_owned(),
            ));
        }
        if outcome.is_cancelled() {
            return StoredAccountResult::Superseded;
        }
        StoredAccountResult::Unknown
    }

    /// Every account's result now, borrowing failure text from this run.
    /// A settled result is kept from the first time it is seen.
    pub fn results<Io>(&self, core: &OperatorSession<Io>) -> Vec<(&str, AccountResult<'_>)> {
        self.entries
            .iter()
            .enumerate()
            .map(|(index, entry)| (entry.username.as_str(), self.result(index, core)))
            .collect()
    }

    /// Whether every write has settled.
    pub fn settled<Io>(&self, core: &OperatorSession<Io>) -> bool {
        !self
            .results(core)
            .iter()
            .any(|(_, result)| *result == AccountResult::Saving)
    }

    /// Whether every account the import chose to write is confirmed
    /// durable with the import's own data (accounts it did not write, by
    /// choice or because they are unusable, do not count).
    pub fn succeeded<Io>(&self, core: &OperatorSession<Io>) -> bool {
        self.results(core).iter().all(|(_, result)| {
            result.is_durable() || matches!(result, AccountResult::NotWritten(_))
        })
    }

    /// The final report, shared by the panel and the TUI; each line is
    /// redacted whole, as the preview's.
    pub fn lines<Io>(&self, core: &OperatorSession<Io>) -> Vec<String> {
        let results = self.results(core);
        let mut out = vec![report_header(&results)];
        for ((name, result), entry) in results.iter().zip(&self.entries) {
            out.push(entry_line(name, *result));
            if result.is_durable() || matches!(result, AccountResult::NotWritten(_)) {
                out.extend(entry.details.iter().cloned());
            }
        }
        if !self.skipped.is_empty() {
            out.push(String::new());
            out.push(format!("Not imported ({} items):", self.skipped.len()));
            for (owner, skip) in &self.skipped {
                out.push(format!("{owner}: {}: {}", skip.item, skip.reason));
            }
        }
        out.push(String::new());
        if self.settled(core) && !self.succeeded(core) {
            out.push("Not every account was confirmed saved, so the export file is not offered for deletion: keep it until they are.".into());
        }
        out.push("Loaded bots use an imported password and world at their next login, and imported script parameters at their next Start.".into());
        out.into_iter().map(shown).collect()
    }
}

fn report_header(results: &[(&str, AccountResult<'_>)]) -> String {
    format!(
        "Import report: {} created, {} overwritten, {} not written, {} failed, {} not confirmed, {} still saving.",
        results
            .iter()
            .filter(|(_, r)| *r == AccountResult::Created)
            .count(),
        results
            .iter()
            .filter(|(_, r)| *r == AccountResult::Overwritten)
            .count(),
        results
            .iter()
            .filter(|(_, r)| matches!(r, AccountResult::NotWritten(_)))
            .count(),
        results
            .iter()
            .filter(|(_, r)| matches!(r, AccountResult::Failed(_)))
            .count(),
        results
            .iter()
            .filter(|(_, r)| matches!(r, AccountResult::Superseded | AccountResult::Unknown))
            .count(),
        results
            .iter()
            .filter(|(_, r)| *r == AccountResult::Saving)
            .count(),
    )
}

fn entry_line(name: &str, result: AccountResult<'_>) -> String {
    match result {
        AccountResult::Created => format!("{name}: created"),
        AccountResult::Overwritten => format!("{name}: overwritten"),
        AccountResult::NotWritten(status) => format!("{name}: {}", status.label()),
        AccountResult::Failed(error) => format!("{name}: failed: {error}"),
        AccountResult::Superseded => format!(
            "{name}: not confirmed: a later save of this profile was written in place of the import's; check the profile"
        ),
        AccountResult::Unknown => format!(
            "{name}: not confirmed: what became of the import's write is no longer known; check the profile"
        ),
        AccountResult::Saving => format!("{name}: saving…"),
    }
}

#[cfg(feature = "js")]
/// Delete the export file once the import succeeded (explicit confirmation
/// in the front end). Logs one line.
pub(crate) fn delete_export_file(path: &Path) -> Result<(), ImportError> {
    std::fs::remove_file(path).map_err(|source| ImportFailure::Delete {
        path: path.to_path_buf(),
        source: Box::new(source),
    })?;
    host_log!(
        Category::Lifecycle,
        Level::Info,
        "{LABEL}: deleted the export file {}",
        path.display()
    );
    Ok(())
}
