use super::super::*;
use super::inventory::{inv_items, is_bank_withdraw_grid};
use super::widgets::bank_note_controls;
use super::{advance_gate, component_slot_count, find_inv_component, inv_dirty_for, inv_move};

impl Snap<'_> {
    /// Bank rebuild: the open main modal's withdraw component (m8aq
    /// `bankItems`).
    pub(in crate::snapshot) fn rebuild_bank(&mut self, client: &Client) -> bool {
        let current = self.inv_session_current;
        let move_ = inv_move(&self.bank_gate, client, current);
        let bank_component_id = if client.main_modal_id == -1 {
            -1
        } else {
            find_inv_component(client, client.main_modal_id, is_bank_withdraw_grid).unwrap_or(-1)
        };
        if !move_.moved {
            return false;
        }
        advance_gate(&mut self.bank_gate, client);
        if !(move_.iface_changed || move_.full || inv_dirty_for(&move_, &[bank_component_id])) {
            return false;
        }
        let modal = client.main_modal_packet_state();
        let modal_delta = self.note_bank_session_generation(modal, bank_component_id);
        self.note_bank_tracking(client, bank_component_id);
        self.sync_bank_session(bank_component_id, modal, modal_delta);
        self.bank_component_id = bank_component_id;
        self.bank_loaded = self.bank_session_loaded(client, bank_component_id);
        self.bank = if self.bank_component_id == -1 {
            Vec::new()
        } else {
            inv_items(client, self.bank_component_id, ItemContainer::Bank).unwrap_or_default()
        };
        self.bank_size = component_slot_count(client, self.bank_component_id);
        self.bank_note_controls = if client.main_modal_id == -1 {
            None
        } else {
            bank_note_controls(client, client.main_modal_id)
        };
        true
    }

    /// Bank-side rebuild: the open side modal's deposit component (m8aq
    /// `bankSideItems`).
    pub(in crate::snapshot) fn rebuild_bank_side(&mut self, client: &Client) -> bool {
        let current = self.inv_session_current;
        let move_ = inv_move(&self.bank_side_gate, client, current);
        let side_component = if client.side_modal_id == -1 {
            None
        } else {
            find_inv_component(client, client.side_modal_id, is_deposit_grid)
        };
        if !move_.moved {
            return false;
        }
        advance_gate(&mut self.bank_side_gate, client);
        if !(move_.iface_changed
            || move_.full
            || side_component.is_some_and(|id| inv_dirty_for(&move_, &[id])))
        {
            return false;
        }
        self.bank_side_packet_generation = None;
        self.bank_side_ready = false;
        if client.side_modal_id == -1 {
            self.bank_side = Vec::new();
        } else {
            let component = side_component;
            let state = bank_side_state(client, component);
            self.bank_side_packet_generation = state.map(|(_, state)| state.generation);
            if let Some((com_id, state)) = state {
                self.note_bank_side_state(com_id, state);
            }
            self.bank_side = component
                .and_then(|com_id| inv_items(client, com_id, ItemContainer::BankSide))
                .unwrap_or_default();
        }
        true
    }

    fn note_bank_session_generation(
        &mut self,
        modal: client::client::client::MainModalPacketState,
        bank_component_id: i32,
    ) -> u64 {
        let modal_delta = modal
            .generation
            .wrapping_sub(self.bank_modal_generation_seen);
        if modal_delta != 0 {
            self.bank_session_generation = self.bank_session_generation.wrapping_add(modal_delta);
            self.bank_modal_generation_seen = modal.generation;
        } else if bank_component_id != self.bank_component_id {
            self.bank_session_generation = self.bank_session_generation.wrapping_add(1);
        }
        modal_delta
    }

    fn note_bank_tracking(&mut self, client: &Client, bank_component_id: i32) {
        let track_com = if bank_component_id >= 0 {
            bank_component_id
        } else {
            self.bank_component_id
        };
        if track_com >= 0 {
            if let Some(state) = client.inventory_packet_state(track_com) {
                self.note_bank_inv_state(
                    track_com,
                    state.generation,
                    state.full_generation,
                    state.full_observation,
                    state.transmitting,
                );
            } else if self.bank_full_com != track_com {
                self.bank_full_generation = 0;
                self.bank_last_inv_com = -1;
                self.bank_last_inv_generation = 0;
                self.bank_last_full_observation = 0;
            }
        }
    }

    fn note_bank_inv_state(
        &mut self,
        com_id: i32,
        generation: u64,
        full_generation: u64,
        full_observation: u64,
        transmitting: bool,
    ) {
        if !transmitting {
            self.bank_full_generation = 0;
        } else if self.bank_last_inv_com != com_id
            || self.bank_last_full_observation != full_observation
        {
            self.bank_full_generation = if full_generation > 0 { generation } else { 0 };
        }
        self.bank_full_com = com_id;
        self.bank_last_inv_com = com_id;
        self.bank_last_inv_generation = generation;
        self.bank_last_full_observation = full_observation;
    }

    fn close_bank_inv_session(&mut self, com_id: i32, generation: u64) {
        if com_id >= 0 {
            self.bank_prev_inv_com = com_id;
            self.bank_prev_inv_generation = generation;
        }
        if self.bank_side_com >= 0 {
            self.bank_prev_side_com = self.bank_side_com;
            self.bank_prev_side_generation = self.bank_side_last_generation;
        }
        self.bank_side_ready = false;
        self.bank_inventory_session = None;
    }

    fn sync_bank_session(
        &mut self,
        bank_component_id: i32,
        modal: client::client::client::MainModalPacketState,
        modal_delta: u64,
    ) {
        if bank_component_id < 0 {
            self.close_missing_bank_session();
        } else {
            self.sync_open_bank_session(bank_component_id, modal, modal_delta);
        }
    }

    fn close_missing_bank_session(&mut self) {
        if self.bank_inventory_session.is_some() || self.bank_component_id >= 0 {
            let com = if self.bank_component_id >= 0 {
                self.bank_component_id
            } else {
                self.bank_inventory_session
                    .map(|session| session.main_com_id)
                    .unwrap_or(-1)
            };
            let generation = if self.bank_last_inv_com == com {
                self.bank_last_inv_generation
            } else {
                0
            };
            self.close_bank_inv_session(com, generation);
        }
    }

    fn sync_open_bank_session(
        &mut self,
        bank_component_id: i32,
        modal: client::client::client::MainModalPacketState,
        modal_delta: u64,
    ) {
        let same_com = bank_component_id == self.bank_component_id;
        let closed_then_opened = same_com
            && self.bank_component_id >= 0
            && modal_delta != 0
            && modal.closed_observation != 0
            && modal.closed_observation < modal.opened_observation;
        if closed_then_opened {
            let generation = if self.bank_last_inv_com == bank_component_id {
                self.bank_last_inv_generation
            } else {
                0
            };
            self.close_bank_inv_session(bank_component_id, generation);
        } else if !same_com {
            if let Some(session) = self.bank_inventory_session {
                let generation = if self.bank_last_inv_com == session.main_com_id {
                    self.bank_last_inv_generation
                } else {
                    0
                };
                self.close_bank_inv_session(session.main_com_id, generation);
            }
        }
        let needs_open = !matches!(
            self.bank_inventory_session,
            Some(session) if session.main_com_id == bank_component_id
        );
        if needs_open {
            self.open_bank_inv_session(bank_component_id);
        }
    }

    fn bank_session_loaded(&self, client: &Client, bank_component_id: i32) -> bool {
        match self.bank_inventory_session {
            Some(session) if session.main_com_id == bank_component_id => client
                .inventory_packet_state(bank_component_id)
                .is_some_and(|state| {
                    state.transmitting
                        && self.bank_full_generation > 0
                        && self.bank_full_generation >= session.main_opened_at
                }),
            _ => false,
        }
    }

    /// Side readiness mirrors the main table's session rule: the side
    /// component transmits, and its last full update is at least the side
    /// generation recorded when the previous bank session closed. The content
    /// sends that full update with every opening (`bank.rs2:20`).
    fn note_bank_side_state(
        &mut self,
        com_id: i32,
        state: client::client::client::InventoryPacketState,
    ) {
        if !state.transmitting {
            self.bank_side_full_generation = 0;
        } else if self.bank_side_com != com_id
            || self.bank_side_last_full_observation != state.full_observation
        {
            self.bank_side_full_generation = if state.full_generation > 0 {
                state.generation
            } else {
                0
            };
        }
        self.bank_side_com = com_id;
        self.bank_side_last_generation = state.generation;
        self.bank_side_last_full_observation = state.full_observation;
        let opened_at = if self.bank_prev_side_com == com_id {
            self.bank_prev_side_generation
        } else {
            0
        };
        self.bank_side_ready = self.bank_inventory_session.is_some()
            && state.transmitting
            && self.bank_side_full_generation > 0
            && self.bank_side_full_generation >= opened_at;
    }
}

fn bank_side_state(
    client: &Client,
    component: Option<i32>,
) -> Option<(i32, client::client::client::InventoryPacketState)> {
    let com_id = component?;
    let state = client.inventory_packet_state(com_id)?;
    Some((com_id, state))
}

fn is_deposit_grid(com: &IfType) -> bool {
    com.iop[0]
        .as_deref()
        .is_some_and(|s| s.to_ascii_lowercase().contains("deposit"))
}
