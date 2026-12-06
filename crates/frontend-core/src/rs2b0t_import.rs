//! Import of rs2b0t's own profile export (`rs2b0t-profiles.json`, written by
//! rs2b0t's Settings → export; rs2b0t `src/bot/multibox/ProfileTransfer.ts`).
//!
//! The file is rs2b0t's unlocked vault plus each account's box storage, in
//! plain text. [`parse_profile_file`] checks it as strictly as rs2b0t's own
//! `parseProfileFile` does (kind, version, shapes; `storage` may be absent,
//! as there). Its errors name a field and the type of value found, never
//! without writing anything: the preview. The front ends stage its planned
//! rows, then the existing CreateProfile and SaveProfile commands write each
//! account through the session's ordinary profile writers. Every item the
//! import does not carry over is listed with its reason in the preview and
//! final report.
//! preview and in the final report.
//!
//! Password handling, and what it does not cover:
//! - The file is read into one buffer sized from the file's length, which
//!   becomes a [`vault::Secret`] (zeroed on drop); a file that is not UTF-8 is
//!   zeroed. The account passwords are copied into [`vault::Secret`]s.
//! - The file is checked to be JSON before any value tree is built, so a
//!   malformed file builds no partial tree. Once the tree exists, every
//!   string value in it is zeroed when it is dropped.
//! - Every non-empty password in the file is registered for log redaction
//!   ([`api::hostlog::register_secret`]) as soon as the file parses, before
//!   any preview text exists: also for an account the import then skips,
//!   and when the import is never confirmed. Every string the importer
//!   builds to show, or keeps in a type that derives `Debug` (preview and
//!   report lines, [`Skipped`] items and reasons, per-parameter lines,
//!   refusals), passes through [`api::hostlog::redact`] when it is built.
//!   So a password that turns up again in any other field (a tab, a stored
//!   key or value, a clue duel partner, even another account's name) shows
//!   as `***` there, and in every copy the panel, the TUI and the log
//!   message keep. The log line's account column (its slot) is not
//!   redacted: it names the account, even one whose name equals a
//!   password. The values written into the vault are the file's, unchanged.
//! - Not covered (best effort, as [`vault::Secret`] itself): object keys; a value
//!   that a repeated key in the same object replaced (serde_json drops it
//!   before this module sees the tree); serde_json's own scratch buffer
//!   for strings with escapes; a buffer the read had to grow because the
//!   file grew while it was read; and the process-lifetime log redaction
//!   list, which keeps a copy of every password of every parsed file (and
//!   of every saved password) so the log never shows one.
//!
//! [`ProfileImport`] is the flow the panel and the TUI both render: path,
//! preview, confirm, report, and the optional deletion of the export file.

#[cfg(feature = "js")]
use crate::session::StagedProfileWrite;

mod convert;
#[cfg(feature = "js")]
mod flow;
#[cfg(feature = "js")]
mod flow_confirm;
mod mapping;
mod parse;
mod preview;
mod read;
mod redact;
mod run;

/// rs2b0t's `PROFILE_FILE_KIND`.
pub const PROFILE_FILE_KIND: &str = "rs2b0t-multibox-profiles";
/// rs2b0t's `PROFILE_FILE_VERSION`; the only version this importer reads.
pub const PROFILE_FILE_VERSION: u64 = 1;
/// rs2b0t's `PROFILE_FILE_NAME`: the name its export suggests.
pub const PROFILE_FILE_NAME: &str = "rs2b0t-profiles.json";
/// Shown with every preview and report.
pub const PLAINTEXT_WARNING: &str = "This export file holds your rs2b0t account passwords in plain text. Delete it after the import, or keep it somewhere safe.";
/// The label failed writes carry on the banner and status line.
pub const LABEL: &str = "rs2b0t import";
/// The most characters of a login password. The 289 server refuses a
/// longer (or empty) one before it checks anything else (lostcity-289
/// `engine/src/engine/World.ts:2221-2225`, reply 3), and the bound client's
/// title form stops at 20 (`vendor/fr-client-rust`
/// `crates/client/src/client/client.rs:10823-10825`). The login name's
/// limit is [`script::bank_hints::MAX_ACCOUNT_CHARS`] (`World.ts:2215-2219`,
/// client `client.rs:10807-10809`).
pub const MAX_PASSWORD_CHARS: usize = 20;

/// rs2b0t's tab for accounts without one; it is never stored explicitly.
const MAIN_TAB: &str = "Main";
/// An export of a few hundred accounts is well under a megabyte.
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// rs2b0t's box key holding a per-tab copy of the login.
const CREDS_KEY: &str = "creds";

#[cfg(feature = "js")]
/// A prepared account write; the profile is consumed by its writer row.
pub(crate) struct StagedImportAccount {
    pub(crate) index: usize,
    pub(crate) username: String,
    pub(crate) write: StagedProfileWrite,
}

pub use mapping::{CatalogCard, CredentialProblem, ImportCatalog};
pub use parse::{parse_profile_file, BoxStorage, ExportAccount, ExportFile, ImportError};
pub use preview::{
    plan_import, AccountPlan, AccountStatus, ConflictPolicy, ImportChoices, ImportPlan,
};
pub use read::read_profile_file;
pub use redact::Skipped;
pub use run::{AccountResult, ImportRun};

#[cfg(feature = "js")]
pub use flow::{ProfileImport, Stage};
