//! Local-state identity: the domain discriminant, the durable account and
//! content identities, and the domain key that binds them.

use std::fmt;

use crate::bank_memory::login_identity;

/// A local-state domain, by its canonical code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LocalStateDomain {
    /// Operator preferences.
    Preferences,
    /// One account's last-seen bank rows.
    BankHints,
    /// Eligible operator loadouts and catalogue reference values.
    LoadoutsReferences,
    /// Source-proven quest knowledge.
    Knowledge,
    /// One slot's raw script settings, across namespaces.
    ScriptRuntimeSettings,
    /// Root-wide per-card script defaults, outside the account settings port.
    OperatorScriptSettings,
    /// Root-wide launch server roster.
    Servers,
}

impl LocalStateDomain {
    /// Every domain, for exhaustive checks.
    pub const ALL: [LocalStateDomain; 7] = [
        LocalStateDomain::Preferences,
        LocalStateDomain::BankHints,
        LocalStateDomain::LoadoutsReferences,
        LocalStateDomain::Knowledge,
        LocalStateDomain::ScriptRuntimeSettings,
        LocalStateDomain::OperatorScriptSettings,
        LocalStateDomain::Servers,
    ];

    /// The canonical domain code.
    pub const fn code(self) -> &'static str {
        match self {
            LocalStateDomain::Preferences => "preferences",
            LocalStateDomain::BankHints => "bank-hints",
            LocalStateDomain::LoadoutsReferences => "loadouts-references",
            LocalStateDomain::Knowledge => "knowledge",
            LocalStateDomain::ScriptRuntimeSettings => "script-runtime-settings",
            LocalStateDomain::OperatorScriptSettings => "script-settings",
            LocalStateDomain::Servers => "servers",
        }
    }

    /// Parse a canonical code, or `None` for anything else.
    pub fn parse(code: &str) -> Option<Self> {
        match code {
            "preferences" => Some(LocalStateDomain::Preferences),
            "bank-hints" => Some(LocalStateDomain::BankHints),
            "loadouts-references" => Some(LocalStateDomain::LoadoutsReferences),
            "knowledge" => Some(LocalStateDomain::Knowledge),
            "script-runtime-settings" => Some(LocalStateDomain::ScriptRuntimeSettings),
            "script-settings" => Some(LocalStateDomain::OperatorScriptSettings),
            "servers" => Some(LocalStateDomain::Servers),
            _ => None,
        }
    }
}
impl fmt::Display for LocalStateDomain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// Whether `value` is one safe profile or content component: non-empty, not
/// `.` or `..`, and ASCII letters, digits, `.`, `_` and `-` only. The same rule
/// `vault` loads profiles under; restated because `api` cannot depend on `vault`.
fn is_component(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// Longest profile name a key carries.
pub const MAX_PROFILE_CHARS: usize = 64;

/// Longest content identity a scope carries.
pub const MAX_CONTENT_CHARS: usize = 128;

/// Why an [`AccountKey`] or [`ContentScope`] was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdentityError {
    /// The profile is empty, too long, or not one safe path component.
    #[error("profile is not a safe component")]
    UnsafeProfile,
    /// The name is empty, too long, carries a hostile byte, or spells no
    /// account at all.
    #[error("name is not a login identity")]
    UnsafeAccount,
    /// The content identity is empty, too long, or not one safe component.
    #[error("content is not a safe component")]
    UnsafeContent,
}

/// The durable account identity: the launch profile plus the canonical login
/// identity. Never a display label, slot index or run key: renaming a label
/// does not invent another account.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AccountKey {
    profile: String,
    account: String,
}

impl AccountKey {
    /// Longest login name the login block carries; the server refuses longer
    /// names before decoding them.
    pub const MAX_ACCOUNT_CHARS: usize = 12;

    /// Key `name` under `profile`, which must be one safe path component. The
    /// name is canonicalized by [`login_identity`] as the bank hint path spells
    /// it; a hostile or over-long name, or one that spells no account, is refused
    /// rather than stored under an arbitrary identity. `Alice Smith`,
    /// `alice_smith` and ` alice smith` are one key.
    pub fn try_new(profile: &str, name: &str) -> Result<Self, IdentityError> {
        if profile.len() > MAX_PROFILE_CHARS || !is_component(profile) {
            return Err(IdentityError::UnsafeProfile);
        }
        if name.len() > Self::MAX_ACCOUNT_CHARS
            || !name
                .bytes()
                .all(|byte| matches!(byte, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b' ' | b'_'))
        {
            return Err(IdentityError::UnsafeAccount);
        }
        let Some(account) = login_identity(name) else {
            return Err(IdentityError::UnsafeAccount);
        };
        Ok(Self {
            profile: profile.to_string(),
            account,
        })
    }

    /// The launch profile (server namespace).
    pub fn profile(&self) -> &str {
        &self.profile
    }

    /// The canonical validated login identity.
    pub fn account(&self) -> &str {
        &self.account
    }
}

impl fmt::Display for AccountKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.profile, self.account)
    }
}

/// The durable content identity: the selected engine revision and the content
/// identity the observations were made under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentScope {
    revision: crate::domain::ClientRevision,
    content: String,
}

impl ContentScope {
    /// Scope observations to `revision` and `content`.
    pub fn try_new(
        revision: crate::domain::ClientRevision,
        content: &str,
    ) -> Result<Self, IdentityError> {
        if content.len() > MAX_CONTENT_CHARS || !is_component(content) {
            return Err(IdentityError::UnsafeContent);
        }
        Ok(Self {
            revision,
            content: content.to_string(),
        })
    }

    /// The selected engine revision.
    pub fn revision(&self) -> crate::domain::ClientRevision {
        self.revision
    }

    /// The content identity.
    pub fn content(&self) -> &str {
        &self.content
    }
}

/// The durable key of one domain's state: domain, account and content scope.
/// There is deliberately no slot field: retiring a slot revokes future submission
/// authority but never erases, renames or re-keys an accepted durable write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainIdentity {
    domain: LocalStateDomain,
    account: AccountKey,
    scope: ContentScope,
}

impl DomainIdentity {
    /// Key `domain` for `account` under `scope`.
    pub fn new(domain: LocalStateDomain, account: AccountKey, scope: ContentScope) -> Self {
        Self {
            domain,
            account,
            scope,
        }
    }

    /// The domain.
    pub fn domain(&self) -> LocalStateDomain {
        self.domain
    }

    /// The account.
    pub fn account(&self) -> &AccountKey {
        &self.account
    }

    /// The content scope.
    pub fn scope(&self) -> &ContentScope {
        &self.scope
    }
}
