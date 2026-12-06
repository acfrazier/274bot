//! Operator-store and native-status fixtures: the root-wide settings store
//! parameter-pane tests write through, and the native card statuses and
//! snapshots the live tests hold across polls.

use std::path::Path;

use serde_json::{Map, Value};

use crate::scripts::{CardSource, CompiledCardId, Scripts, StatusView};
use crate::session::OperatorSession;
use crate::views::SlotDetail;

use super::super::VaultFixture;
use super::library_schema::TestSchema;

fn open_operator_settings(
    path: std::path::PathBuf,
) -> host_play::local_state::OperatorScriptSettings {
    let root = path
        .parent()
        .expect("operator settings path has a parent")
        .to_path_buf();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))
            .expect("make operator settings fixture directory private");
        let source = root.join("script-settings.json");
        if source.exists() {
            std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o600))
                .expect("make operator settings source private");
        }
    }
    let service = host_play::local_state::LocalStateService::open_process(
        host_play::local_state::StateRoot::new(root),
    );
    let settings = service.operator_script_settings();
    settings
        .wait_ready(std::time::Duration::from_secs(5))
        .expect("operator settings fixture is readable");
    settings
}

/// Root-wide operator settings used by parameter-pane tests.
pub struct TestStore {
    settings: host_play::local_state::OperatorScriptSettings,
}

impl TestStore {
    /// Open the operator settings in the root containing `path`.
    pub fn at(path: std::path::PathBuf) -> Self {
        Self {
            settings: open_operator_settings(path),
        }
    }

    /// Schema defaults over this store's operator overrides (tests).
    pub fn merged_bag(
        &self,
        source: CardSource,
        name: &str,
        schema: &TestSchema,
        inject: Option<&Map<String, Value>>,
    ) -> Map<String, Value> {
        script::merge_bag(
            &schema.defs,
            &self.settings.overrides(source.to_script(), name),
            inject,
        )
    }

    /// This store's operator overrides for one card (tests).
    pub fn overrides(&self, source: CardSource, name: &str) -> Map<String, Value> {
        self.settings.overrides(source.to_script(), name)
    }

    /// Set and durably commit one override (tests).
    pub fn set_value(
        &mut self,
        source: CardSource,
        name: &str,
        id: &str,
        value: Value,
    ) -> Result<(), String> {
        self.settings
            .set_value(source.to_script(), name, id, value)
            .map_err(|error| error.to_string())?
            .wait(std::time::Duration::from_secs(5))
            .map_err(|error| error.to_string())
    }
}

impl Scripts {
    #[cfg(feature = "js")]
    /// Set and durably commit one operator override (tests).
    pub fn set_operator_value(&self, source: CardSource, name: &str, id: &str, value: Value) {
        self.set_operator_value_for_test(source.to_script(), name, id, value)
            .expect("operator settings write");
    }

    #[cfg(feature = "js")]
    /// Set and durably commit one string operator override (tests).
    pub fn set_operator_str(&self, source: CardSource, name: &str, id: &str, value: &str) {
        self.set_operator_value(source, name, id, Value::String(value.to_owned()));
    }

    #[cfg(feature = "js")]
    /// The durable operator overrides for one card (tests).
    pub fn operator_overrides(&self, source: CardSource, name: &str) -> Map<String, Value> {
        self.operator_overrides_for_test(source.to_script(), name)
    }
}

/// A native card's published status: run identity, compiled card, phase,
/// settings revisions, status fields and terminal failure. Tests build it
/// here and read it through [`StatusView`] or attach it to a slot detail;
/// they never name the script crate.
pub struct NativeStatus {
    status: script::native::ScriptStatus,
}

impl NativeStatus {
    fn base(card: CompiledCardId) -> script::native::ScriptStatus {
        script::native::ScriptStatus {
            run: api::selected::RunKey {
                slot: 1,
                run: 2,
                session: 3,
            },
            card: card.to_script(),
            phase: script::native::NativePhase::Working,
            active_settings: 1,
            pending_settings: None,
            fields: std::sync::Arc::from([]),
            survival: script::survival::SurvivalReport::default(),
            failure: None,
        }
    }

    /// A working status for `card` (tests).
    pub fn working(card: CompiledCardId) -> Self {
        Self {
            status: Self::base(card),
        }
    }

    /// A blocked status for `card` with a terminal failure (tests).
    pub fn blocked(card: CompiledCardId, code: &str, message: &str) -> Self {
        let mut status = Self::base(card);
        status.phase = script::native::NativePhase::Blocked;
        status.failure = Some(script::native::ScriptFailure {
            code: std::sync::Arc::from(code),
            message: std::sync::Arc::from(message),
        });
        Self { status }
    }

    /// The run identity (tests).
    pub fn with_run(mut self, slot: u64, run: u64, session: u64) -> Self {
        self.status.run = api::selected::RunKey { slot, run, session };
        self
    }

    /// The settings revision the run applies (tests).
    pub fn with_active_settings(mut self, active: u64) -> Self {
        self.status.active_settings = active;
        self
    }

    /// A settings revision the run has not applied yet (tests).
    pub fn with_pending_settings(mut self, pending: u64) -> Self {
        self.status.pending_settings = Some(pending);
        self
    }

    /// Append one text field (tests).
    pub fn with_text_field(mut self, key: &'static str, label: &'static str, value: &str) -> Self {
        let mut fields = self.status.fields.to_vec();
        fields.push(script::native::StatusField {
            key,
            label,
            value: script::native::StatusValue::Text(std::sync::Arc::from(value)),
        });
        self.status.fields = std::sync::Arc::from(fields);
        self
    }

    /// Keep only the fields whose key is in `keys` (tests).
    pub fn keep_fields(&mut self, keys: &[&str]) {
        let kept: Vec<script::native::StatusField> = self
            .status
            .fields
            .iter()
            .filter(|field| keys.contains(&field.key))
            .cloned()
            .collect();
        self.status.fields = std::sync::Arc::from(kept);
    }

    /// This status as the panes read it (tests).
    pub fn view(&self) -> StatusView<'_> {
        StatusView::from_script(&self.status)
    }

    /// Attach this status to a slot detail (tests).
    pub fn attach_to(&self, detail: SlotDetail) -> SlotDetail {
        detail.with_native_status(Some(std::sync::Arc::new(self.status.clone())))
    }
}

/// A native card's published status as owned frontend values: the
/// point-in-time snapshot the live tests hold across polls instead of the
/// native status value. Tests never name the script crate.
pub struct NativeSnapshot {
    card: CompiledCardId,
    active_settings: u64,
    pending_settings: Option<u64>,
    fields: Vec<(String, String)>,
}

impl NativeSnapshot {
    /// The current published status of `name`'s run, if any (tests).
    pub fn capture<Io>(core: &OperatorSession<Io>, name: &str) -> Option<Self> {
        let status = core.play()?.script_native_status(name)?;
        Some(Self {
            card: CompiledCardId::from_script(status.card),
            active_settings: status.active_settings,
            pending_settings: status.pending_settings,
            fields: status
                .fields
                .iter()
                .filter_map(|field| match &field.value {
                    script::native::StatusValue::Text(text) => {
                        Some((field.key.to_string(), text.to_string()))
                    }
                    _ => None,
                })
                .collect(),
        })
    }

    /// The compiled card that published it.
    pub fn card(&self) -> CompiledCardId {
        self.card
    }

    /// The settings revision the run applies.
    pub fn active_settings(&self) -> u64 {
        self.active_settings
    }

    /// A settings revision the run has not applied yet.
    pub fn pending_settings(&self) -> Option<u64> {
        self.pending_settings
    }

    /// One text status field by key.
    pub fn text_field(&self, key: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(name, _)| name.as_str() == key)
            .map(|(_, value)| value.as_str())
    }
}

/// `profile`'s saved per-card settings bag `key` from the live session
/// (tests). Reads the session vault inside frontend-core and returns owned
/// values, so panel tests never hold vault values.
pub fn session_script_bag<Io>(
    core: &OperatorSession<Io>,
    profile: &str,
    key: &str,
) -> Option<Map<String, Value>> {
    core.vault()?
        .get(profile)?
        .settings
        .script_settings
        .get(key)
        .cloned()
}

/// The stored file identity of `path` (tests).
pub fn file_identity(path: &Path) -> String {
    script::file_identity(path)
}

impl VaultFixture {
    /// `username`'s saved per-card settings bag `key` (tests).
    pub fn profile_bag(&self, username: &str, key: &str) -> Option<Map<String, Value>> {
        self.vault
            .get(username)
            .and_then(|profile| profile.settings.script_settings.get(key).cloned())
    }
}
