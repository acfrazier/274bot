use super::*;

/// Whether an offer packet is still available and whether the server stopped it.
#[derive(Clone, Copy)]
struct OfferPacketState {
    available: bool,
    stopped: bool,
}
impl FlaxSlotRecord {
    pub(super) fn drop_episode(&mut self) {
        self.active_episode_id = None;
        self.episode_qty = 0;
        self.episode_offer_qty = 0;
        self.episode_offer_my_inventory_floor = None;
        self.episode_offer_their_inventory_floor = None;
        self.episode_offer_my_inventory_generation = None;
        self.episode_offer_their_inventory_generation = None;
        self.episode_offer_modal_generation = None;
        self.episode_offer_accept_id = None;
        self.episode_offer_tick = None;
        self.episode_flax_after_offer = None;
        self.confirm_gap_tick = None;
        self.transfer_close_tick = None;
        self.exchange_stage = FlaxExchangeStage::Offer;
    }

    pub(super) fn bind_episode(
        &mut self,
        observation: &FlaxObservation,
        previous_flax: i32,
        previous_my_offer_packet_generation: Option<u64>,
        previous_their_offer_packet_generation: Option<u64>,
    ) {
        self.active_episode_id = Some(self.local_offer_sequence);
        self.episode_qty = previous_flax;
        self.episode_offer_qty = 0;
        self.episode_offer_my_inventory_floor = previous_my_offer_packet_generation;
        self.episode_offer_their_inventory_floor = previous_their_offer_packet_generation;
        self.episode_offer_my_inventory_generation = None;
        self.episode_offer_their_inventory_generation = None;
        self.episode_offer_modal_generation = Some(observation.trade_modal_generation);
        self.episode_offer_accept_id =
            (observation.trade_accept_id >= 0).then_some(observation.trade_accept_id);
        self.episode_offer_tick = Some(observation.tick);
        self.episode_flax_after_offer = None;
        self.confirm_gap_tick = None;
        self.transfer_close_tick = None;
        self.saw_offer_with_partner = true;
        self.exchange_stage = FlaxExchangeStage::Confirm;
    }

    pub(super) fn capture_offer_contents(&mut self, observation: &FlaxObservation) -> bool {
        if !observation.trade_my_offer_available || !observation.trade_their_offer_available {
            return true;
        }
        let (quantity, other_quantity) = match self.role {
            FlaxRole::Runner => (observation.trade_mine_flax, observation.trade_theirs_flax),
            FlaxRole::Spinner => (observation.trade_theirs_flax, observation.trade_mine_flax),
        };
        if quantity <= 0 {
            return other_quantity == 0;
        }
        let (Some(my_generation), Some(their_generation), Some(offer_modal_generation)) = (
            observation.trade_my_offer_packet_generation,
            observation.trade_their_offer_packet_generation,
            self.episode_offer_modal_generation,
        ) else {
            return false;
        };
        let (contributing_generation, contributing_floor) =
            self.contributing_packet(my_generation, their_generation);
        // Empty container packets can precede modal-open. Only the side that
        // contributes items must advance after that floor; an unchanged empty
        // counteroffer contributes no delivery credit. Positive counteroffers
        // and stale contributing contents remain refused.
        if contributing_generation <= contributing_floor.unwrap_or(0)
            || my_generation < self.episode_offer_my_inventory_floor.unwrap_or(0)
            || their_generation < self.episode_offer_their_inventory_floor.unwrap_or(0)
            || observation.trade_modal_generation != offer_modal_generation
            || other_quantity != 0
        {
            return false;
        }
        if (self.episode_offer_qty > 0 && self.episode_offer_qty != quantity)
            || self.pack_before_offer(observation, quantity) != self.episode_qty
        {
            return false;
        }
        self.episode_offer_qty = quantity;
        self.episode_offer_my_inventory_generation = Some(my_generation);
        self.episode_offer_their_inventory_generation = Some(their_generation);
        self.episode_flax_after_offer = Some(observation.flax);
        true
    }

    /// The captured packet generation and inventory floor of the side that
    /// contributes the items: the caller's own for a runner, the partner's for a spinner.
    fn contributing_packet(&self, my_generation: u64, their_generation: u64) -> (u64, Option<u64>) {
        match self.role {
            FlaxRole::Runner => (my_generation, self.episode_offer_my_inventory_floor),
            FlaxRole::Spinner => (their_generation, self.episode_offer_their_inventory_floor),
        }
    }

    /// The flax the pack held before the offer was made.
    fn pack_before_offer(&self, observation: &FlaxObservation, quantity: i32) -> i32 {
        match self.role {
            FlaxRole::Runner => observation.flax + quantity,
            FlaxRole::Spinner => observation.flax,
        }
    }

    fn offer_packet_state_matches(
        captured_generation: u64,
        current_generation: Option<u64>,
        state: OfferPacketState,
    ) -> bool {
        if current_generation == Some(captured_generation) {
            return state.available && !state.stopped;
        }
        captured_generation.checked_add(1) == current_generation
            && state.stopped
            && !state.available
    }

    pub(super) fn offer_packet_states_still_belong(&self, observation: &FlaxObservation) -> bool {
        let (Some(my_generation), Some(their_generation)) = (
            self.episode_offer_my_inventory_generation,
            self.episode_offer_their_inventory_generation,
        ) else {
            return false;
        };
        Self::offer_packet_state_matches(
            my_generation,
            observation.trade_my_offer_packet_generation,
            OfferPacketState {
                available: observation.trade_my_offer_available,
                stopped: observation.trade_my_offer_stopped,
            },
        ) && Self::offer_packet_state_matches(
            their_generation,
            observation.trade_their_offer_packet_generation,
            OfferPacketState {
                available: observation.trade_their_offer_available,
                stopped: observation.trade_their_offer_stopped,
            },
        )
    }

    pub(super) fn gap_still_belongs_to_episode(&self, observation: &FlaxObservation) -> bool {
        let (Some(offer_modal_generation), Some(flax_after_offer)) = (
            self.episode_offer_modal_generation,
            self.episode_flax_after_offer,
        ) else {
            return false;
        };
        if self.episode_offer_qty <= 0
            || observation.flax != flax_after_offer
            || !self.offer_packet_states_still_belong(observation)
            || observation
                .trade_modal_generation
                .checked_sub(offer_modal_generation)
                .is_none_or(|delta| delta > 1)
        {
            return false;
        }
        self.confirm_gap_tick.is_none_or(|gap_tick| {
            observation.tick >= gap_tick && observation.tick.saturating_sub(gap_tick) <= 1
        })
    }

    pub(super) fn confirm_belongs_to_episode(&self, observation: &FlaxObservation) -> bool {
        let (
            Some(offer_modal_generation),
            Some(offer_accept_id),
            Some(offer_tick),
            Some(flax_after_offer),
        ) = (
            self.episode_offer_modal_generation,
            self.episode_offer_accept_id,
            self.episode_offer_tick,
            self.episode_flax_after_offer,
        )
        else {
            return false;
        };
        self.episode_offer_qty > 0
            && observation.tick >= offer_tick
            && observation
                .trade_modal_generation
                .checked_sub(offer_modal_generation)
                .is_some_and(|delta| (1..=2).contains(&delta))
            && self.offer_packet_states_still_belong(observation)
            && observation.trade_accept_id >= 0
            && observation.trade_accept_id != offer_accept_id
            && observation.flax == flax_after_offer
            && self.confirm_gap_tick.is_none_or(|gap_tick| {
                observation.tick >= gap_tick && observation.tick.saturating_sub(gap_tick) <= 1
            })
    }

    pub(super) fn partnerless_confirm(observation: &FlaxObservation) -> bool {
        observation.trade_confirm_open
            && observation
                .trade_partner
                .as_deref()
                .is_none_or(|partner| partner.is_empty())
    }
}
