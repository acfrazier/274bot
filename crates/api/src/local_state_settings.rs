//! Local-state typed writes for script settings and operator preferences:
//! the bounded row and edit shapes, their admission checks, and the
//! preference-change batch.

use super::local_state_leases::check_preference_row;
use super::{DomainIdentity, ErrorCode, LocalStateDomain, StoreVersion, ValidationReason};

/// Most changes one [`PreferencesEdit`] carries.
pub const MAX_PREF_EDIT_CHANGES: usize = 1 << 16;

/// Most key and value bytes one [`PreferencesEdit`] carries, summed over
/// its changes (the preferences file's own bound).
pub const MAX_PREF_EDIT_BYTES: usize = 1 << 20;

/// Maximum rows retained by the box-scoped script settings domain.
pub const MAX_RUNTIME_SETTINGS_ROWS: usize = 8_192;

/// Maximum UTF-8 bytes in a script settings namespace or key.
pub const MAX_RUNTIME_SETTING_NAME_BYTES: usize = 128;

/// Maximum UTF-8 bytes in one script settings raw value.
pub const MAX_RUNTIME_SETTING_VALUE_BYTES: usize = 64 * 1024;

/// One accepted box-scoped raw script setting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeSettingsRow {
    identity: DomainIdentity,
    namespace: String,
    key: String,
    raw: String,
}

impl RuntimeSettingsRow {
    /// A raw setting row. Names are exact UTF-8 strings; each is bounded.
    pub fn try_new(
        identity: &DomainIdentity,
        namespace: &str,
        key: &str,
        raw: &str,
    ) -> Result<Self, ErrorCode> {
        check_runtime_setting(identity, namespace, key, Some(raw))?;
        Ok(Self {
            identity: identity.clone(),
            namespace: namespace.to_string(),
            key: key.to_string(),
            raw: raw.to_string(),
        })
    }

    /// The row's local-state identity.
    pub fn identity(&self) -> &DomainIdentity {
        &self.identity
    }

    /// The exact namespace.
    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    /// The exact key.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The exact raw string.
    pub fn raw(&self) -> &str {
        &self.raw
    }

    /// Whether this row belongs to `identity`.
    pub fn matches_identity(&self, identity: &DomainIdentity) -> bool {
        &self.identity == identity
    }
}

fn check_runtime_setting(
    identity: &DomainIdentity,
    namespace: &str,
    key: &str,
    value: Option<&str>,
) -> Result<(), ErrorCode> {
    if identity.domain() != LocalStateDomain::ScriptRuntimeSettings {
        return Err(ErrorCode::Validation {
            domain: identity.domain(),
            reason: ValidationReason::Identity,
        });
    }
    for name in [namespace, key] {
        if name.is_empty() {
            return Err(ErrorCode::Validation {
                domain: LocalStateDomain::ScriptRuntimeSettings,
                reason: ValidationReason::Empty,
            });
        }
        if name.len() > MAX_RUNTIME_SETTING_NAME_BYTES {
            return Err(ErrorCode::Validation {
                domain: LocalStateDomain::ScriptRuntimeSettings,
                reason: ValidationReason::TooLong,
            });
        }
    }
    if value.is_some_and(|raw| raw.len() > MAX_RUNTIME_SETTING_VALUE_BYTES) {
        return Err(ErrorCode::Validation {
            domain: LocalStateDomain::ScriptRuntimeSettings,
            reason: ValidationReason::TooLong,
        });
    }
    Ok(())
}

/// One accepted script setting write or removal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeSettingsEdit {
    identity: DomainIdentity,
    expected: Option<StoreVersion>,
    namespace: String,
    key: String,
    value: Option<String>,
}

impl RuntimeSettingsEdit {
    /// Set `namespace`/`key` to the exact raw string.
    pub fn try_set(
        identity: DomainIdentity,
        expected: Option<StoreVersion>,
        namespace: &str,
        key: &str,
        raw: &str,
    ) -> Result<Self, ErrorCode> {
        check_runtime_setting(&identity, namespace, key, Some(raw))?;
        Ok(Self {
            identity,
            expected,
            namespace: namespace.to_string(),
            key: key.to_string(),
            value: Some(raw.to_owned()),
        })
    }

    /// Remove `namespace`/`key`; an absent setting is unchanged.
    pub fn try_remove(
        identity: DomainIdentity,
        expected: Option<StoreVersion>,
        namespace: &str,
        key: &str,
    ) -> Result<Self, ErrorCode> {
        check_runtime_setting(&identity, namespace, key, None)?;
        Ok(Self {
            identity,
            expected,
            namespace: namespace.to_owned(),
            key: key.to_owned(),
            value: None,
        })
    }

    /// The identity this edit writes.
    pub fn identity(&self) -> &DomainIdentity {
        &self.identity
    }

    /// The version this edit was written against, if any.
    pub fn expected(&self) -> Option<StoreVersion> {
        self.expected
    }

    /// Whether this edit may write `current`.
    pub fn applies_to(&self, current: StoreVersion) -> bool {
        self.expected.is_none_or(|expected| expected == current)
    }

    /// The exact namespace.
    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    /// The exact key.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The exact raw string to write, or `None` to remove the row.
    pub fn value(&self) -> Option<&str> {
        self.value.as_deref()
    }
}

/// One change of a [`PreferencesEdit`]: set a key (`<member>`, or
/// `<member>.<nested>` for one member of an object) to a JSON value, or
/// remove it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreferenceChange {
    key: String,
    value: Option<String>,
}

impl PreferenceChange {
    /// Set `key` to `value` (JSON text).
    pub fn set(key: &str, value: &str) -> Result<Self, ErrorCode> {
        check_preference_row(key, value)?;
        Ok(Self {
            key: key.to_string(),
            value: Some(value.to_string()),
        })
    }

    /// Remove `key` (nothing when it is absent).
    pub fn remove(key: &str) -> Result<Self, ErrorCode> {
        check_preference_row(key, "")?;
        Ok(Self {
            key: key.to_string(),
            value: None,
        })
    }

    /// The preference key.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The value set; `None` removes the key.
    pub fn value(&self) -> Option<&str> {
        self.value.as_deref()
    }

    fn len(&self) -> usize {
        self.key.len() + self.value.as_ref().map_or(0, String::len)
    }
}

/// One operator preference write in the `preferences` domain: every
/// change it carries is applied in one file replacement, or none is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreferencesEdit {
    identity: DomainIdentity,
    expected: Option<StoreVersion>,
    changes: Vec<PreferenceChange>,
}

impl PreferencesEdit {
    /// Write `key` to `value` for `identity`, expecting `expected`.
    pub fn try_new(
        identity: DomainIdentity,
        expected: Option<StoreVersion>,
        key: &str,
        value: &str,
    ) -> Result<Self, ErrorCode> {
        Self::batch(identity, expected, vec![PreferenceChange::set(key, value)?])
    }

    /// Apply `changes`, in order, for `identity`, expecting `expected`:
    /// at least one, at most [`MAX_PREF_EDIT_CHANGES`] and
    /// [`MAX_PREF_EDIT_BYTES`].
    pub fn batch(
        identity: DomainIdentity,
        expected: Option<StoreVersion>,
        changes: Vec<PreferenceChange>,
    ) -> Result<Self, ErrorCode> {
        let domain = identity.domain();
        if domain != LocalStateDomain::Preferences {
            return Err(ErrorCode::Validation {
                domain,
                reason: ValidationReason::Identity,
            });
        }
        if changes.is_empty() {
            return Err(ErrorCode::Validation {
                domain,
                reason: ValidationReason::Empty,
            });
        }
        if changes.len() > MAX_PREF_EDIT_CHANGES
            || changes.iter().map(PreferenceChange::len).sum::<usize>() > MAX_PREF_EDIT_BYTES
        {
            return Err(ErrorCode::Validation {
                domain,
                reason: ValidationReason::TooLong,
            });
        }
        Ok(Self {
            identity,
            expected,
            changes,
        })
    }

    /// The identity this edit writes.
    pub fn identity(&self) -> &DomainIdentity {
        &self.identity
    }

    /// The version this edit was written against, if any.
    pub fn expected(&self) -> Option<StoreVersion> {
        self.expected
    }

    /// The changes, in the order they apply.
    pub fn changes(&self) -> &[PreferenceChange] {
        &self.changes
    }

    /// Whether this edit may write `current`.
    pub fn applies_to(&self, current: StoreVersion) -> bool {
        self.expected.is_none_or(|next| next == current)
    }
}
