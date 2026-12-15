//! Script pane for native and JavaScript script controls. The shared widget
//! owns only view data; clicks map to app actions dispatched by `tui-play`.
//! The button/key vocabulary lives in [`keys`], the Browse card rows in
//! [`cards`], the pane's view data in [`pane_view`] and the click map and
//! paint in [`pane_click`].

use ratatui::text::{Line, Span};

use frontend_core::scripts::{CompiledCardId, ScriptChoice, ScriptRunState, StatusView};

mod cards;
mod keys;
mod pane_click;
mod pane_view;

#[cfg(feature = "js")]
pub use cards::rs2b0t_root_has_index;
pub use cards::{
    browse_lines, card_category, card_detail_lines, card_rows, card_selection, categories_present,
    retain_matching, BrowseCard, BrowseLine, BrowseStop, CardOrigin, RowState,
};
pub use keys::{
    failures_label, kind_badge, pause_button_label, script_command_for_key, script_key,
    source_badge, SCRIPT_BULK_BUTTONS, SCRIPT_BUTTONS, SCRIPT_KEYS,
};

/// One script-pane click result. The app maps buttons to [`AppAction`]s
/// and `Pick`s to the Browse selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptClick {
    /// A button row hit: one of [`SCRIPT_BUTTONS`].
    Button(&'static str),
    /// A Browse picker row hit: index into `cards`.
    Pick(usize),
    /// Import catalog… row while deferred.
    #[cfg(feature = "js")]
    ImportCatalog,
    /// `[Params]` row when the selected card has a settings schema.
    Params,
    /// `[Failed N]`: open the load-failure list.
    Failures,
    /// The cut park reason row: show the whole reason.
    Reason,
    /// A miss.
    None,
}

/// The script pane; the app only emits actions the binary dispatches.
pub struct ScriptPane<'a> {
    pub state: ScriptRunState,
    pub sel: Option<&'a ScriptChoice>,
    pub cards: &'a [BrowseCard],
    pub category_order: &'a [String],
    #[cfg(feature = "js")]
    pub catalog_deferred: bool,
    pub browse_open: bool,
    #[cfg(any(feature = "js", feature = "luau"))]
    pub load_open: bool,
    pub params_available: bool,
    #[cfg(feature = "js")]
    pub reload_confirm: bool,
    pub native_status: Option<StatusView<'a>>,
    /// How many script cards failed to load: `[Failed N F]` opens the list
    /// while it is more than zero.
    pub failure_count: usize,
    pub walk_risk: Option<&'a str>,
    pub start_zones: Option<&'a frontend_core::scripts::QuesterStartZones>,
    pub start_zones_error: Option<&'a str>,
    pub start_zone_scroll: u16,
    pub quester_live: Option<&'a frontend_core::scripts::QuesterLiveView>,
    /// The Browse filter text, shown in the title (frontend-core matched the
    /// cards).
    pub browse_filter: &'a str,
    /// The filter is being typed.
    pub browse_filter_editing: bool,
    /// The Browse cursor, a stop separate from the pick.
    pub browse_cursor: Option<BrowseStop>,
    /// The first Browse list row drawn.
    pub browse_scroll: u16,
}

pub(crate) fn wrapped_line_count(lines: &[Line<'_>], width: u16) -> usize {
    let width = usize::from(width.max(1));
    lines
        .iter()
        .map(|line| {
            let mut rows = 0;
            let mut used = 0;
            for span in &line.spans {
                for word in span.content.split_whitespace() {
                    let word_width = Span::raw(word).width().max(1);
                    if used == 0 {
                        rows += word_width.div_ceil(width);
                        used = word_width % width;
                    } else if word_width <= width && used + 1 + word_width <= width {
                        used += 1 + word_width;
                    } else {
                        rows += word_width.div_ceil(width);
                        used = word_width % width;
                    }
                }
            }
            rows.max(1)
        })
        .sum()
}

impl<'a> ScriptPane<'a> {
    pub fn new(
        state: ScriptRunState,
        sel: Option<&'a ScriptChoice>,
        cards: &'a [BrowseCard],
        category_order: &'a [String],
        browse_open: bool,
    ) -> Self {
        Self {
            state,
            sel,
            cards,
            category_order,
            #[cfg(feature = "js")]
            catalog_deferred: false,
            browse_open,
            #[cfg(any(feature = "js", feature = "luau"))]
            load_open: false,
            params_available: false,
            #[cfg(feature = "js")]
            reload_confirm: false,
            native_status: None,
            failure_count: 0,
            walk_risk: None,
            start_zones: None,
            start_zones_error: None,
            start_zone_scroll: 0,
            quester_live: None,
            browse_filter: "",
            browse_filter_editing: false,
            browse_cursor: None,
            browse_scroll: 0,
        }
    }

    /// The selected card has a settings schema, so `[Params]` shows.
    pub fn with_params_available(mut self, params_available: bool) -> Self {
        self.params_available = params_available;
        self
    }

    #[cfg(feature = "js")]
    pub fn with_catalog_deferred(mut self, catalog_deferred: bool) -> Self {
        self.catalog_deferred = catalog_deferred;
        self
    }

    #[cfg(feature = "js")]
    pub fn with_reload_confirm(mut self, reload_confirm: bool) -> Self {
        self.reload_confirm = reload_confirm;
        self
    }

    #[cfg(any(feature = "js", feature = "luau"))]
    pub fn with_load_open(mut self, load_open: bool) -> Self {
        self.load_open = load_open;
        self
    }

    pub fn with_native_status(mut self, status: Option<StatusView<'a>>) -> Self {
        self.native_status = status;
        self
    }

    pub fn with_load_failures(mut self, count: usize) -> Self {
        self.failure_count = count;
        self
    }

    pub fn with_walk_risk(mut self, reason: Option<&'a str>) -> Self {
        self.walk_risk = reason;
        self
    }

    /// Show the Browse filter text in the title; `editing` shows the caret.
    pub fn with_browse_filter(mut self, filter: &'a str, editing: bool) -> Self {
        self.browse_filter = filter;
        self.browse_filter_editing = editing;
        self
    }

    /// Show the Browse cursor and the list's scroll offset.
    pub fn with_browse_cursor(mut self, cursor: Option<BrowseStop>, scroll: u16) -> Self {
        self.browse_cursor = cursor;
        self.browse_scroll = scroll;
        self
    }

    pub fn with_start_zone_view(
        mut self,
        view: Option<Result<&'a frontend_core::scripts::QuesterStartZones, &'a str>>,
        scroll: u16,
    ) -> Self {
        self.start_zones = None;
        self.start_zones_error = None;
        match view {
            Some(Ok(zones)) => self.start_zones = Some(zones),
            Some(Err(reason)) => self.start_zones_error = Some(reason),
            None => {}
        }
        self.start_zone_scroll = scroll;
        self
    }

    pub fn with_quester_live(
        mut self,
        live: Option<&'a frontend_core::scripts::QuesterLiveView>,
    ) -> Self {
        self.quester_live = live;
        self
    }

    pub(super) fn quester_pane_shown(&self) -> bool {
        #[cfg(any(feature = "js", feature = "luau"))]
        let load_open = self.load_open;
        #[cfg(not(any(feature = "js", feature = "luau")))]
        let load_open = false;
        !self.browse_open
            && !load_open
            && self
                .sel
                .and_then(ScriptChoice::compiled_id)
                .is_some_and(CompiledCardId::is_quester)
    }

    fn start_zone_disclosure_shown(&self) -> bool {
        false
    }

    /// The main row's buttons, left to right (Pause reads Resume while
    /// paused).
    fn main_buttons(&self) -> impl Iterator<Item = &'static str> {
        let state = self.state;
        SCRIPT_BUTTONS.iter().map(move |b| {
            if *b == "Pause" {
                pause_button_label(state)
            } else {
                b
            }
        })
    }

    /// The bulk row's buttons, left to right.
    fn bulk_buttons(&self) -> impl Iterator<Item = &'static str> {
        #[cfg(feature = "js")]
        {
            let reload = if self.reload_confirm {
                "Confirm"
            } else {
                "Reload"
            };
            let cancel = self.reload_confirm.then_some("Cancel");
            std::iter::once(reload)
                .chain(cancel)
                .chain(SCRIPT_BULK_BUTTONS[1..].iter().copied())
        }
        #[cfg(not(feature = "js"))]
        {
            SCRIPT_BULK_BUTTONS.iter().copied()
        }
    }

    /// Whether the bulk row (and `[Params]`) is shown under the active view.
    fn bulk_row_shown(&self) -> bool {
        #[cfg(any(feature = "js", feature = "luau"))]
        {
            !self.browse_open && !self.load_open
        }
        #[cfg(not(any(feature = "js", feature = "luau")))]
        {
            !self.browse_open
        }
    }

    fn browse_lines(&self) -> Vec<BrowseLine> {
        #[cfg(feature = "js")]
        let lines = browse_lines(self.cards, self.category_order, self.catalog_deferred);
        #[cfg(not(feature = "js"))]
        let lines = browse_lines(self.cards, self.category_order);
        retain_matching(lines, self.cards)
    }

    /// Whether `card` is the selected card: the same identity token, not the
    /// same display name, so two cards that share a name are never both
    /// marked.
    fn card_selected(&self, card: &BrowseCard) -> bool {
        self.sel
            .is_some_and(|selection| card_selection(card).as_ref() == Some(selection))
    }

    /// Whether the cursor is on `card` (index `idx` of the cards).
    fn card_cursor(&self, idx: usize) -> bool {
        self.browse_cursor == Some(BrowseStop::Card(idx))
    }

    /// The cursor and pick marks of the card at `idx`.
    fn row_state(&self, idx: usize, card: &BrowseCard) -> RowState {
        RowState {
            cursor: self.card_cursor(idx),
            picked: self.card_selected(card),
        }
    }

    /// What the state line names as the selection: the shown name of the
    /// selected card, else the selection's own label.
    fn selection_label(&self) -> &str {
        let Some(selection) = self.sel else {
            return "—";
        };
        self.cards
            .iter()
            .find(|card| self.card_selected(card))
            .map_or_else(|| selection.label(), |card| card.name.as_str())
    }
}
