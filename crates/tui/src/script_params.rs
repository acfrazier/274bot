//! Script parameter editors for the TUI script pane (schema-driven). The
//! key routing lives in [`keys`], the row activation in [`activate`], and
//! the paint splits into [`render`] (the row list) and [`paint`] (the
//! footer and scroll window).

mod activate;
mod keys;
mod paint;
mod render;

use ratatui::layout::Rect;

use frontend_core::scripts::{Loadouts, SchemaRef, SettingView};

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

    fn clamp_cursor(&mut self) {
        let n = self.schema.iter().filter(|d| d.visible(self.bag)).count();
        if n == 0 {
            self.state.cursor = 0;
        } else if self.state.cursor >= n {
            self.state.cursor = n - 1;
        }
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
}

fn current_string_list(value: Option<&serde_json::Value>) -> Vec<String> {
    let Some(items) = value.and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|x| x.as_str())
        .map(str::to_string)
        .collect()
}
