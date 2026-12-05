use super::*;

impl GameSnapshot {
    /// Whether the inv-tab component is transmitting and has a full update.
    pub fn inventory_ready(&self) -> bool {
        self.inventory_ready
    }

    /// Worn-items views from the last equipment rebuild, in slot order.
    pub fn equipment(&self) -> &[ItemView] {
        &self.equipment
    }

    /// Whether the worn component has posted its slot data this session;
    /// an observed empty worn set is posted, a pre-login frame is not.
    pub fn equipment_posted(&self) -> bool {
        self.equipment_available
    }

    /// Latest received packet generation for the equipment component, if any.
    pub fn equipment_packet_generation(&self) -> Option<u64> {
        self.equipment_packet_generation
    }

    /// Bank item views from the last bank rebuild (the open main modal's
    /// withdraw component).
    pub fn bank(&self) -> &[ItemView] {
        &self.bank
    }

    /// The open main modal's withdraw component from the last bank
    /// rebuild; -1 while no bank is open.
    pub fn bank_component_id(&self) -> i32 {
        self.bank_component_id
    }

    /// The open withdraw component's slot count (the m8aq bank grid's
    /// `link_obj_type` length); 0 while no bank is open. Never the row
    /// count: an occupied 3-row bank still reports every slot.
    pub fn bank_size(&self) -> i32 {
        self.bank_size
    }

    /// The open puzzle board: the identified TYPE_INV component (the first
    /// depth-first component with `obj_ops` under the main modal), its
    /// `link_obj_type` slot count, its session generation and the rows the
    /// identified widget already holds. Always present — `component_id` is
    /// `-1` for a closed board, which is a postable observation, not an
    /// omitted fact. The rows borrow that widget's own view: no copy.
    pub fn puzzle_board(&self) -> PuzzleBoardView<'_> {
        PuzzleBoardView {
            component_id: self.puzzle_board_component_id,
            size: self.puzzle_board_size,
            generation: self.puzzle_session_generation,
            items: self
                .widgets
                .iter()
                .find(|w| w.component_id == self.puzzle_board_component_id)
                .map_or(&[], |w| w.items.as_slice()),
        }
    }

    /// Identity of the current bank open/close session.
    pub fn bank_session_generation(&self) -> u64 {
        self.bank_session_generation
    }

    /// Packet generation of the open bank's item snapshot, or `None` while
    /// closed. Full, partial and stop-transmit packets advance this counter;
    /// opening or closing the modal alone does not. Readiness is separate.
    pub fn bank_snapshot_generation(&self) -> Option<u64> {
        self.bank_inventory_session?;
        (self.bank_component_id >= 0).then_some(
            if self.bank_last_inv_com == self.bank_component_id {
                self.bank_last_inv_generation
            } else {
                0
            },
        )
    }

    /// Whether the current bank component has a transmitting full snapshot
    /// that is current for this open session.
    pub fn bank_loaded(&self) -> bool {
        self.bank_loaded
    }

    /// Bank-side (deposit) item views from the last bank-side rebuild.
    pub fn bank_side(&self) -> &[ItemView] {
        &self.bank_side
    }

    /// Latest received packet generation for the bank-side component, if one
    /// has been observed.
    pub fn bank_side_packet_generation(&self) -> Option<u64> {
        self.bank_side_packet_generation
    }

    /// Whether the bank-side component carries a full update current for the
    /// open bank session. Callers still check that the bank and its side root
    /// are open.
    pub fn bank_side_ready(&self) -> bool {
        self.bank_side_ready
    }

    /// The trade state (offer/confirm open, the four containers, partner).
    pub fn trade(&self) -> &TradeView {
        &self.trade
    }

    /// The shop modal's stock (empty while the shop root is not the main
    /// modal).
    pub fn shop(&self) -> &ShopView {
        &self.shop
    }

    /// Widget views from the last widgets rebuild, one per component
    /// reachable from an open root.
    pub fn widgets(&self) -> &[WidgetView] {
        &self.widgets
    }

    /// Side-tab views (all 14 slots) from the last side-tabs rebuild.
    pub fn side_tabs(&self) -> &[SideTabView] {
        &self.side_tabs
    }
}
