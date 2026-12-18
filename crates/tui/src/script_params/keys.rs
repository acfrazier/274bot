//! Params-pane key routing: the popup key handler, the edit-mode and
//! choice-picker key tables, and the commit paths they end in. Kept apart
//! from the activation and the paint in [`super`].

use crossterm::event::KeyCode;

use frontend_core::scripts::{array_editor_enabled, ParameterOptions, SettingView};

use super::{ParamsKey, ParamsPane};

impl<'a> ParamsPane<'a> {
    pub fn on_key(&mut self, code: KeyCode) -> ParamsKey {
        self.state.report = None;
        self.clamp_cursor();
        let rows = self.visible_rows();
        if rows.is_empty() {
            return ParamsKey::Close;
        }
        if self.state.editing {
            return self.on_edit_key(code, &rows);
        }
        if self.state.sync_prompt.is_some() {
            return self.on_sync_key(code);
        }
        self.on_navigate_key(code, &rows)
    }

    fn on_sync_key(&mut self, code: KeyCode) -> ParamsKey {
        match code {
            KeyCode::Enter | KeyCode::Char('y') => ParamsKey::SyncApply,
            KeyCode::Esc | KeyCode::Char('n') => {
                self.state.sync_prompt = None;
                ParamsKey::SyncCancel
            }
            _ => ParamsKey::None,
        }
    }

    fn on_navigate_key(&mut self, code: KeyCode, rows: &[SettingView<'_>]) -> ParamsKey {
        match code {
            KeyCode::Esc => ParamsKey::Close,
            KeyCode::Char('a') => ParamsKey::SyncPrepare,
            KeyCode::Up | KeyCode::Char('k') | KeyCode::PageUp => {
                let step = if code == KeyCode::PageUp { 8 } else { 1 };
                self.state.cursor = self.state.cursor.saturating_sub(step);
                ParamsKey::Up
            }
            KeyCode::Down | KeyCode::Char('j') | KeyCode::PageDown => {
                let step = if code == KeyCode::PageDown { 8 } else { 1 };
                self.state.cursor = (self.state.cursor + step).min(rows.len().saturating_sub(1));
                ParamsKey::Down
            }
            KeyCode::Enter | KeyCode::Char(' ') => self.activate(rows, code == KeyCode::Enter),
            _ => ParamsKey::None,
        }
    }

    fn on_edit_key(&mut self, code: KeyCode, rows: &[SettingView<'_>]) -> ParamsKey {
        if self.state.multi_select || self.state.choice_single {
            return self.on_choice_key(code, rows);
        }
        match code {
            KeyCode::Esc => {
                self.cancel_edit();
                ParamsKey::Cancel
            }
            KeyCode::Enter | KeyCode::Tab | KeyCode::BackTab => self.commit_text(rows),
            KeyCode::Backspace => {
                self.state.scratch.pop();
                self.refresh_text_error(rows);
                ParamsKey::None
            }
            KeyCode::Char(c) => {
                self.state.scratch.push(c);
                self.refresh_text_error(rows);
                ParamsKey::None
            }
            _ => ParamsKey::None,
        }
    }

    fn refresh_text_error(&mut self, rows: &[SettingView<'_>]) {
        let Some(def) = rows.get(self.state.cursor).copied() else {
            return;
        };
        let options = match self.resolved_options(def) {
            Ok(options) => options,
            Err(error) => {
                self.state.error = Some(format!("Options unavailable: {error:?}"));
                return;
            }
        };
        self.state.error = frontend_core::scripts::parse_parameter_text(
            def,
            &self.state.scratch,
            options.selectable(),
        )
        .err();
    }

    fn on_choice_key(&mut self, code: KeyCode, rows: &[SettingView<'_>]) -> ParamsKey {
        let Some(def) = rows.get(self.state.cursor).copied() else {
            return ParamsKey::None;
        };
        if code == KeyCode::Esc {
            self.cancel_edit();
            return ParamsKey::Cancel;
        }
        let opts = match self.resolved_options(def) {
            Ok(options) => options,
            Err(error) => {
                self.state.error = Some(format!("Options unavailable: {error:?}"));
                return ParamsKey::None;
            }
        };
        if opts.is_empty() && !array_editor_enabled(def, self.bag, &opts) {
            self.cancel_edit();
            return ParamsKey::Cancel;
        }
        if code != KeyCode::Enter {
            self.state.choice_untouched = false;
        }
        self.choice_action(code, def, &opts)
    }

    fn choice_action(
        &mut self,
        code: KeyCode,
        def: SettingView<'_>,
        opts: &ParameterOptions,
    ) -> ParamsKey {
        match code {
            KeyCode::Enter => self.choice_enter(def, opts),
            KeyCode::Backspace if self.state.choice_searchable => {
                self.state.choice_search.pop();
                self.state.choice_cursor = 0;
                ParamsKey::None
            }
            KeyCode::Char(ch)
                if self.state.choice_searchable
                    && !ch.is_control()
                    && (self.state.choice_single || ch != ' ') =>
            {
                self.state.choice_search.push(ch);
                self.state.choice_cursor = 0;
                ParamsKey::None
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.choice_cursor_up();
                ParamsKey::Up
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.choice_cursor_down(opts);
                ParamsKey::Down
            }
            KeyCode::Char(' ') => self.toggle_choice(opts),
            _ => ParamsKey::None,
        }
    }

    fn choice_enter(&mut self, def: SettingView<'_>, opts: &ParameterOptions) -> ParamsKey {
        if self.state.choice_single {
            if self.state.choice_untouched {
                self.cancel_edit();
                return ParamsKey::Cancel;
            }
            return self.commit_single_choice(def, opts);
        }
        self.commit_choices(def)
    }

    fn choice_cursor_up(&mut self) {
        if self.state.choice_cursor > 0 {
            self.state.choice_cursor -= 1;
        }
    }

    fn choice_cursor_down(&mut self, opts: &ParameterOptions) {
        if self.state.choice_cursor + 1 < self.choice_indices(opts).len() {
            self.state.choice_cursor += 1;
        }
    }

    fn toggle_choice(&mut self, opts: &ParameterOptions) -> ParamsKey {
        let visible = self.choice_indices(opts);
        let Some(index) = visible.get(self.state.choice_cursor).copied() else {
            return ParamsKey::None;
        };
        if opts.toggle_array_choice(&mut self.state.choice_selected, index) {
            ParamsKey::Toggle
        } else {
            ParamsKey::None
        }
    }

    fn commit_text(&mut self, rows: &[SettingView<'_>]) -> ParamsKey {
        let Some(def) = rows.get(self.state.cursor).copied() else {
            return ParamsKey::None;
        };
        let options = match self.resolved_options(def) {
            Ok(options) => options,
            Err(error) => {
                self.state.error = Some(format!("Options unavailable: {error:?}"));
                return ParamsKey::None;
            }
        };
        match frontend_core::scripts::parse_parameter_text(
            def,
            &self.state.scratch,
            options.selectable(),
        ) {
            Ok(value) => {
                if self.persist(def.id(), value) {
                    self.cancel_edit();
                    ParamsKey::Saved
                } else {
                    ParamsKey::None
                }
            }
            Err(err) => {
                self.state.error = Some(err);
                ParamsKey::None
            }
        }
    }

    fn commit_single_choice(
        &mut self,
        def: SettingView<'_>,
        options: &ParameterOptions,
    ) -> ParamsKey {
        let visible = self.choice_indices(options);
        let Some(index) = visible.get(self.state.choice_cursor).copied() else {
            return ParamsKey::None;
        };
        let Some(value) = options.selectable().get(index) else {
            return ParamsKey::None;
        };
        let value = options.value_for(value);
        if self.persist(def.id(), serde_json::json!(value)) {
            self.cancel_edit();
            ParamsKey::Saved
        } else {
            ParamsKey::None
        }
    }

    fn commit_choices(&mut self, def: SettingView<'_>) -> ParamsKey {
        let raw = serde_json::json!(self.state.choice_selected.clone());
        let value = def.coerce(&raw);
        if self.persist(def.id(), value) {
            self.cancel_edit();
            ParamsKey::Saved
        } else {
            ParamsKey::None
        }
    }
}
