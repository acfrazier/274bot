//! Params-pane activation: Enter/Space on the focused row opens the
//! matching editor (boolean toggle, choice picker, array editor or text
//! field) or commits the next value. Kept apart from the key routing and
//! the paint in [`super`].

use frontend_core::scripts::{
    array_editor_enabled, format_setting_value, ParamType, ParameterOptions, SettingView,
};

use super::{current_string_list, ParamsKey, ParamsPane};

impl<'a> ParamsPane<'a> {
    pub(super) fn activate(&mut self, rows: &[SettingView<'_>], enter: bool) -> ParamsKey {
        let Some(def) = rows.get(self.state.cursor).copied() else {
            return ParamsKey::None;
        };
        if def.param_type() == ParamType::Boolean {
            return self.activate_boolean(def);
        }
        let opts = match self.resolved_options(def) {
            Ok(options) => options,
            Err(error) => {
                self.state.error = Some(format!("Options unavailable: {error:?}"));
                return ParamsKey::None;
            }
        };
        self.activate_option_row(def, &opts, enter)
    }

    fn activate_boolean(&mut self, def: SettingView<'_>) -> ParamsKey {
        if self.state.walk_permissions.permission_enabled(def.id()) == Some(true) {
            return ParamsKey::None;
        }
        let cur = self
            .bag
            .get(def.id())
            .and_then(|value| value.as_bool())
            .unwrap_or_else(|| def.default() == Some("true"));
        if self.persist(def.id(), serde_json::json!(!cur)) {
            ParamsKey::Toggle
        } else {
            ParamsKey::None
        }
    }

    fn activate_option_row(
        &mut self,
        def: SettingView<'_>,
        opts: &ParameterOptions,
        enter: bool,
    ) -> ParamsKey {
        let array_editable = array_editor_enabled(def, self.bag, opts);
        if def.options_source().is_some() && opts.is_empty() && !array_editable {
            return ParamsKey::None;
        }
        match def.param_type() {
            ParamType::String if !opts.is_empty() => self.activate_string_choice(def, opts, enter),
            ParamType::StringArray if array_editable => self.activate_array_edit(def, opts),
            ParamType::StringArray => self.activate_text_edit(def),
            ParamType::String | ParamType::Number | ParamType::Tile | ParamType::List => {
                if enter {
                    self.activate_text_edit(def)
                } else {
                    ParamsKey::None
                }
            }
            ParamType::Boolean | ParamType::Invalid(_) => ParamsKey::None,
        }
    }

    fn activate_string_choice(
        &mut self,
        def: SettingView<'_>,
        opts: &ParameterOptions,
        enter: bool,
    ) -> ParamsKey {
        let stored = self
            .bag
            .get(def.id())
            .and_then(|value| value.as_str())
            .or(def.default())
            .unwrap_or("");
        if enter {
            self.state.editing = true;
            self.state.multi_select = false;
            self.state.choice_single = true;
            self.state.choice_cursor = opts
                .selectable()
                .iter()
                .position(|option| opts.matches_option(stored, option))
                .unwrap_or(0);
            self.state.choice_untouched = stored.is_empty() && def.blank_label().is_some();
            self.state.choice_search.clear();
            self.state.choice_searchable = opts.selectable().len() > 16;
            self.state.choice_selected.clear();
            self.state.scratch.clear();
            self.state.error = None;
            return ParamsKey::Edit;
        }
        let Some(next) = opts.next_selectable(stored) else {
            return ParamsKey::None;
        };
        if self.persist(def.id(), serde_json::json!(next)) {
            ParamsKey::Toggle
        } else {
            ParamsKey::None
        }
    }

    fn activate_array_edit(&mut self, def: SettingView<'_>, opts: &ParameterOptions) -> ParamsKey {
        self.state.editing = true;
        self.state.multi_select = true;
        self.state.choice_single = false;
        self.state.choice_cursor = 0;
        self.state.choice_search.clear();
        self.state.choice_searchable = opts.values().len() > 16;
        self.state.choice_selected = current_string_list(self.bag.get(def.id()));
        self.state.scratch.clear();
        self.state.error = None;
        ParamsKey::Edit
    }

    fn activate_text_edit(&mut self, def: SettingView<'_>) -> ParamsKey {
        self.state.editing = true;
        self.state.multi_select = false;
        self.state.choice_single = false;
        self.state.scratch = self
            .bag
            .get(def.id())
            .map(format_setting_value)
            .unwrap_or_else(|| def.default().unwrap_or_default().to_owned());
        self.state.choice_selected.clear();
        self.state.error = None;
        ParamsKey::Edit
    }
}
