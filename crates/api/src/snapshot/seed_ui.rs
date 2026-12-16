use super::*;

impl GameSnapshot {
    #[doc(hidden)]
    pub fn open_bank_inv_session(&mut self, com_id: i32) {
        let main_opened_at = if self.bank_prev_inv_com == com_id {
            self.bank_prev_inv_generation
        } else {
            0
        };
        self.bank_inventory_session = Some(BankInvSession {
            main_com_id: com_id,
            main_opened_at,
        });
    }

    /// Offline fixture observation of a trade page; production uses decoded widgets.
    pub fn seed_trade(&mut self, trade: TradeView) {
        self.trade = trade;
    }

    /// Offline fixture observation of a shop page; production uses decoded widgets.
    pub fn seed_shop(&mut self, shop: ShopView) {
        self.shop = shop;
    }

    /// Offline fixture seed for chat or main modal make-product rows.
    pub fn seed_make_products(&mut self, rows: Vec<MakeProductView>) {
        self.make_products = rows;
    }

    /// Offline fixture seed for main-modal make-panel rows.
    pub fn seed_main_make(&mut self, rows: Vec<ItemView>) {
        self.main_make = rows;
    }

    /// Offline fixture observation of a bank modal and its two containers.
    /// `None` means the bank table is unread, not loaded empty stock.
    /// An open fixture bank raises a side root as the real opening does
    /// (one main+side packet after the side inventory), so `side` reads as
    /// posted; [`Self::seed_side_modal`] models a side root still down.
    pub fn seed_bank_observation(
        &mut self,
        component_id: i32,
        generation: u64,
        rows: Option<Vec<ItemView>>,
        side: Vec<ItemView>,
    ) {
        if self.bank_component_id != component_id {
            self.bank_session_generation = self.bank_session_generation.wrapping_add(1);
        }
        self.bank_component_id = component_id;
        self.bank_loaded = component_id >= 0 && rows.is_some();
        self.bank_inventory_session = None;
        if self.bank_loaded {
            self.open_bank_inv_session(component_id);
        }
        self.bank_last_inv_com = component_id;
        self.bank_last_inv_generation = generation;
        self.bank_size = match &rows {
            Some(rows) if self.bank_loaded => FIXTURE_BANK_SIZE.max(rows.len() as i32),
            _ => 0,
        };
        self.bank = rows.unwrap_or_default();
        self.bank_side_ready = component_id >= 0;
        self.bank_side = side;
        self.modals.side = if component_id < 0 {
            -1
        } else if self.modals.side < 0 {
            FIXTURE_BANK_SIDE_ROOT
        } else {
            self.modals.side
        };
    }

    /// Offline fixture seed for the side modal root alone (`-1` none).
    pub fn seed_side_modal(&mut self, root: i32) {
        self.modals.side = root;
    }

    /// Offline fixture seed for the client's enter-amount prompt
    /// (`dialog_input_open`), which has no modal root of its own.
    pub fn seed_count_dialog(&mut self, open: bool) {
        self.count_dialog_open = open;
    }

    pub fn seed_chat_lines(&mut self, rows: Vec<ChatLineView>) {
        self.chat_lines = rows;
    }

    pub fn seed_chat_options(&mut self, rows: Vec<ChatOptionView>, continue_component_id: i32) {
        self.chat_options = rows;
        self.chat_continue_component_id = continue_component_id;
    }

    pub fn seed_chat_modal(&mut self, root: i32, texts: Vec<String>) {
        self.modals.chat = root;
        self.chat_modal_texts = texts;
    }

    pub fn seed_main_modal_texts(&mut self, texts: Vec<String>) {
        self.main_modal_texts = texts;
    }

    /// Seed an observed main-root/widget pair through the native test seam.
    pub fn seed_main_modal(&mut self, root: i32, widgets: Vec<WidgetView>) {
        self.modals.main = root;
        self.main_modal_texts = widgets
            .iter()
            .filter(|widget| !widget.hidden && widget.root == WidgetRoot::Main)
            .filter_map(|widget| widget.text.clone())
            .collect();
        self.widgets = widgets;
    }

    /// Offline fixture seed for the observed puzzle board: the identified
    /// piece container, its observed slot count and its session generation.
    /// The rows come from the seeded widget with this `component_id`, as the
    /// decode path reads them.
    pub fn seed_puzzle_board(&mut self, component_id: i32, size: i32, generation: u64) {
        self.puzzle_board_component_id = component_id;
        self.puzzle_board_size = size;
        self.puzzle_session_generation = generation;
    }

    pub fn seed_locs(&mut self, rows: Vec<LocView>) {
        self.loc = LocRows::seeded(rows);
    }

    /// Offline fixture seed for posted side-tab rows and selection.
    pub fn seed_side_tabs(&mut self, rows: Vec<SideTabView>, active: i32) {
        self.side_tabs = rows;
        self.active_side_tab = active;
        self.side_tabs_available = true;
    }
}
