use crate::operations::OperationId;
#[cfg(feature = "luau")]
use crate::scripts::is_luau_identity;
#[cfg(feature = "js")]
use crate::scripts::LoadedCard;
use crate::scripts::SettingView;
#[cfg(any(feature = "js", feature = "luau"))]
use api::identity::RequestId;
use serde_json::Value;

#[derive(Debug)]
pub(in crate::scripts) struct ParameterEdit {
    pub(super) text: String,
    pub(super) validated_text: String,
    pub(super) baseline_text: String,
    pub(super) baseline_value: Option<Value>,
    pub(super) pending: Option<(OperationId, Value, String)>,
    pub(super) operator_pending: Option<(Value, String)>,
    pub(super) error: Option<String>,
    pub(super) card_label: String,
    pub(super) field_label: String,
    pub(super) dirty: bool,
    pub(super) discard_after_pending: bool,
}

impl ParameterEdit {
    pub(super) fn new(text: &str, baseline_value: Option<Value>) -> Self {
        Self {
            text: text.to_owned(),
            validated_text: text.to_owned(),
            baseline_text: text.to_owned(),
            baseline_value,
            pending: None,
            operator_pending: None,
            error: None,
            card_label: String::new(),
            field_label: String::new(),
            dirty: false,
            discard_after_pending: false,
        }
    }

    pub(super) fn is_pending(&self) -> bool {
        self.pending.is_some() || self.operator_pending.is_some()
    }

    pub(super) fn remember_labels(&mut self, card: &str, field: &str) {
        if self.card_label.is_empty() {
            self.card_label.push_str(card);
        }
        if self.field_label.is_empty() {
            self.field_label.push_str(field);
        }
    }
}

pub(super) fn setting_labels_for_selection(
    #[cfg(feature = "js")] js: &script_js::JsLibrary,
    #[cfg(feature = "luau")] luau: &crate::scripts::luau::LuauLibrary,
    selection: &script::ScriptSel,
    field: &str,
) -> Option<(String, String)> {
    match selection {
        script::ScriptSel::Compiled(id) => compiled_setting_label(*id, field),
        #[cfg(any(feature = "js", feature = "luau"))]
        script::ScriptSel::Loaded(source, lookup) => {
            #[cfg(feature = "luau")]
            if is_luau_identity(*source, lookup) {
                let card = luau.card(lookup)?;
                let setting = card
                    .manifest()
                    .settings_schema()
                    .iter()
                    .find(|setting| setting.id == field)?;
                return Some((
                    card.display_name().to_owned(),
                    SettingView::new(setting).display_label().to_owned(),
                ));
            }
            #[cfg(feature = "js")]
            {
                let card = js.get(*source, lookup)?;
                let setting = card
                    .settings_schema
                    .iter()
                    .find(|setting| setting.id == field)?;
                Some((
                    LoadedCard::new(card).display_name().to_owned(),
                    SettingView::new(setting).display_label().to_owned(),
                ))
            }
            #[cfg(not(feature = "js"))]
            {
                None
            }
        }
        #[cfg(not(any(feature = "js", feature = "luau")))]
        script::ScriptSel::Loaded(..) => None,
    }
}

fn compiled_setting_label(id: script::CompiledId, field: &str) -> Option<(String, String)> {
    let card = script::compiled_card(id)?;
    let schema = (card.schema)();
    let setting = schema.iter().find(|setting| setting.id == field)?;
    Some((
        card.name.to_owned(),
        SettingView::new(setting).display_label().to_owned(),
    ))
}

/// Result of a committed settings edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParameterCommit {
    /// The value is already current and there is no save in flight.
    Unchanged,
    /// The same profile value is already being written.
    Pending(OperationId),
    /// One profile write was queued.
    Submitted(OperationId),
    /// The same root-wide value is already being written.
    #[cfg(any(feature = "js", feature = "luau"))]
    PendingOperator,
}

#[cfg(any(feature = "js", feature = "luau"))]
pub(in crate::scripts) struct OperatorSave {
    pub(super) receipt: host_play::local_state::OperatorScriptSettingsEdit,
    pub(super) commands: Vec<RequestId>,
}
