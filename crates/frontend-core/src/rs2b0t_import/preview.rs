//! The preview: mapping the file onto the vault without writing anything.

use std::collections::{BTreeMap, BTreeSet};

use vault::{Profile, ProfileSettings, Vault};

use super::mapping::{credential_problem, map_account, CredentialProblem, ImportCatalog};
use super::parse::{BoxStorage, ExportAccount, ExportFile};
use super::redact::{shown, skipped, Skipped};
use super::{MAIN_TAB, PLAINTEXT_WARNING};

/// What happens to an account that is already in the vault.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConflictPolicy {
    /// Keep the vault's profile as it is.
    #[default]
    Skip,
    /// Write the export's password and world and the settings it carries
    /// into the profile; every other setting and parameter is kept.
    Overwrite,
}

/// The operator's choices for one preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ImportChoices {
    pub policy: ConflictPolicy,
    /// Import accounts the 289 client cannot log in with as well
    /// ([`CredentialProblem`]); off by default.
    pub include_unusable: bool,
}

impl From<ConflictPolicy> for ImportChoices {
    fn from(policy: ConflictPolicy) -> Self {
        Self {
            policy,
            include_unusable: false,
        }
    }
}

/// What the import does with one account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountStatus {
    /// Not in the vault: created.
    New,
    /// In the vault and Overwrite chosen: the export's values written in.
    Overwrite,
    /// In the vault and already equal to what Overwrite would write.
    Unchanged,
    /// In the vault and Skip chosen: kept as it is.
    Exists,
    /// The file lists this username again; its first entry is used.
    Duplicate,
    /// The username is only spaces.
    BlankName,
    /// The 289 client cannot log in with it ([`AccountPlan::problem`]), and
    /// importing such accounts was not chosen.
    Unusable,
}

impl AccountStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::New => "new profile",
            Self::Overwrite => {
                "overwrite existing profile (settings the export does not carry are kept)"
            }
            Self::Unchanged => "already matches the export: nothing to write",
            Self::Exists => "already in the vault: kept as it is (choose Overwrite to replace it)",
            Self::Duplicate => "listed twice in the file: only its first entry is imported",
            Self::BlankName => "the username is only spaces: not imported",
            Self::Unusable => {
                "unusable: the 289 client cannot log in with it, so it is not imported"
            }
        }
    }
}

/// One account in the preview.
pub struct AccountPlan {
    pub(crate) username: String,
    pub(crate) status: AccountStatus,
    /// Why the 289 client cannot log in with it, if it cannot.
    pub(crate) problem: Option<CredentialProblem>,
    /// The row to write (New and Overwrite only).
    pub(crate) row: Option<Profile>,
    #[cfg(feature = "js")]
    /// The vault row it replaces (Overwrite only), for the log line.
    pub(crate) old: Option<Profile>,
    pub(crate) imported: Vec<String>,
    pub(crate) kept: Vec<String>,
    pub(crate) skipped: Vec<Skipped>,
}

impl AccountPlan {
    pub fn username(&self) -> &str {
        &self.username
    }

    pub fn status(&self) -> AccountStatus {
        self.status
    }

    /// Why the 289 client cannot log in with this account, if it cannot.
    pub fn problem(&self) -> Option<CredentialProblem> {
        self.problem
    }

    /// What the import carries over, one line per item (no password). On
    /// an existing profile each parameter says `[new]`, `[unchanged]` or
    /// `[was <value>]`.
    pub fn imported(&self) -> &[String] {
        &self.imported
    }

    /// The existing profile's parameters of the imported cards that the
    /// export does not carry: they stay as they are.
    pub fn kept(&self) -> &[String] {
        &self.kept
    }

    pub fn skipped(&self) -> &[Skipped] {
        &self.skipped
    }

    /// The settings the import writes (New and Overwrite only).
    pub fn settings(&self) -> Option<&ProfileSettings> {
        self.row.as_ref().map(|row| &row.settings)
    }

    /// The detail lines under the account, in the preview and the report.
    pub(crate) fn detail_lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(problem) = self.problem {
            out.push(format!(
                "  cannot log in on the 289 server: {}",
                problem.reason()
            ));
        }
        if self.row.is_some() {
            out.push("  password: imported into the vault".into());
            out.extend(self.imported.iter().map(|line| format!("  {line}")));
            out.extend(self.kept.iter().map(|line| format!("  kept: {line}")));
        }
        out
    }
}

/// The preview: every account and file-level item, nothing written.
pub struct ImportPlan {
    pub(crate) choices: ImportChoices,
    pub(crate) accounts: Vec<AccountPlan>,
    pub(crate) file_skipped: Vec<Skipped>,
}

impl ImportPlan {
    pub fn policy(&self) -> ConflictPolicy {
        self.choices.policy
    }

    pub fn choices(&self) -> ImportChoices {
        self.choices
    }

    pub fn accounts(&self) -> &[AccountPlan] {
        &self.accounts
    }

    /// Items of the file that belong to no single account.
    pub fn file_skipped(&self) -> &[Skipped] {
        &self.file_skipped
    }

    pub fn count(&self, status: AccountStatus) -> usize {
        self.accounts.iter().filter(|a| a.status == status).count()
    }

    /// Accounts the 289 client cannot log in with, imported or not.
    pub fn unusable(&self) -> usize {
        self.accounts.iter().filter(|a| a.problem.is_some()).count()
    }

    /// Whether confirming would write anything.
    pub fn writes(&self) -> bool {
        self.accounts.iter().any(|a| a.row.is_some())
    }

    /// The preview text, shared by the panel and the TUI. Each line is
    /// redacted whole: an account's name, or parts joined into one line,
    /// can spell a password no single part held.
    pub fn lines(&self) -> Vec<String> {
        let mut out = vec![
            format!(
                "{} accounts: {} new, {} to overwrite, {} unchanged, {} kept as they are, {} duplicate, {} unusable.",
                self.accounts.len(),
                self.count(AccountStatus::New),
                self.count(AccountStatus::Overwrite),
                self.count(AccountStatus::Unchanged),
                self.count(AccountStatus::Exists),
                self.count(AccountStatus::Duplicate),
                self.count(AccountStatus::Unusable),
            ),
            format!(
                "Existing profiles: {}.",
                match self.choices.policy {
                    ConflictPolicy::Skip => "skip (kept as they are)",
                    ConflictPolicy::Overwrite =>
                        "overwrite (settings and parameters the export does not carry are kept)",
                }
            ),
        ];
        let unusable = self.unusable();
        if unusable > 0 {
            let (accounts, are) = if unusable == 1 {
                ("account", "is")
            } else {
                ("accounts", "are")
            };
            out.push(if self.choices.include_unusable {
                format!("{unusable} {accounts} the 289 client cannot log in with {are} imported anyway, as chosen.")
            } else {
                format!("{unusable} {accounts} the 289 client cannot log in with {are} not imported (you can choose to import them anyway).")
            });
        }
        for account in &self.accounts {
            out.push(String::new());
            out.push(format!("{}: {}", account.username, account.status.label()));
            out.extend(account.detail_lines());
            for skip in &account.skipped {
                out.push(format!("  not imported: {}: {}", skip.item, skip.reason));
            }
        }
        if !self.file_skipped.is_empty() {
            out.push(String::new());
            for skip in &self.file_skipped {
                out.push(format!("not imported: {}: {}", skip.item, skip.reason));
            }
        }
        out.push(String::new());
        out.push(PLAINTEXT_WARNING.into());
        out.into_iter().map(shown).collect()
    }
}

/// Map the file onto the vault: the preview. Writes nothing. A new
/// profile takes `first_uid` ([`crate::OperatorSession::fresh_uid`]) and
/// the uids after it.
pub fn plan_import(
    file: &ExportFile,
    vault: &Vault,
    first_uid: i32,
    catalog: &impl ImportCatalog,
    choices: impl Into<ImportChoices>,
) -> ImportPlan {
    let mut planner = Planner {
        vault,
        storage: &file.storage,
        catalog,
        choices: choices.into(),
        next_uid: first_uid,
        seen: BTreeSet::new(),
        accounts: Vec::with_capacity(file.accounts.len()),
    };
    for account in &file.accounts {
        planner.add(account);
    }
    ImportPlan {
        choices: planner.choices,
        accounts: planner.accounts,
        file_skipped: file_skipped(file),
    }
}

struct Planner<'a> {
    vault: &'a Vault,
    storage: &'a BTreeMap<String, BoxStorage>,
    catalog: &'a dyn ImportCatalog,
    choices: ImportChoices,
    next_uid: i32,
    seen: BTreeSet<String>,
    accounts: Vec<AccountPlan>,
}

impl Planner<'_> {
    fn add(&mut self, account: &ExportAccount) {
        let username = account.username.trim().to_owned();
        if username.is_empty() {
            self.accounts.push(self.status_only(
                account.username.clone(),
                AccountStatus::BlankName,
                None,
            ));
            return;
        }
        if !self.seen.insert(username.clone()) {
            self.accounts
                .push(self.status_only(username, AccountStatus::Duplicate, None));
            return;
        }
        let existing = self.vault.get(&username);
        if existing.is_some() && self.choices.policy == ConflictPolicy::Skip {
            self.accounts
                .push(self.status_only(username, AccountStatus::Exists, None));
            return;
        }
        let problem = credential_problem(&username, account.password.as_str());
        if problem.is_some() && !self.choices.include_unusable {
            self.accounts
                .push(self.status_only(username, AccountStatus::Unusable, problem));
            return;
        }
        self.add_mapped(account, username, existing, problem);
    }

    fn add_mapped(
        &mut self,
        account: &ExportAccount,
        username: String,
        existing: Option<&Profile>,
        problem: Option<CredentialProblem>,
    ) {
        let mapped = map_account(account, self.storage.get(&account.username), self.catalog);
        #[cfg(feature = "js")]
        let mut old = None;
        let (status, row) = match existing {
            None => {
                let mut settings = ProfileSettings::default();
                mapped.apply(&mut settings);
                let row = Profile {
                    username: username.clone(),
                    password: account.password.clone(),
                    uid: self.next_uid,
                    settings,
                };
                self.next_uid += 1;
                (AccountStatus::New, Some(row))
            }
            Some(current) => {
                let mut row = current.clone();
                row.password = account.password.clone();
                mapped.apply(&mut row.settings);
                if row == *current {
                    (AccountStatus::Unchanged, None)
                } else {
                    #[cfg(feature = "js")]
                    {
                        old = Some(current.clone());
                    }
                    (AccountStatus::Overwrite, Some(row))
                }
            }
        };
        let described = mapped.describe(existing.map(|p| &p.settings));
        self.accounts.push(AccountPlan {
            username,
            status,
            problem,
            row,
            #[cfg(feature = "js")]
            old,
            imported: described.imported,
            kept: described.kept,
            skipped: described.skipped,
        });
    }

    fn status_only(
        &self,
        username: String,
        status: AccountStatus,
        problem: Option<CredentialProblem>,
    ) -> AccountPlan {
        AccountPlan {
            username,
            status,
            problem,
            row: None,
            #[cfg(feature = "js")]
            old: None,
            imported: Vec::new(),
            kept: Vec::new(),
            skipped: Vec::new(),
        }
    }
}

fn file_skipped(file: &ExportFile) -> Vec<Skipped> {
    let mut out = Vec::new();
    if !file.tabs.is_empty() {
        out.push(skipped(
            format!("tabs ({})", file.tabs.join(", ")),
            "274bot has no profile tabs or groups",
        ));
    }
    if file.active_tab != MAIN_TAB {
        out.push(skipped(
            format!("active tab '{}'", file.active_tab),
            "274bot has no profile tabs or groups",
        ));
    }
    let listed: BTreeSet<&str> = file.accounts.iter().map(|a| a.username.as_str()).collect();
    for (user, storage) in &file.storage {
        if !listed.contains(user.as_str()) {
            out.push(skipped(
                format!("stored settings for '{user}' ({} items)", storage.len()),
                "the file has no account with this name",
            ));
        }
    }
    out
}
