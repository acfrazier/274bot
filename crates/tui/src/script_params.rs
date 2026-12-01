//! Script parameter editors for the TUI script pane (schema-driven).

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Widget};

use frontend_core::scripts::{format_setting_value, Loadouts, SchemaRef, SettingView};

/// Mutable params-pane state: form open, cursor, and in-progress edit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParamsState {
    pub open: bool,
    /// Latest durable permission view for inherited setting rows.
    pub walk_permissions: frontend_core::WalkGlobalsView,
    pub cursor: usize,
    pub scroll: usize,
    pub editing: bool,
    pub multi_select: bool,
    pub choice_single: bool,
    pub scratch: String,
    pub choice_cursor: usize,
    pub choice_selected: Vec<String>,
    pub choice_search: String,
    pub choice_searchable: bool,
    pub error: Option<String>,
    /// Kept save errors, keyed by the field that submitted the write.
    pub save_errors: Vec<(String, String)>,
    /// The shared saved-value rules' keyed errors for the effective value of
    /// a field (`field`, `error`), refreshed with the bag: a saved value is
    /// reported, never clipped or replaced.
    pub value_issues: Vec<(String, String)>,
    /// A single-choice picker was opened over a stored value that is none of
    /// its choices (a blank `loadout`): Enter before any move keeps the
    /// stored value instead of picking the first row.
    pub choice_untouched: bool,
    /// Apply-to-all confirmation line (scope and the y/n keys) while one
    /// is prepared.
    pub sync_prompt: Option<String>,
    /// The last Apply-to-all result, shown until the next key.
    pub report: Option<String>,
    /// The selected profile's current card has saved settings awaiting a restart.
    pub restart_badge: Option<String>,
}

/// Outcome of a params key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamsKey {
    Toggle,
    Saved,
    Edit,
    Cancel,
    Up,
    Down,
    Close,
    /// `a`: prepare Apply to all (copy these parameters to same-card
    /// members).
    SyncPrepare,
    /// `y`/Enter on the Apply-to-all confirmation.
    SyncApply,
    /// `n`/Esc on the Apply-to-all confirmation.
    SyncCancel,
    None,
}

/// Where a parameter edit goes: the focused profile's bag through the
/// shared script coordinator. `Err` keeps the old value and shows it.
pub type ParamsCommit<'a> =
    dyn FnMut(&str, serde_json::Value, Option<serde_json::Value>) -> Result<(), String> + 'a;

/// The script params popup over a card's settings schema. `bag` is the
/// view of the focused profile's merged bag; edits go through `commit`.
pub struct ParamsPane<'a> {
    pub schema: SchemaRef<'a>,
    pub bag: &'a mut serde_json::Map<String, serde_json::Value>,
    pub commit: &'a mut ParamsCommit<'a>,
    pub loadouts: &'a Loadouts,
    pub game_data: Option<&'a api::game_data::SelectedGameData>,
    pub state: &'a mut ParamsState,
}

impl<'a> ParamsPane<'a> {
    pub fn visible_rows(&self) -> Vec<SettingView<'a>> {
        self.schema.iter().filter(|d| d.visible(self.bag)).collect()
    }

    fn resolved_options(
        &self,
        def: SettingView<'_>,
    ) -> Result<frontend_core::scripts::ParameterOptions, api::selected::FactError> {
        frontend_core::scripts::resolve_parameter_options(
            def,
            self.bag,
            self.loadouts,
            self.game_data,
        )
    }

    fn array_editor_enabled(
        &self,
        def: SettingView<'_>,
        options: &frontend_core::scripts::ParameterOptions,
    ) -> bool {
        def.ty() == "string[]"
            && options.can_edit_array(
                self.bag
                    .get(def.id())
                    .and_then(serde_json::Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(serde_json::Value::as_str),
            )
    }

    /// Centered overlay; leaves the surrounding map/status cells alone.
    pub fn popup_rect(area: Rect) -> Rect {
        let w = area.width.saturating_sub(2).clamp(24, 72).min(area.width);
        let h = area.height.saturating_sub(2).clamp(8, 22).min(area.height);
        Rect {
            x: area.x + area.width.saturating_sub(w) / 2,
            y: area.y + area.height.saturating_sub(h) / 2,
            width: w,
            height: h,
        }
    }

    pub fn on_key(&mut self, code: crossterm::event::KeyCode) -> ParamsKey {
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
            return match code {
                crossterm::event::KeyCode::Enter | crossterm::event::KeyCode::Char('y') => {
                    ParamsKey::SyncApply
                }
                crossterm::event::KeyCode::Esc | crossterm::event::KeyCode::Char('n') => {
                    self.state.sync_prompt = None;
                    ParamsKey::SyncCancel
                }
                _ => ParamsKey::None,
            };
        }
        match code {
            crossterm::event::KeyCode::Esc => ParamsKey::Close,
            crossterm::event::KeyCode::Char('a') => ParamsKey::SyncPrepare,
            crossterm::event::KeyCode::Up | crossterm::event::KeyCode::Char('k') => {
                if self.state.cursor > 0 {
                    self.state.cursor -= 1;
                }
                ParamsKey::Up
            }
            crossterm::event::KeyCode::Down | crossterm::event::KeyCode::Char('j') => {
                if self.state.cursor + 1 < rows.len() {
                    self.state.cursor += 1;
                }
                ParamsKey::Down
            }
            crossterm::event::KeyCode::PageUp => {
                self.state.cursor = self.state.cursor.saturating_sub(8);
                ParamsKey::Up
            }
            crossterm::event::KeyCode::PageDown => {
                self.state.cursor = (self.state.cursor + 8).min(rows.len().saturating_sub(1));
                ParamsKey::Down
            }
            crossterm::event::KeyCode::Enter => self.activate(&rows, true),
            crossterm::event::KeyCode::Char(' ') => self.activate(&rows, false),
            _ => ParamsKey::None,
        }
    }

    fn clamp_cursor(&mut self) {
        let n = self.schema.iter().filter(|d| d.visible(self.bag)).count();
        if n == 0 {
            self.state.cursor = 0;
        } else if self.state.cursor >= n {
            self.state.cursor = n - 1;
        }
    }

    fn on_edit_key(
        &mut self,
        code: crossterm::event::KeyCode,
        rows: &[SettingView<'_>],
    ) -> ParamsKey {
        if self.state.multi_select || self.state.choice_single {
            return self.on_choice_key(code, rows);
        }
        match code {
            crossterm::event::KeyCode::Esc => {
                self.cancel_edit();
                ParamsKey::Cancel
            }
            crossterm::event::KeyCode::Enter
            | crossterm::event::KeyCode::Tab
            | crossterm::event::KeyCode::BackTab => self.commit_text(rows),
            crossterm::event::KeyCode::Backspace => {
                self.state.scratch.pop();
                self.refresh_text_error(rows);
                ParamsKey::None
            }
            crossterm::event::KeyCode::Char(c) => {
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

    fn on_choice_key(
        &mut self,
        code: crossterm::event::KeyCode,
        rows: &[SettingView<'_>],
    ) -> ParamsKey {
        let Some(def) = rows.get(self.state.cursor).copied() else {
            return ParamsKey::None;
        };
        if code == crossterm::event::KeyCode::Esc {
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
        if opts.is_empty() && !self.array_editor_enabled(def, &opts) {
            self.cancel_edit();
            return ParamsKey::Cancel;
        }
        let searchable = self.state.choice_searchable;
        if code != crossterm::event::KeyCode::Enter {
            self.state.choice_untouched = false;
        }
        match code {
            crossterm::event::KeyCode::Enter
                if self.state.choice_single && self.state.choice_untouched =>
            {
                // Nothing was picked over a blank stored value (the default
                // `loadout` sentinel): keep it rather than pick the first row.
                self.cancel_edit();
                ParamsKey::Cancel
            }
            crossterm::event::KeyCode::Enter if self.state.choice_single => {
                self.commit_single_choice(def, &opts)
            }
            crossterm::event::KeyCode::Enter => self.commit_choices(def),
            crossterm::event::KeyCode::Backspace if searchable => {
                self.state.choice_search.pop();
                self.state.choice_cursor = 0;
                ParamsKey::None
            }
            crossterm::event::KeyCode::Char(ch)
                if searchable && !ch.is_control() && (self.state.choice_single || ch != ' ') =>
            {
                self.state.choice_search.push(ch);
                self.state.choice_cursor = 0;
                ParamsKey::None
            }
            crossterm::event::KeyCode::Up => {
                if self.state.choice_cursor > 0 {
                    self.state.choice_cursor -= 1;
                }
                ParamsKey::Up
            }
            crossterm::event::KeyCode::Down => {
                if self.state.choice_cursor + 1 < self.choice_indices(&opts).len() {
                    self.state.choice_cursor += 1;
                }
                ParamsKey::Down
            }
            crossterm::event::KeyCode::Char('k') => {
                if self.state.choice_cursor > 0 {
                    self.state.choice_cursor -= 1;
                }
                ParamsKey::Up
            }
            crossterm::event::KeyCode::Char('j') => {
                if self.state.choice_cursor + 1 < self.choice_indices(&opts).len() {
                    self.state.choice_cursor += 1;
                }
                ParamsKey::Down
            }
            crossterm::event::KeyCode::Char(' ') => {
                let visible = self.choice_indices(&opts);
                let Some(index) = visible.get(self.state.choice_cursor).copied() else {
                    return ParamsKey::None;
                };
                if opts.toggle_array_choice(&mut self.state.choice_selected, index) {
                    ParamsKey::Toggle
                } else {
                    ParamsKey::None
                }
            }
            _ => ParamsKey::None,
        }
    }

    fn choice_indices(&self, options: &frontend_core::scripts::ParameterOptions) -> Vec<usize> {
        let values = if self.state.choice_single {
            options.selectable()
        } else {
            options.values()
        };
        values
            .iter()
            .enumerate()
            .filter_map(|(index, _)| {
                options
                    .matches_query(index, &self.state.choice_search)
                    .then_some(index)
            })
            .collect()
    }

    fn activate(&mut self, rows: &[SettingView<'_>], enter: bool) -> ParamsKey {
        let Some(def) = rows.get(self.state.cursor).copied() else {
            return ParamsKey::None;
        };
        if def.ty() == "boolean" {
            if self.state.walk_permissions.permission_enabled(def.id()) == Some(true) {
                return ParamsKey::None;
            }
            let cur = self
                .bag
                .get(def.id())
                .and_then(|v| v.as_bool())
                .unwrap_or_else(|| def.default() == Some("true"));
            return if self.persist(def.id(), serde_json::json!(!cur)) {
                ParamsKey::Toggle
            } else {
                ParamsKey::None
            };
        }
        let opts = match self.resolved_options(def) {
            Ok(options) => options,
            Err(error) => {
                self.state.error = Some(format!("Options unavailable: {error:?}"));
                return ParamsKey::None;
            }
        };
        let array_editable = self.array_editor_enabled(def, &opts);
        if def.options_from().is_some() && opts.is_empty() && !array_editable {
            return ParamsKey::None;
        }
        if def.ty() == "string" && !opts.is_empty() {
            let stored = self
                .bag
                .get(def.id())
                .and_then(|v| v.as_str())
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
            return if self.persist(def.id(), serde_json::json!(next)) {
                ParamsKey::Toggle
            } else {
                ParamsKey::None
            };
        }
        if !enter && def.ty() != "string[]" {
            return ParamsKey::None;
        }
        if def.ty() == "string[]" && array_editable {
            self.state.editing = true;
            self.state.multi_select = true;
            self.state.choice_single = false;
            self.state.choice_cursor = 0;
            self.state.choice_search.clear();
            self.state.choice_searchable = opts.values().len() > 16;
            self.state.choice_selected = current_string_list(self.bag.get(def.id()));
            self.state.scratch.clear();
            self.state.error = None;
            return ParamsKey::Edit;
        }
        if matches!(def.ty(), "number" | "string" | "tile" | "list" | "string[]") {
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
            return ParamsKey::Edit;
        }
        ParamsKey::None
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
        options: &frontend_core::scripts::ParameterOptions,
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

    fn cancel_edit(&mut self) {
        self.state.editing = false;
        self.state.multi_select = false;
        self.state.choice_single = false;
        self.state.choice_untouched = false;
        self.state.scratch.clear();
        self.state.choice_selected.clear();
        self.state.choice_cursor = 0;
        self.state.choice_search.clear();
        self.state.choice_searchable = false;
        self.state.error = None;
    }

    fn persist(&mut self, id: &str, value: serde_json::Value) -> bool {
        let current = self.bag.get(id).cloned();
        if current.as_ref() == Some(&value) {
            self.state.error = None;
            return true;
        }
        match (self.commit)(id, value.clone(), current) {
            Ok(()) => {
                self.bag.insert(id.to_string(), value);
                self.state.error = None;
                true
            }
            Err(err) => {
                self.state.error = Some(format!("Save failed: {err}"));
                false
            }
        }
    }

    fn hint(&self) -> String {
        if let Some(err) = self.state.error.as_deref() {
            return err.to_string();
        }
        if self.state.editing && (self.state.choice_single || self.state.multi_select) {
            if let Some(def) = self
                .schema
                .iter()
                .filter(|def| def.visible(self.bag))
                .nth(self.state.cursor)
            {
                if let Some((_, error)) = self
                    .state
                    .save_errors
                    .iter()
                    .find(|(field, _)| field == def.id())
                {
                    return format!("{}: {error}", def.display_label());
                }
            }
        }
        if let Some(prompt) = self.state.sync_prompt.as_deref() {
            return prompt.to_string();
        }
        if let Some(report) = self.state.report.as_deref() {
            return report.to_string();
        }
        if self.state.editing {
            if self.state.choice_single {
                if self.state.choice_searchable {
                    "type to search · enter pick · esc cancel".into()
                } else {
                    "enter pick · esc cancel".into()
                }
            } else if self.state.multi_select {
                if self.state.choice_searchable {
                    "type to search · backspace clear · space toggle · enter save · esc cancel"
                        .into()
                } else {
                    "space toggle · enter save · esc cancel".into()
                }
            } else {
                "enter save · esc cancel".into()
            }
        } else {
            "enter edit · space toggle · a apply to same-card · esc close".into()
        }
    }
}

fn current_string_list(value: Option<&serde_json::Value>) -> Vec<String> {
    value
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// Wrapped detail for stored quest picks that are no longer choices (an
/// unavailable quest and its reason), so the narrow row never clips it.
fn stored_quest_reason<'a>(
    bag: &'a serde_json::Map<String, serde_json::Value>,
    def: SettingView<'_>,
    options: &frontend_core::scripts::ParameterOptions,
) -> Option<&'a serde_json::Value> {
    if !matches!(
        def.options_from(),
        Some("released-paths" | "released-path-order")
    ) || options.preserved() == 0
    {
        return None;
    }
    let stored = bag.get(def.id())?;
    options
        .preserved_stored_labels(stored)
        .next()
        .map(|_| stored)
}

fn display_value(
    bag: &serde_json::Map<String, serde_json::Value>,
    def: SettingView<'_>,
    options: &frontend_core::scripts::ParameterOptions,
) -> String {
    let value = bag.get(def.id()).cloned().or_else(|| {
        def.default().map(|default| {
            serde_json::from_str(default)
                .unwrap_or_else(|_| serde_json::Value::String(default.to_owned()))
        })
    });
    let Some(value) = value else {
        return "—".into();
    };
    let value = options.normalize_value(&value);
    match &value {
        serde_json::Value::String(value) => options.scalar_label(def, value).to_owned(),
        serde_json::Value::Array(values) => {
            let labels = values
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(|value| options.label_for(value))
                .collect::<Vec<_>>();
            if labels.is_empty() {
                "—".into()
            } else {
                labels.join(", ")
            }
        }
        _ => format_setting_value(&value),
    }
}

impl Widget for ParamsPane<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if !self.state.open {
            return;
        }
        let rows = self.visible_rows();
        if rows.is_empty() {
            return;
        }
        self.state.cursor = self.state.cursor.min(rows.len().saturating_sub(1));
        let popup = ParamsPane::popup_rect(area);
        Clear.render(popup, buf);
        let block = Block::default().borders(Borders::ALL).title("parameters");
        let inner = block.inner(popup);
        block.render(popup, buf);
        if inner.width == 0 || inner.height == 0 {
            return;
        }

        let mut lines: Vec<String> = Vec::new();
        if let Some(badge) = self.state.restart_badge.as_deref() {
            lines.push(badge.to_owned());
        }
        let mut cursor_line = 0usize;
        let mut cursor_end_line = 1usize;
        let mut unavailable_current = None;
        let mut site_reason_detail = false;
        let mut quest_detail = None;
        if self.state.editing && (self.state.multi_select || self.state.choice_single) {
            if let Some(def) = rows.get(self.state.cursor).copied() {
                let label = def.display_label();
                match self.resolved_options(def) {
                    Ok(opts) => {
                        let mut stored_quest = None;
                        if def.options_from() == Some("gather:sites") && opts.preserved() > 0 {
                            unavailable_current = Some(display_value(self.bag, def, &opts));
                            site_reason_detail = true;
                        } else if let Some(stored) = stored_quest_reason(self.bag, def, &opts) {
                            unavailable_current = None;
                            site_reason_detail = false;
                            stored_quest = Some(stored);
                        }
                        lines.push(format!("{label} choices"));
                        if self.state.choice_searchable {
                            let query = if self.state.choice_search.is_empty() {
                                "type to filter"
                            } else {
                                &self.state.choice_search
                            };
                            lines.push(format!("search: {query}"));
                        }
                        let indices = self.choice_indices(&opts);
                        let start = lines.len();
                        if indices.is_empty() {
                            cursor_line = start;
                            lines.push("no matching options".to_owned());
                        } else {
                            cursor_line = start
                                + self
                                    .state
                                    .choice_cursor
                                    .min(indices.len().saturating_sub(1));
                            let values = if self.state.choice_single {
                                opts.selectable()
                            } else {
                                opts.values()
                            };
                            let stored = self
                                .bag
                                .get(def.id())
                                .and_then(serde_json::Value::as_str)
                                .or(def.default())
                                .unwrap_or("");
                            for (row, index) in indices.into_iter().enumerate() {
                                let Some(opt) = values.get(index) else {
                                    continue;
                                };
                                let mark = if row == self.state.choice_cursor {
                                    "> "
                                } else {
                                    "  "
                                };
                                let status = if self.state.choice_single {
                                    if opts.matches_option(stored, opt) {
                                        "(•)"
                                    } else {
                                        "( )"
                                    }
                                } else if self
                                    .state
                                    .choice_selected
                                    .iter()
                                    .any(|selected| opts.matches_option(selected, opt))
                                {
                                    "[x]"
                                } else if opts.is_selectable_index(index) {
                                    "[ ]"
                                } else {
                                    "[-]"
                                };
                                lines.push(format!("{mark}{status} {}", opts.label_for(opt)));
                            }
                        }
                        if let Some(stored) = stored_quest {
                            quest_detail = Some((opts, stored));
                        }
                        cursor_end_line = cursor_line + 1;
                    }
                    Err(error) => {
                        lines.push(format!("{label} choices"));
                        if self.state.choice_searchable {
                            let query = if self.state.choice_search.is_empty() {
                                "type to filter"
                            } else {
                                &self.state.choice_search
                            };
                            lines.push(format!("search: {query}"));
                        }
                        let current = self
                            .bag
                            .get(def.id())
                            .map(format_setting_value)
                            .unwrap_or_else(|| def.default().unwrap_or("—").to_owned());
                        lines.push(format!("{label}: {current}"));
                        cursor_line = lines.len();
                        lines.push(format!("{label}: options unavailable: {error:?}"));
                        cursor_end_line = lines.len();
                    }
                }
            }
        } else {
            let mut last_group: Option<&str> = None;
            for (i, def) in rows.iter().copied().enumerate() {
                let group = if self
                    .state
                    .walk_permissions
                    .permission_enabled(def.id())
                    .is_some()
                {
                    Some("Walk permissions")
                } else {
                    def.group()
                };
                if group != last_group {
                    last_group = group;
                    if let Some(g) = group {
                        lines.push(format!("— {g} —"));
                        if g == "Walk permissions" {
                            lines.push(
                                "Allow for this script even when the global setting is off."
                                    .to_owned(),
                            );
                        }
                    }
                }
                if i == self.state.cursor {
                    cursor_line = lines.len();
                }
                let label = def.display_label();
                let mark = if i == self.state.cursor { "> " } else { "  " };
                let mut option_error = None;
                let value = if self.state.editing && i == self.state.cursor {
                    format!("{}_", self.state.scratch)
                } else if let Some(global) =
                    self.state.walk_permissions.permission_enabled(def.id())
                {
                    if global {
                        "On (inherited globally; script cannot veto)".into()
                    } else {
                        let enabled = self
                            .bag
                            .get(def.id())
                            .and_then(|value| value.as_bool())
                            .unwrap_or_else(|| def.default() == Some("true"));
                        if enabled {
                            "On (script opt-in)".into()
                        } else {
                            "Off".into()
                        }
                    }
                } else {
                    match self.resolved_options(def) {
                        Ok(options) => {
                            if def.options_from().is_some()
                                && options.is_empty()
                                && !self.array_editor_enabled(def, &options)
                            {
                                if def.options_from() == Some("loadouts") {
                                    let stored = self
                                        .bag
                                        .get(def.id())
                                        .and_then(serde_json::Value::as_str)
                                        .or(def.default())
                                        .unwrap_or("");
                                    def.no_loadouts_text(stored)
                                } else if options.preserved() > 0 {
                                    let current = display_value(self.bag, def, &options);
                                    if i == self.state.cursor {
                                        unavailable_current = Some(current);
                                        site_reason_detail =
                                            def.options_from() == Some("gather:sites");
                                        quest_detail = None;
                                        "options unavailable".to_string()
                                    } else {
                                        if !self.state.editing
                                            && def.options_from() == Some("gather:sites")
                                        {
                                            unavailable_current = Some(current.clone());
                                            site_reason_detail = true;
                                            quest_detail = None;
                                        }
                                        format!("options unavailable · {current}")
                                    }
                                } else {
                                    "options unavailable".to_string()
                                }
                            } else {
                                let current = display_value(self.bag, def, &options);
                                if !self.state.editing
                                    && def.options_from() == Some("gather:sites")
                                    && options.preserved() > 0
                                {
                                    unavailable_current = Some(current.clone());
                                    site_reason_detail = true;
                                    quest_detail = None;
                                } else if !self.state.editing
                                    && (i == self.state.cursor
                                        || (unavailable_current.is_none()
                                            && quest_detail.is_none()))
                                {
                                    if let Some(stored) =
                                        stored_quest_reason(self.bag, def, &options)
                                    {
                                        unavailable_current = None;
                                        site_reason_detail = false;
                                        quest_detail = Some((options, stored));
                                    }
                                }
                                current
                            }
                        }
                        Err(error) => {
                            option_error = Some(format!("Options unavailable: {error:?}"));
                            self.bag
                                .get(def.id())
                                .map(format_setting_value)
                                .unwrap_or_else(|| def.default().unwrap_or("—").to_owned())
                        }
                    }
                };
                let range = if def.ty() == "number" {
                    match def.bounds() {
                        (Some(min), Some(max)) => format!(" ({min}–{max})"),
                        (Some(min), None) => format!(" (minimum {min})"),
                        (None, Some(max)) => format!(" (maximum {max})"),
                        (None, None) => String::new(),
                    }
                } else {
                    String::new()
                };
                lines.push(format!("{mark}{label}{range}: {value}"));
                if let Some(error) = option_error {
                    lines.push(format!("  {label}: {error}"));
                }
                if let Some((_, error)) = self
                    .state
                    .save_errors
                    .iter()
                    .find(|(field, _)| field == def.id())
                {
                    lines.push(format!("  {label}: {error}"));
                }
                if let Some((_, issue)) = self
                    .state
                    .value_issues
                    .iter()
                    .find(|(field, _)| field == def.id())
                {
                    lines.push(format!("  {label}: {issue}"));
                }
                if i == self.state.cursor {
                    if let Some(error) = self.state.error.as_deref() {
                        lines.push(format!("  {label}: {error}"));
                    }
                    cursor_end_line = lines.len();
                }
            }
        }

        let (hint, reserve) = if let Some(current) = unavailable_current {
            // Keep the full saved detail visible beneath the row or picker.
            let reserve = if site_reason_detail {
                inner.height.min(3)
            } else {
                inner.height.saturating_sub(5).max(1)
            };
            (Some(current), reserve)
        } else if let Some((options, stored)) = quest_detail.as_ref() {
            // Reserve space for each borrowed label in the existing wrapped renderer.
            let width = usize::from(inner.width.max(1));
            let rows = options
                .preserved_stored_labels(stored)
                .map(|label| label.chars().count().div_ceil(width).saturating_add(1))
                .fold(0usize, usize::saturating_add);
            let reserve = u16::try_from(rows)
                .unwrap_or(u16::MAX)
                .min(inner.height / 2)
                .max(1);
            (None, reserve)
        } else {
            let hint = self.hint();
            let reserve = crate::settings::wrapped_rows(&hint, usize::from(inner.width))
                .min(inner.height.saturating_sub(1));
            (Some(hint), reserve)
        };
        // Scroll physical, wrapped rows rather than clipping logical rows.
        // Keep the selected field and its validation error in the same view.
        let wrapped_height =
            |line: &String| crate::settings::wrapped_lines(line, usize::from(inner.width)).count();
        let cursor_start = lines.iter().take(cursor_line).map(wrapped_height).sum();
        let cursor_end: usize = lines.iter().take(cursor_end_line).map(wrapped_height).sum();
        let content_h = usize::from(inner.height.saturating_sub(reserve));
        if cursor_start < self.state.scroll {
            self.state.scroll = cursor_start;
        } else if cursor_end > self.state.scroll + content_h {
            self.state.scroll = cursor_end.saturating_sub(content_h).min(cursor_start);
        }
        let total_rows: usize = lines.iter().map(wrapped_height).sum();
        self.state.scroll = self
            .state
            .scroll
            .min(total_rows.saturating_sub(content_h.max(1)));
        let list = Rect {
            height: inner.height.saturating_sub(reserve),
            ..inner
        };
        for (row, text) in lines
            .iter()
            .flat_map(|line| crate::settings::wrapped_lines(line, usize::from(inner.width)))
            .skip(self.state.scroll)
            .take(content_h)
            .enumerate()
        {
            buf.set_stringn(
                list.x,
                list.y + u16::try_from(row).unwrap_or(u16::MAX),
                text,
                usize::from(list.width),
                ratatui::style::Style::default(),
            );
        }
        let hint_area = Rect {
            y: list.y + list.height,
            height: inner.height - list.height,
            ..inner
        };
        if let Some(hint) = hint {
            crate::settings::draw_wrapped(
                buf,
                hint_area,
                hint_area.y,
                hint_area.bottom(),
                &hint,
                ratatui::style::Style::default(),
            );
        } else if let Some((options, stored)) = quest_detail.as_ref() {
            let mut y = hint_area.y;
            let bottom = hint_area.y.saturating_add(hint_area.height);
            let width = usize::from(hint_area.width.max(1));
            for label in options.preserved_stored_labels(stored) {
                let remaining = bottom.saturating_sub(y);
                if remaining == 0 {
                    break;
                }
                let rows = label.chars().count().div_ceil(width).saturating_add(1);
                let height = u16::try_from(rows).unwrap_or(u16::MAX).min(remaining);
                Paragraph::new(label)
                    .wrap(ratatui::widgets::Wrap { trim: true })
                    .render(
                        Rect {
                            y,
                            height,
                            ..hint_area
                        },
                        buf,
                    );
                y = y.saturating_add(height);
            }
        }
    }
}
