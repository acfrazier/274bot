use crate::app::{
    ScriptRunAction, ScriptSettingsAction, ScriptsAction, SessionAction, TerminalAction,
};
use frontend_core::command::{RunCommand, ScriptsCommand};
use std::sync::Arc;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use frontend_core::scripts::{Loadouts, ScriptChoice, ScriptRunState};
use frontend_core::OperatorCommand;

use crate::commands::{script_command, Command, Unavailable};
use crate::script_params::{ParamsCommit, ParamsKey, ParamsPane, ParamsState};
use crate::script_shape::{card_selection, BrowseLine, BrowseStop, ScriptClick, ScriptPane};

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
            return AppAction::Terminal(TerminalAction::None);
        }
        if self.params_card().is_none() {
            self.params_state.open = false;
            return AppAction::Terminal(TerminalAction::None);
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
                AppAction::Terminal(TerminalAction::None)
            }
            ParamsKey::SyncPrepare => AppAction::Scripts(ScriptsAction::Settings(
                ScriptSettingsAction::ScriptSyncPrepare,
            )),
            ParamsKey::SyncApply => AppAction::Scripts(ScriptsAction::Settings(
                ScriptSettingsAction::ScriptSyncApply,
            )),
            ParamsKey::SyncCancel => AppAction::Scripts(ScriptsAction::Settings(
                ScriptSettingsAction::ScriptSyncCancel,
            )),
            _ => AppAction::Terminal(TerminalAction::None),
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

    /// The Browse cursor stops in list order: `[Import catalog…]` while the
    /// import is deferred, then every card the filter keeps.
    pub(crate) fn browse_stops(&self) -> Vec<BrowseStop> {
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
        lines
            .into_iter()
            .filter_map(|line| match line {
                #[cfg(feature = "js")]
                BrowseLine::ImportCatalog => Some(BrowseStop::Import),
                BrowseLine::Card(index) if self.script_cards[index].filter_match => {
                    Some(BrowseStop::Card(index))
                }
                _ => None,
            })
            .collect()
    }

    /// Whether `stop` is the card the pick names.
    fn stop_is_pick(&self, stop: BrowseStop) -> bool {
        match (stop, self.script_sel.as_ref()) {
            (BrowseStop::Card(index), Some(sel)) => {
                card_selection(&self.script_cards[index]).as_ref() == Some(sel)
            }
            _ => false,
        }
    }

    /// Where the cursor starts when Browse opens: on the picked card, else
    /// on the first stop.
    pub(crate) fn browse_start_cursor(&self) -> Option<BrowseStop> {
        let stops = self.browse_stops();
        let picked = stops.iter().copied().find(|stop| self.stop_is_pick(*stop));
        picked.or_else(|| stops.first().copied())
    }

    /// The Browse cursor, or the first stop when it is on a card the
    /// filter now hides.
    pub(crate) fn browse_cursor_stop(&self) -> Option<BrowseStop> {
        let stops = self.browse_stops();
        self.browse_cursor
            .filter(|cursor| stops.contains(cursor))
            .or_else(|| stops.first().copied())
    }

    /// Move the Browse cursor `step` stops (the ends meet, so every row,
    /// `[Import catalog…]` included, is reachable with Up or Down). The pick
    /// does not change.
    fn move_browse_cursor(&mut self, step: isize) {
        let stops = self.browse_stops();
        if stops.is_empty() {
            return;
        }
        let cursor = self.browse_cursor_stop();
        let at = stops
            .iter()
            .position(|stop| Some(*stop) == cursor)
            .unwrap_or(0);
        let next = (at as isize + step).rem_euclid(stops.len() as isize) as usize;
        self.browse_cursor = Some(stops[next]);
    }

    /// Put the Browse cursor on the first or the last stop.
    fn jump_browse_cursor(&mut self, last: bool) {
        let stops = self.browse_stops();
        self.browse_cursor = if last { stops.last() } else { stops.first() }.copied();
    }

    /// Enter on the Browse cursor row: pick the card and close, or run
    /// `[Import catalog…]`.
    fn browse_run_cursor(&mut self) -> AppAction {
        match self.browse_cursor_stop() {
            Some(BrowseStop::Card(index)) => {
                self.pick_script_card(index);
                AppAction::Terminal(TerminalAction::None)
            }
            #[cfg(feature = "js")]
            Some(BrowseStop::Import) => self.run_command(Command::ImportCatalog),
            None => {
                self.script_browse_open = false;
                AppAction::Terminal(TerminalAction::None)
            }
        }
    }

    /// A click on a Browse row: the first click moves the cursor there, a
    /// click on the cursor row runs it.
    fn browse_click_stop(&mut self, stop: BrowseStop) -> AppAction {
        if self.browse_cursor_stop() == Some(stop) {
            return self.browse_run_cursor();
        }
        self.browse_cursor = Some(stop);
        AppAction::Terminal(TerminalAction::None)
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
            Some(AppAction::Terminal(TerminalAction::None))
        } else {
            Some(self.browse_nav_key(key, text))
        }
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

    /// A cursor-moving key of the open Browse; `false` for any other key.
    fn browse_move_key(&mut self, key: KeyEvent, text: bool) -> bool {
        match key.code {
            KeyCode::Up => self.move_browse_cursor(-1),
            KeyCode::Char('k') if text => self.move_browse_cursor(-1),
            KeyCode::Down => self.move_browse_cursor(1),
            KeyCode::Char('j') if text => self.move_browse_cursor(1),
            KeyCode::PageUp => self.move_browse_cursor(-5),
            KeyCode::PageDown => self.move_browse_cursor(5),
            KeyCode::Home => self.jump_browse_cursor(false),
            KeyCode::End => self.jump_browse_cursor(true),
            _ => return false,
        }
        true
    }

    fn browse_nav_key(&mut self, key: KeyEvent, text: bool) -> AppAction {
        if self.browse_move_key(key, text) {
            return AppAction::Terminal(TerminalAction::None);
        }
        match key.code {
            KeyCode::Char('/') if text => self.browse_filter_editing = true,
            KeyCode::Enter => return self.browse_run_cursor(),
            KeyCode::Esc => self.script_browse_open = false,
            _ => {}
        }
        AppAction::Terminal(TerminalAction::None)
    }

    /// Handle clicks while a Script popup is open.
    pub(crate) fn script_popup_click(&mut self, col: u16, row: u16) -> AppAction {
        if crate::layout::contains(self.script_area, col, row) {
            return self.script_click(col, row);
        }
        #[cfg(feature = "js")]
        if self.rs2b0t_catalog_open {
            return AppAction::Terminal(TerminalAction::None);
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
        AppAction::Terminal(TerminalAction::None)
    }

    /// Move the open script picker on wheel input.
    pub(crate) fn script_popup_scroll(&mut self, delta: isize) {
        #[cfg(any(feature = "js", feature = "luau"))]
        if self.script_load_open {
            let rows = Self::load_rows(&self.load_entries());
            self.load_list.step(&rows, delta, false);
            return;
        }
        #[cfg(feature = "js")]
        if self.rs2b0t_catalog_open {
            if !self.catalog_importing() {
                let rows = Self::catalog_rows(&self.catalog_entries());
                self.catalog_list.step(&rows, delta, false);
            }
            return;
        }
        #[cfg(feature = "js")]
        if self.script_failures_open {
            self.step_failure(delta);
            return;
        }
        if self.script_browse_open {
            self.move_browse_cursor(delta);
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
        )
        .with_params_available(!self.params_schema.as_ref().is_empty())
        .with_native_status(
            self.focused_detail()
                .and_then(|detail| detail.native_status()),
        )
        .with_walk_risk(self.focused_detail().and_then(|detail| detail.walk_risk()));
        #[cfg(any(feature = "js", feature = "luau"))]
        let pane = pane.with_load_open(self.script_load_open);
        #[cfg(feature = "js")]
        let pane = pane
            .with_catalog_deferred(self.catalog_import_deferred)
            .with_reload_confirm(self.reload_confirm);
        #[cfg(feature = "js")]
        let pane = pane.with_load_failures(self.script_failures.len());
        let view = self.quester_start_zones.as_deref().map(|view| match view {
            Ok(zones) => Ok(zones),
            Err(reason) => Err(reason.as_str()),
        });
        pane.with_start_zone_view(view, self.quester_start_zone_scroll)
            .with_quester_live(self.quester_live.as_ref())
            .with_browse_filter(&self.browse_filter, self.browse_filter_editing)
            .with_browse_cursor(self.browse_cursor_stop(), self.browse_scroll)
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
            ScriptClick::Button(label) => script_command(label)
                .map_or(AppAction::Terminal(TerminalAction::None), |command| {
                    self.run_command(command)
                }),
            ScriptClick::Params => self.run_command(Command::ScriptParams),
            #[cfg(feature = "js")]
            ScriptClick::Failures => self.run_command(Command::ScriptFailures),
            #[cfg(not(feature = "js"))]
            ScriptClick::Failures => AppAction::Terminal(TerminalAction::None),
            ScriptClick::Reason => self.run_command(Command::ShowReason),
            #[cfg(feature = "js")]
            ScriptClick::ImportCatalog => self.browse_click_stop(BrowseStop::Import),
            ScriptClick::Pick(idx) => self.browse_click_stop(BrowseStop::Card(idx)),
            ScriptClick::None => AppAction::Terminal(TerminalAction::None),
        }
    }

    pub(crate) fn pick_script_card(&mut self, idx: usize) {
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
            Command::ScriptPause => {
                AppAction::Scripts(ScriptsAction::Runs(ScriptRunAction::ScriptPause))
            }
            Command::ScriptStop => {
                AppAction::Scripts(ScriptsAction::Runs(ScriptRunAction::ScriptStop))
            }
            Command::ScriptParams => {
                AppAction::Scripts(ScriptsAction::Runs(ScriptRunAction::ScriptParams))
            }
            other => self.script_run_extra(other),
        }
    }

    fn script_browse_command(&mut self) -> AppAction {
        let opening = !self.script_browse_open;
        self.script_browse_open = opening;
        if opening {
            self.browse_cursor = self.browse_start_cursor();
            self.browse_scroll = 0;
            AppAction::Scripts(ScriptsAction::Runs(ScriptRunAction::ScriptBrowse))
        } else {
            AppAction::Terminal(TerminalAction::None)
        }
    }

    fn script_start_command(&mut self) -> AppAction {
        let quester_selected = self.script_sel.as_ref().and_then(ScriptChoice::compiled_id)
            == Some(frontend_core::scripts::CompiledCardId::QUESTER);
        if quester_selected && self.script_browse_open {
            self.script_browse_open = false;
            AppAction::Terminal(TerminalAction::None)
        } else {
            match self.script_sel.as_ref().map(ScriptChoice::duplicate) {
                Some(sel) => {
                    AppAction::Scripts(ScriptsAction::Runs(ScriptRunAction::ScriptStart(sel)))
                }
                None => AppAction::Session(SessionAction::Refused(Refusal {
                    command: Some(OperatorCommand::Scripts(ScriptsCommand::Run(
                        RunCommand::StartScript,
                    ))),
                    bot: self.focused_name(),
                    reason: "script: browse to pick one first".into(),
                    need: Unavailable::NoScriptPicked.need(),
                })),
            }
        }
    }

    fn script_run_extra(&mut self, command: Command) -> AppAction {
        match command {
            #[cfg(any(feature = "js", feature = "luau"))]
            Command::ScriptLoad => {
                let last = self.script_load_last_dir.clone();
                self.open_script_load_browser(last.as_deref());
                AppAction::Terminal(TerminalAction::None)
            }
            #[cfg(feature = "js")]
            Command::ScriptFailures => {
                self.script_browse_open = false;
                self.script_failures_open = true;
                self.failure_sel = 0;
                self.failure_scroll = 0;
                AppAction::Terminal(TerminalAction::None)
            }
            #[cfg(feature = "js")]
            Command::ScriptReload => {
                AppAction::Scripts(ScriptsAction::Runs(ScriptRunAction::ScriptReload))
            }
            #[cfg(feature = "js")]
            Command::ScriptReloadCancel => {
                AppAction::Scripts(ScriptsAction::Runs(ScriptRunAction::ScriptReloadCancel))
            }
            #[cfg(feature = "js")]
            Command::ImportCatalog => AppAction::Scripts(ScriptsAction::Catalog(
                crate::app::ScriptCatalogAction::ScriptImportCatalog,
            )),
            _ => AppAction::Terminal(TerminalAction::None),
        }
    }
}
