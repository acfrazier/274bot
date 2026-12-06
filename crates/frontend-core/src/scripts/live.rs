use serde_json::{Map, Value};
use std::fmt::Write as _;
use std::sync::Arc;

use crate::operations::OperationId;
use crate::profiles::ProfileAuditBefore;

/// A card's parameters bound to the run they were edited for.
#[derive(Debug)]
pub struct LiveSettings {
    /// Card identity and run generation the push is fenced to.
    pub(crate) identity: String,
    pub(crate) generation: u64,
    /// Native controls also bind the worker incarnation and session.
    pub(crate) run: Option<api::selected::RunKey>,
    /// The run's whole bag: the card's merged parameters and its profile's
    /// global settings.
    pub(crate) bag: Arc<Map<String, Value>>,
    /// Present only after the native preparer has validated the complete bag.
    pub(crate) prepared: Option<Arc<script::native::PreparedConfig>>,
}

impl PartialEq for LiveSettings {
    fn eq(&self, other: &Self) -> bool {
        self.identity == other.identity
            && self.generation == other.generation
            && self.run == other.run
            && self.bag == other.bag
            && match (&self.prepared, &other.prepared) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                _ => false,
            }
    }
}

impl LiveSettings {
    /// Card identity the push is fenced to.
    pub fn identity(&self) -> &str {
        &self.identity
    }

    /// Run generation the push is fenced to.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Native controls also bind the worker incarnation and session.
    pub fn run(&self) -> Option<api::selected::RunKey> {
        self.run
    }

    /// The run's whole bag.
    pub fn bag(&self) -> &Map<String, Value> {
        &self.bag
    }

    /// Present only after the native preparer has validated the complete bag.
    #[cfg(any(test, feature = "test-support"))]
    pub fn prepared(&self) -> Option<&script::native::PreparedConfig> {
        self.prepared.as_deref()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LiveDeliveryKind {
    NotRunning,
    Delivered,
    Applied,
    PendingBoundary,
    RestartRequired,
    Rejected,
    Unchanged,
    Stale,
}

/// What a durable parameter write did to the run captured at edit time.
#[derive(Debug, PartialEq, Eq)]
pub struct LiveDelivery {
    kind: LiveDeliveryKind,
    reason: Option<String>,
}

impl LiveDelivery {
    /// No run of that card was captured, or it has ended.
    pub const NOT_RUNNING: Self = Self {
        kind: LiveDeliveryKind::NotRunning,
        reason: None,
    };
    pub const DELIVERED: Self = Self {
        kind: LiveDeliveryKind::Delivered,
        reason: None,
    };
    pub const APPLIED: Self = Self {
        kind: LiveDeliveryKind::Applied,
        reason: None,
    };
    pub const PENDING_BOUNDARY: Self = Self {
        kind: LiveDeliveryKind::PendingBoundary,
        reason: None,
    };
    pub const RESTART_REQUIRED: Self = Self {
        kind: LiveDeliveryKind::RestartRequired,
        reason: None,
    };
    /// The run already had this bag.
    pub const UNCHANGED: Self = Self {
        kind: LiveDeliveryKind::Unchanged,
        reason: None,
    };
    /// The captured run was replaced (identity or generation changed)
    /// before the write became durable; it was not posted to.
    pub const STALE: Self = Self {
        kind: LiveDeliveryKind::Stale,
        reason: None,
    };

    /// The write was rejected with `reason`.
    pub fn rejected(reason: impl Into<String>) -> Self {
        Self {
            kind: LiveDeliveryKind::Rejected,
            reason: Some(reason.into()),
        }
    }

    pub(crate) fn kind(&self) -> LiveDeliveryKind {
        self.kind
    }

    /// Rejection text, when this delivery was refused.
    pub fn rejection(&self) -> Option<&str> {
        self.reason.as_deref()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsResultKind {
    Saved,
    Superseded,
    Failed,
}

#[derive(Debug, PartialEq, Eq)]
pub struct SettingsResult {
    kind: SettingsResultKind,
    delivery: Option<LiveDelivery>,
    error: Option<String>,
}

impl SettingsResult {
    /// This edit never settled on its own: a newer edit of the same card's
    /// parameters in the same commit replaced it, or the commit failed and
    /// a newer write of the profile reports the failure.
    pub const SUPERSEDED: Self = Self {
        kind: SettingsResultKind::Superseded,
        delivery: None,
        error: None,
    };

    /// A durable save with its live delivery.
    pub fn saved(delivery: LiveDelivery) -> Self {
        Self {
            kind: SettingsResultKind::Saved,
            delivery: Some(delivery),
            error: None,
        }
    }

    /// A failed write.
    pub fn failed(error: impl Into<String>) -> Self {
        Self {
            kind: SettingsResultKind::Failed,
            delivery: None,
            error: Some(error.into()),
        }
    }

    /// Whether this result is a durable save.
    pub fn is_saved(&self) -> bool {
        self.kind == SettingsResultKind::Saved
    }

    /// Whether this edit was replaced by a later write.
    pub fn is_superseded(&self) -> bool {
        self.kind == SettingsResultKind::Superseded
    }

    /// Whether this result failed.
    pub fn is_failed(&self) -> bool {
        self.kind == SettingsResultKind::Failed
    }

    /// Live delivery of a saved write.
    pub fn delivery(&self) -> Option<&LiveDelivery> {
        self.delivery.as_ref()
    }

    /// Failure text, when this result failed.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

/// One settled script-parameter write.
#[derive(Debug, PartialEq, Eq)]
pub struct SettingsWrite {
    pub(crate) op: OperationId,
    pub(crate) profile: String,
    pub(crate) result: SettingsResult,
}

impl SettingsWrite {
    pub(crate) fn new(op: OperationId, profile: impl Into<String>, result: SettingsResult) -> Self {
        Self {
            op,
            profile: profile.into(),
            result,
        }
    }

    /// The write's operation.
    pub fn op(&self) -> OperationId {
        self.op
    }

    /// The profile written.
    pub fn profile(&self) -> &str {
        &self.profile
    }

    /// How the write ended.
    pub fn result(&self) -> &SettingsResult {
        &self.result
    }
}

fn script_settings_values(settings: &vault::ProfileSettings, identity: &str) -> Map<String, Value> {
    script_settings_values_from_entry(identity, settings.script_settings.get(identity))
}

fn script_settings_values_from_entry(
    identity: &str,
    entry: Option<&Map<String, Value>>,
) -> Map<String, Value> {
    if identity.starts_with("compiled:") {
        return entry
            .and_then(|entry| vault::CompiledSettingsRecord::view(entry).ok())
            .map(|(_, values)| values.clone())
            .unwrap_or_default();
    }
    entry.cloned().unwrap_or_default()
}

fn format_script_settings_log(
    card: &str,
    action: &str,
    schema: &[script::SettingDef],
    old: &Map<String, Value>,
    new: &Map<String, Value>,
) -> String {
    let mut details = String::new();
    write!(&mut details, "card {card}; action {action}").expect("writing to String cannot fail");
    let changed = append_schema_changes(&mut details, schema, old, new)
        | append_removed_fields(&mut details, schema, old, new)
        | append_added_fields(&mut details, schema, old, new);
    if !changed {
        let old = serde_json::to_string(old).expect("JSON settings maps always serialize");
        let new = serde_json::to_string(new).expect("JSON settings maps always serialize");
        append_script_setting_log_change(
            &mut details,
            "settings",
            Some(&Value::String(old)),
            Some(&Value::String(new)),
        );
    }
    details
}

fn append_schema_changes(
    details: &mut String,
    schema: &[script::SettingDef],
    old: &Map<String, Value>,
    new: &Map<String, Value>,
) -> bool {
    let mut changed = false;
    for setting in schema {
        if old.get(&setting.id) == new.get(&setting.id) {
            continue;
        }
        changed = true;
        let default = setting_default_value(setting);
        append_script_setting_log_change(
            details,
            &setting.id,
            old.get(&setting.id).or(default.as_ref()),
            new.get(&setting.id).or(default.as_ref()),
        );
    }
    changed
}

fn append_removed_fields(
    details: &mut String,
    schema: &[script::SettingDef],
    old: &Map<String, Value>,
    new: &Map<String, Value>,
) -> bool {
    let mut changed = false;
    for (field, old_value) in old {
        if schema.iter().any(|setting| setting.id == *field) || new.get(field) == Some(old_value) {
            continue;
        }
        changed = true;
        append_script_setting_log_change(details, field, Some(old_value), new.get(field));
    }
    changed
}

fn append_added_fields(
    details: &mut String,
    schema: &[script::SettingDef],
    old: &Map<String, Value>,
    new: &Map<String, Value>,
) -> bool {
    let mut changed = false;
    for (field, new_value) in new {
        if schema.iter().any(|setting| setting.id == *field) || old.contains_key(field) {
            continue;
        }
        changed = true;
        append_script_setting_log_change(details, field, None, Some(new_value));
    }
    changed
}

fn append_script_setting_log_change(
    details: &mut String,
    field: &str,
    old: Option<&Value>,
    new: Option<&Value>,
) {
    write!(details, "; field {field}; old ").expect("writing to String cannot fail");
    match old {
        Some(value) => write!(details, "{value}").expect("writing to String cannot fail"),
        None => details.push_str("<unset>"),
    }
    details.push_str("; new ");
    match new {
        Some(value) => write!(details, "{value}").expect("writing to String cannot fail"),
        None => details.push_str("<unset>"),
    }
}

fn setting_default_value(setting: &script::SettingDef) -> Option<Value> {
    let default = setting.default.as_deref()?;
    match serde_json::from_str(default) {
        Ok(value) => Some(value),
        Err(_) => Some(Value::String(default.to_owned())),
    }
}

/// Log metadata for a setting write. The values come from the committed
/// rows when the write settles.
pub(crate) struct ScriptSettingsLog {
    pub(crate) identity: String,
    pub(crate) card: String,
    pub(crate) action: &'static str,
    pub(crate) schema: Vec<script::SettingDef>,
}

impl ScriptSettingsLog {
    pub(crate) fn details(
        &self,
        before: Option<&ProfileAuditBefore>,
        after: &vault::ProfileSettings,
    ) -> String {
        let old = match before {
            Some(ProfileAuditBefore::ScriptSettings(values)) => {
                script_settings_values_from_entry(&self.identity, values.as_ref())
            }
            _ => Map::new(),
        };
        let new = script_settings_values(after, &self.identity);
        format_script_settings_log(&self.card, self.action, &self.schema, &old, &new)
    }
}
