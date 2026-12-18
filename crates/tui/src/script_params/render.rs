//! Params-pane paint, first half: the popup frame and the logical row
//! list (group headers, cursor marks, option pickers and the detail they
//! record for the footer). Kept apart from the footer paint in [`super`].

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::widgets::{Block, Borders, Clear, Widget};

use frontend_core::scripts::{
    array_editor_enabled, format_setting_value, OptionsSource, ParamType, ParameterOptions,
    SettingView, INHERITED_WALK_PERMISSION, WALK_PERMISSION_GROUP, WALK_PERMISSION_HINT,
};

use super::ParamsPane;

#[derive(Default)]
pub(super) struct RenderDetail<'a> {
    pub(super) unavailable_current: Option<String>,
    pub(super) site_reason_detail: bool,
    pub(super) quest_detail: Option<(ParameterOptions, &'a serde_json::Value)>,
}

#[derive(Default)]
pub(super) struct RenderedLines<'a> {
    pub(super) lines: Vec<String>,
    pub(super) cursor_line: usize,
    pub(super) cursor_end_line: usize,
    pub(super) detail: RenderDetail<'a>,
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
        let mut out = RenderedLines {
            cursor_end_line: 1,
            ..Default::default()
        };
        if let Some(badge) = self.state.restart_badge.as_deref() {
            out.lines.push(badge.to_owned());
        }
        if self.state.editing && (self.state.multi_select || self.state.choice_single) {
            self.collect_choice_lines(self.bag, &rows, &mut out);
        } else {
            self.collect_row_lines(self.bag, &rows, &mut out);
        }
        let (hint, reserve) = self.hint_reserve(inner, &out);
        Self::scroll_to_cursor(&mut *self.state, &out, inner, reserve);
        self.draw_rows(buf, &out, inner, reserve);
        self.draw_footer(buf, &out, inner, hint, reserve);
    }
}

impl<'a> ParamsPane<'a> {
    fn collect_choice_lines<'b>(
        &self,
        bag: &'b serde_json::Map<String, serde_json::Value>,
        rows: &[SettingView<'_>],
        out: &mut RenderedLines<'b>,
    ) {
        let Some(def) = rows.get(self.state.cursor).copied() else {
            return;
        };
        match self.resolved_options(def) {
            Ok(opts) => self.collect_choice_ok(bag, def, opts, out),
            Err(error) => self.collect_choice_err(def, error, out),
        }
    }

    fn collect_choice_ok<'b>(
        &self,
        bag: &'b serde_json::Map<String, serde_json::Value>,
        def: SettingView<'_>,
        opts: ParameterOptions,
        out: &mut RenderedLines<'b>,
    ) {
        let mut stored_quest = None;
        if def.options_source() == Some(OptionsSource::GatherSites) && opts.preserved() > 0 {
            out.detail.unavailable_current = Some(display_value(self.bag, def, &opts));
            out.detail.site_reason_detail = true;
        } else if let Some(stored) = stored_quest_reason(bag, def, &opts) {
            out.detail.unavailable_current = None;
            out.detail.site_reason_detail = false;
            stored_quest = Some(stored);
        }
        out.lines.push(format!("{} choices", def.display_label()));
        self.push_search_line(out);
        let indices = self.choice_indices(&opts);
        let start = out.lines.len();
        if indices.is_empty() {
            out.cursor_line = start;
            out.lines.push("no matching options".to_owned());
        } else {
            out.cursor_line = start
                + self
                    .state
                    .choice_cursor
                    .min(indices.len().saturating_sub(1));
            self.push_option_rows(def, &opts, &indices, out);
        }
        if let Some(stored) = stored_quest {
            out.detail.quest_detail = Some((opts, stored));
        }
        out.cursor_end_line = out.cursor_line + 1;
    }

    fn collect_choice_err(
        &self,
        def: SettingView<'_>,
        error: api::selected::FactError,
        out: &mut RenderedLines<'_>,
    ) {
        let label = def.display_label();
        out.lines.push(format!("{label} choices"));
        self.push_search_line(out);
        let current = self
            .bag
            .get(def.id())
            .map(format_setting_value)
            .unwrap_or_else(|| def.default().unwrap_or("—").to_owned());
        out.lines.push(format!("{label}: {current}"));
        out.cursor_line = out.lines.len();
        out.lines
            .push(format!("{label}: options unavailable: {error:?}"));
        out.cursor_end_line = out.lines.len();
    }

    fn push_search_line(&self, out: &mut RenderedLines<'_>) {
        if !self.state.choice_searchable {
            return;
        }
        let query = if self.state.choice_search.is_empty() {
            "type to filter"
        } else {
            &self.state.choice_search
        };
        out.lines.push(format!("search: {query}"));
    }

    fn push_option_rows(
        &self,
        def: SettingView<'_>,
        opts: &ParameterOptions,
        indices: &[usize],
        out: &mut RenderedLines<'_>,
    ) {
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
        for (row, index) in indices.iter().enumerate() {
            let Some(opt) = values.get(*index) else {
                continue;
            };
            let mark = if row == self.state.choice_cursor {
                "> "
            } else {
                "  "
            };
            let status = self.option_status(opts, stored, opt, *index);
            out.lines
                .push(format!("{mark}{status} {}", opts.label_for(opt)));
        }
    }

    fn option_status(
        &self,
        opts: &ParameterOptions,
        stored: &str,
        opt: &str,
        index: usize,
    ) -> &'static str {
        if self.state.choice_single {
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
        }
    }

    fn collect_row_lines<'b>(
        &self,
        bag: &'b serde_json::Map<String, serde_json::Value>,
        rows: &[SettingView<'_>],
        out: &mut RenderedLines<'b>,
    ) {
        let mut last_group: Option<&str> = None;
        for (i, def) in rows.iter().copied().enumerate() {
            let group =
                def.parameter_group(self.state.walk_permissions.permission_enabled(def.id()));
            if group != last_group {
                last_group = group;
                push_group_header(group, out);
            }
            if i == self.state.cursor {
                out.cursor_line = out.lines.len();
            }
            let label = def.display_label();
            let mark = if i == self.state.cursor { "> " } else { "  " };
            let (value, option_error) = self.row_value(def, i, bag, out);
            out.lines
                .push(format!("{mark}{label}{}: {value}", number_range(def)));
            self.push_row_errors(i, def, label, option_error, out);
        }
    }

    fn row_value<'b>(
        &self,
        def: SettingView<'_>,
        i: usize,
        bag: &'b serde_json::Map<String, serde_json::Value>,
        out: &mut RenderedLines<'b>,
    ) -> (String, Option<String>) {
        if self.state.editing && i == self.state.cursor {
            return (format!("{}_", self.state.scratch), None);
        }
        if let Some(global) = self.state.walk_permissions.permission_enabled(def.id()) {
            return (self.permission_value(def, global), None);
        }
        match self.resolved_options(def) {
            Ok(options) => self.option_value(def, i, bag, options, out),
            Err(error) => {
                let value = self
                    .bag
                    .get(def.id())
                    .map(format_setting_value)
                    .unwrap_or_else(|| def.default().unwrap_or("—").to_owned());
                (value, Some(format!("Options unavailable: {error:?}")))
            }
        }
    }

    fn permission_value(&self, def: SettingView<'_>, global: bool) -> String {
        if global {
            return INHERITED_WALK_PERMISSION.into();
        }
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

    fn option_value<'b>(
        &self,
        def: SettingView<'_>,
        i: usize,
        bag: &'b serde_json::Map<String, serde_json::Value>,
        options: ParameterOptions,
        out: &mut RenderedLines<'b>,
    ) -> (String, Option<String>) {
        if def.options_source().is_some()
            && options.is_empty()
            && !array_editor_enabled(def, self.bag, &options)
        {
            let text = self.empty_options_text(def, i, &options, out);
            return (text, None);
        }
        let current = display_value(self.bag, def, &options);
        self.track_option_detail(def, i, bag, options, out);
        (current, None)
    }

    fn empty_options_text(
        &self,
        def: SettingView<'_>,
        i: usize,
        options: &ParameterOptions,
        out: &mut RenderedLines<'_>,
    ) -> String {
        if def.options_source() == Some(OptionsSource::Loadouts) {
            let stored = self
                .bag
                .get(def.id())
                .and_then(serde_json::Value::as_str)
                .or(def.default())
                .unwrap_or("");
            return def.no_loadouts_text(stored);
        }
        if options.preserved() == 0 {
            return "options unavailable".to_string();
        }
        let current = display_value(self.bag, def, options);
        if i == self.state.cursor {
            out.detail.unavailable_current = Some(current);
            out.detail.site_reason_detail =
                def.options_source() == Some(OptionsSource::GatherSites);
            out.detail.quest_detail = None;
            return "options unavailable".to_string();
        }
        if !self.state.editing && def.options_source() == Some(OptionsSource::GatherSites) {
            out.detail.unavailable_current = Some(current.clone());
            out.detail.site_reason_detail = true;
            out.detail.quest_detail = None;
        }
        format!("options unavailable · {current}")
    }

    fn track_option_detail<'b>(
        &self,
        def: SettingView<'_>,
        i: usize,
        bag: &'b serde_json::Map<String, serde_json::Value>,
        options: ParameterOptions,
        out: &mut RenderedLines<'b>,
    ) {
        if !self.state.editing
            && def.options_source() == Some(OptionsSource::GatherSites)
            && options.preserved() > 0
        {
            out.detail.unavailable_current = Some(display_value(self.bag, def, &options));
            out.detail.site_reason_detail = true;
            out.detail.quest_detail = None;
            return;
        }
        if self.state.editing {
            return;
        }
        let take = i == self.state.cursor
            || (out.detail.unavailable_current.is_none() && out.detail.quest_detail.is_none());
        if !take {
            return;
        }
        if let Some(stored) = stored_quest_reason(bag, def, &options) {
            out.detail.unavailable_current = None;
            out.detail.site_reason_detail = false;
            out.detail.quest_detail = Some((options, stored));
        }
    }

    fn push_row_errors(
        &self,
        i: usize,
        def: SettingView<'_>,
        label: &str,
        option_error: Option<String>,
        out: &mut RenderedLines<'_>,
    ) {
        if let Some(error) = option_error {
            out.lines.push(format!("  {label}: {error}"));
        }
        if let Some((_, error)) = self
            .state
            .save_errors
            .iter()
            .find(|(field, _)| field == def.id())
        {
            out.lines.push(format!("  {label}: {error}"));
        }
        if let Some((_, issue)) = self
            .state
            .value_issues
            .iter()
            .find(|(field, _)| field == def.id())
        {
            out.lines.push(format!("  {label}: {issue}"));
        }
        if i == self.state.cursor {
            if let Some(error) = self.state.error.as_deref() {
                out.lines.push(format!("  {label}: {error}"));
            }
            out.cursor_end_line = out.lines.len();
        }
    }
}

fn push_group_header(group: Option<&str>, out: &mut RenderedLines<'_>) {
    let Some(g) = group else {
        return;
    };
    out.lines.push(format!("— {g} —"));
    if g == WALK_PERMISSION_GROUP {
        out.lines.push(WALK_PERMISSION_HINT.to_owned());
    }
}

fn number_range(def: SettingView<'_>) -> String {
    if def.param_type() != ParamType::Number {
        return String::new();
    }
    match def.bounds() {
        (Some(min), Some(max)) => format!(" ({min}–{max})"),
        (Some(min), None) => format!(" (minimum {min})"),
        (None, Some(max)) => format!(" (maximum {max})"),
        (None, None) => String::new(),
    }
}

fn display_value(
    bag: &serde_json::Map<String, serde_json::Value>,
    def: SettingView<'_>,
    options: &ParameterOptions,
) -> String {
    let Some(value) = stored_or_default(bag, def) else {
        return "—".into();
    };
    let value = options.normalize_value(&value);
    match &value {
        serde_json::Value::String(value) => options.scalar_label(def, value).to_owned(),
        serde_json::Value::Array(values) => array_labels(options, values),
        _ => format_setting_value(&value),
    }
}

fn stored_or_default(
    bag: &serde_json::Map<String, serde_json::Value>,
    def: SettingView<'_>,
) -> Option<serde_json::Value> {
    if let Some(value) = bag.get(def.id()) {
        return Some(value.clone());
    }
    let default = def.default()?;
    Some(
        serde_json::from_str(default)
            .unwrap_or_else(|_| serde_json::Value::String(default.to_owned())),
    )
}

fn array_labels(options: &ParameterOptions, values: &[serde_json::Value]) -> String {
    let labels: Vec<&str> = values
        .iter()
        .filter_map(serde_json::Value::as_str)
        .map(|value| options.label_for(value))
        .collect();
    if labels.is_empty() {
        "—".into()
    } else {
        labels.join(", ")
    }
}

/// Wrapped detail for stored quest picks that are no longer choices (an
/// unavailable quest and its reason), so the narrow row never clips it.
fn stored_quest_reason<'a>(
    bag: &'a serde_json::Map<String, serde_json::Value>,
    def: SettingView<'_>,
    options: &ParameterOptions,
) -> Option<&'a serde_json::Value> {
    if !matches!(
        def.options_source(),
        Some(OptionsSource::ReleasedPaths | OptionsSource::ReleasedPathOrder)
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
