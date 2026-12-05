use std::sync::Arc;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use frontend_core::scripts::{Loadouts, ScriptChoice, ScriptRunState};
use frontend_core::OperatorCommand;

use crate::commands::{script_command, Command, Unavailable};
use crate::script_params::{ParamsCommit, ParamsKey, ParamsPane, ParamsState};
use crate::script_shape::{card_selection, ScriptClick, ScriptPane};

use super::types::{AppAction, Refusal, TuiApp, ZoneScroll};

impl TuiApp {
    /// Route keys to the params popup when it is open. Edits go through
    /// `commit`; Apply-to-all keys come back as actions.
    pub fn params_on_key(
        &mut self,
        commit: &mut ParamsCommit<'_>,
        loadouts: &Loadouts,
        game_data: Option<&api::game_data::SelectedGameData>,
        key: KeyEvent,
    ) -> AppAction {
        if !self.params_state.open {
            return AppAction::None;
        }
        if self.params_card().is_none() {
            self.params_state.open = false;
            return AppAction::None;
        }
        self.refresh_walk_permissions();
        let mut pane = ParamsPane {
            schema: self.params_schema.as_ref(),
            bag: &mut self.params_bag,
            commit,
            loadouts,
            game_data,
            state: &mut self.params_state,
        };
        match pane.on_key(key.code) {
            ParamsKey::Close => {
                self.params_state.open = false;
                AppAction::None
            }
            ParamsKey::SyncPrepare => AppAction::ScriptSyncPrepare,
            ParamsKey::SyncApply => AppAction::ScriptSyncApply,
            ParamsKey::SyncCancel => AppAction::ScriptSyncCancel,
            _ => AppAction::None,
        }
    }

    /// The selected card whose shared schema the params popup edits.
    pub fn params_card(&self) -> Option<ScriptChoice> {
        self.script_sel.as_ref().map(ScriptChoice::duplicate)
    }

    /// Open the params popup over `bag`, the focused profile's merged bag
    /// for the selected card.
    pub fn open_script_params(&mut self, bag: serde_json::Map<String, serde_json::Value>) {
        if self.params_card().is_none()
            || self.params_unavailable.is_some()
            || self.params_schema.as_ref().is_empty()
        {
            return;
        }
        self.params_bag = bag;
        self.params_state = ParamsState {
            open: true,
            cursor: 0,
            walk_permissions: self.walk_permissions,
            ..Default::default()
        };
    }

    /// Move the Browse selection `step` cards through the list (wrapping).
    fn move_script_sel(&mut self, step: i32) {
        let lines = {
            #[cfg(feature = "js")]
            {
                crate::script_shape::browse_lines(
                    &self.script_cards,
                    &self.script_category_order,
                    self.catalog_import_deferred,
                )
            }
            #[cfg(not(feature = "js"))]
            {
                crate::script_shape::browse_lines(&self.script_cards, &self.script_category_order)
            }
        };
        let card_indices: Vec<usize> = lines
            .into_iter()
            .filter_map(|line| match line {
                crate::script_shape::BrowseLine::Card(index)
                    if self.script_cards[index].filter_match =>
                {
                    Some(index)
                }
                _ => None,
            })
            .collect();
        if card_indices.is_empty() {
            return;
        }
        let mut pos = 0;
        if let Some(sel) = self.script_sel.as_ref() {
            let card_idx = self
                .script_cards
                .iter()
                .position(|card| card_selection(card).as_ref() == Some(sel));
            if let Some(card_idx) = card_idx {
                pos = card_indices
                    .iter()
                    .position(|&i| i == card_idx)
                    .unwrap_or(0);
            }
        }
        let next = (pos as i32 + step).rem_euclid(card_indices.len() as i32) as usize;
        let card = &self.script_cards[card_indices[next]];
        self.script_sel = card_selection(card);
        self.browse_changed = true;
    }

    /// Whether the script popup is open.
    pub(crate) fn script_popup_open(&self) -> bool {
        #[cfg(feature = "js")]
        {
            self.script_load_open
                || self.rs2b0t_catalog_open
                || self.script_browse_open
                || self.script_failures_open
        }
        #[cfg(all(feature = "luau", not(feature = "js")))]
        {
            self.script_load_open || self.script_browse_open
        }
        #[cfg(not(any(feature = "js", feature = "luau")))]
        {
            self.script_browse_open
        }
    }

    /// Keys while a Script popup is open; every other key is ignored.
    pub(crate) fn script_popup_key(&mut self, key: KeyEvent) -> Option<AppAction> {
        #[cfg(any(feature = "js", feature = "luau"))]
        if self.script_load_open {
            return Some(self.load_on_key(key));
        }
        #[cfg(feature = "js")]
        {
            if self.rs2b0t_catalog_open {
                return Some(self.catalog_on_key(key));
            }
            if self.script_failures_open {
                return Some(self.failures_on_key(key));
            }
        }
        if !self.script_browse_open {
            return None;
        }
        let text = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER);
        if self.browse_filter_editing {
            self.browse_filter_key(key, text);
        } else {
            self.browse_nav_key(key, text);
        }
        Some(AppAction::None)
    }

    fn browse_filter_key(&mut self, key: KeyEvent, text: bool) {
        match key.code {
            KeyCode::Esc => {
                self.browse_filter.clear();
                self.browse_filter_editing = false;
            }
            KeyCode::Enter => self.browse_filter_editing = false,
            KeyCode::Backspace => {
                self.browse_filter.pop();
            }
            KeyCode::Char(ch) if text && !ch.is_control() => self.browse_filter.push(ch),
            _ => {}
        }
    }

    fn browse_nav_key(&mut self, key: KeyEvent, text: bool) {
        match key.code {
            KeyCode::Up => self.move_script_sel(-1),
            KeyCode::Char('k') if text => self.move_script_sel(-1),
            KeyCode::Down => self.move_script_sel(1),
            KeyCode::Char('j') if text => self.move_script_sel(1),
            KeyCode::Char('/') if text => self.browse_filter_editing = true,
            KeyCode::Enter | KeyCode::Esc => self.script_browse_open = false,
            _ => {}
        }
    }

    /// Handle clicks while a Script popup is open.
    pub(crate) fn script_popup_click(&mut self, col: u16, row: u16) -> AppAction {
        if crate::layout::contains(self.script_area, col, row) {
            return self.script_click(col, row);
        }
        #[cfg(feature = "js")]
        if self.rs2b0t_catalog_open {
            return AppAction::None;
        }
        #[cfg(any(feature = "js", feature = "luau"))]
        {
            self.script_load_open = false;
        }
        #[cfg(feature = "js")]
        {
            self.script_failures_open = false;
        }
        self.script_browse_open = false;
        AppAction::None
    }

    /// Move the open script picker on wheel input.
    pub(crate) fn script_popup_scroll(&mut self, delta: isize) {
        #[cfg(any(feature = "js", feature = "luau"))]
        if self.script_load_open {
            let last = self.load_entries().len();
            self.script_load_sel = self.script_load_sel.saturating_add_signed(delta).min(last);
            return;
        }
        #[cfg(feature = "js")]
        if self.rs2b0t_catalog_open {
            let last = self.catalog_entries().len().saturating_sub(1);
            self.catalog_sel = self.catalog_sel.saturating_add_signed(delta).min(last);
        } else if self.script_failures_open {
            self.step_failure(delta);
        } else if self.script_browse_open {
            self.move_script_sel(delta as i32);
        }
        #[cfg(all(feature = "luau", not(feature = "js")))]
        if self.script_browse_open {
            self.move_script_sel(delta as i32);
        }
        #[cfg(not(any(feature = "js", feature = "luau")))]
        if self.script_browse_open {
            self.move_script_sel(delta as i32);
        }
    }

    /// Build the shared script-pane view, including the selected zone scope.
    pub(crate) fn script_pane(&self) -> ScriptPane<'_> {
        let pane = ScriptPane::new(
            self.script_state,
            self.script_sel.as_ref(),
            &self.script_cards,
            &self.script_category_order,
            self.script_browse_open,
            !self.params_schema.as_ref().is_empty(),
        );
        #[cfg(any(feature = "js", feature = "luau"))]
        let pane = pane.with_load_open(self.script_load_open);
        #[cfg(feature = "js")]
        let pane = pane.with_js_controls(
            self.catalog_import_deferred,
            self.script_load_open,
            self.reload_confirm,
        );
        #[cfg(feature = "js")]
        let pane = pane.with_load_failures(self.script_failures.len());
        let view = self.quester_start_zones.as_deref().map(|view| match view {
            Ok(zones) => Ok(zones),
            Err(reason) => Err(reason.as_str()),
        });
        pane.with_start_zone_view(view, self.quester_start_zone_scroll)
            .with_browse_filter(&self.browse_filter, self.browse_filter_editing)
    }

    pub(crate) fn set_quester_start_zone_view(
        &mut self,
        view: Option<Arc<Result<frontend_core::scripts::QuesterStartZones, String>>>,
    ) {
        self.quester_start_zones = view;
    }

    pub(crate) fn scroll_quester_start_zones(&mut self, request: ZoneScroll) -> bool {
        let selected_quester = self.script_sel.as_ref().and_then(ScriptChoice::compiled_id)
            == Some(frontend_core::scripts::CompiledCardId::QUESTER);
        #[cfg(any(feature = "js", feature = "luau"))]
        let load_open = self.script_load_open;
        #[cfg(not(any(feature = "js", feature = "luau")))]
        let load_open = false;
        if !selected_quester
            || !matches!(
                self.script_state,
                ScriptRunState::Idle | ScriptRunState::Error
            )
            || self.script_browse_open
            || load_open
            || self.quester_start_zones.is_none()
        {
            return false;
        }
        let (max, page_step) = self.script_pane().vertical_scroll_limits(self.script_area);
        if max == 0 {
            return false;
        }
        let delta = match request {
            ZoneScroll::Rows(delta) => delta,
            ZoneScroll::Page(direction) => direction.saturating_mul(i32::from(page_step)),
        };
        self.quester_start_zone_scroll = i32::from(self.quester_start_zone_scroll)
            .saturating_add(delta)
            .clamp(0, i32::from(max)) as u16;
        true
    }

    /// The script pane's clicks: a button runs its command, picker rows store
    /// the selection.
    pub(crate) fn script_click(&mut self, col: u16, row: u16) -> AppAction {
        #[cfg(any(feature = "js", feature = "luau"))]
        if self.script_load_open {
            return self.load_click(col, row);
        }
        #[cfg(feature = "js")]
        {
            if self.rs2b0t_catalog_open {
                return self.catalog_click(col, row);
            }
            if self.script_failures_open {
                return self.failures_click(col, row);
            }
        }
        self.script_pane_click(col, row)
    }

    fn script_pane_click(&mut self, col: u16, row: u16) -> AppAction {
        let pane = self.script_pane();
        match pane.on_click(self.script_area, col, row) {
            ScriptClick::Button(label) => {
                script_command(label).map_or(AppAction::None, |command| self.run_command(command))
            }
            ScriptClick::Params => self.run_command(Command::ScriptParams),
            #[cfg(feature = "js")]
            ScriptClick::Failures => self.run_command(Command::ScriptFailures),
            #[cfg(not(feature = "js"))]
            ScriptClick::Failures => AppAction::None,
            ScriptClick::Reason => self.run_command(Command::ShowReason),
            #[cfg(feature = "js")]
            ScriptClick::ImportCatalog => self.run_command(Command::ImportCatalog),
            ScriptClick::Pick(idx) => {
                self.pick_script_card(idx);
                AppAction::None
            }
            ScriptClick::None => AppAction::None,
        }
    }

    fn pick_script_card(&mut self, idx: usize) {
        if let Some(card) = self.script_cards.get(idx) {
            self.script_sel = card_selection(card);
            self.browse_changed = true;
            self.script_browse_open = false;
        }
    }

    /// One script command after the router checked it is available.
    pub(crate) fn script_run(&mut self, command: Command) -> AppAction {
        match command {
            Command::ScriptBrowse => self.script_browse_command(),
            Command::ScriptStart => self.script_start_command(),
            Command::ScriptPause => AppAction::ScriptPause,
            Command::ScriptStop => AppAction::ScriptStop,
            Command::ScriptParams => AppAction::ScriptParams,
            other => self.script_run_extra(other),
        }
    }

    fn script_browse_command(&mut self) -> AppAction {
        let opening = !self.script_browse_open;
        self.script_browse_open = opening;
        if opening {
            AppAction::ScriptBrowse
        } else {
            AppAction::None
        }
    }

    fn script_start_command(&mut self) -> AppAction {
        let quester_selected = self.script_sel.as_ref().and_then(ScriptChoice::compiled_id)
            == Some(frontend_core::scripts::CompiledCardId::QUESTER);
        if quester_selected && self.script_browse_open {
            self.script_browse_open = false;
            AppAction::None
        } else {
            match self.script_sel.as_ref().map(ScriptChoice::duplicate) {
                Some(sel) => AppAction::ScriptStart(sel),
                None => AppAction::Refused(Refusal {
                    command: Some(OperatorCommand::StartScript),
                    bot: self.focused_name(),
                    reason: "script: browse to pick one first".into(),
                    need: Unavailable::NoScriptPicked.need(),
                }),
            }
        }
    }

    fn script_run_extra(&mut self, command: Command) -> AppAction {
        match command {
            #[cfg(any(feature = "js", feature = "luau"))]
            Command::ScriptLoad => {
                let last = self.script_load_last_dir.clone();
                self.open_script_load_browser(last.as_deref());
                AppAction::None
            }
            #[cfg(feature = "js")]
            Command::ScriptFailures => {
                self.script_browse_open = false;
                self.script_failures_open = true;
                self.failure_sel = 0;
                self.failure_scroll = 0;
                AppAction::None
            }
            #[cfg(feature = "js")]
            Command::ScriptReload => AppAction::ScriptReload,
            #[cfg(feature = "js")]
            Command::ScriptReloadCancel => AppAction::ScriptReloadCancel,
            #[cfg(feature = "js")]
            Command::ImportCatalog => AppAction::ScriptImportCatalog,
            _ => AppAction::None,
        }
    }
}
