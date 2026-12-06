use super::*;

/// The values of the previous observation that the episode rules compare
/// against: the latest row, or the baseline before the first row.
struct FlaxPrevious {
    flax: i32,
    string: i32,
    xp: i32,
    modal_generation: u64,
    my_offer_packet: Option<u64>,
    their_offer_packet: Option<u64>,
}

impl FlaxPrevious {
    fn of(record: &FlaxSlotRecord) -> Self {
        match record.latest.as_ref() {
            Some(row) => Self::from_observation(row),
            None => Self::from_observation(&record.baseline),
        }
    }

    fn from_observation(row: &FlaxObservation) -> Self {
        Self {
            flax: row.flax,
            string: row.bow_string,
            xp: row.crafting_xp,
            modal_generation: row.trade_modal_generation,
            my_offer_packet: row.trade_my_offer_packet_generation,
            their_offer_packet: row.trade_their_offer_packet_generation,
        }
    }
}

impl FlaxSlotRecord {
    pub fn observe(&mut self, observation: FlaxObservation) {
        self.post_start = self.post_start.saturating_add(1);
        let identity_ok = self.observe_identity(&observation);
        let session_ok = self.observe_session(&observation);
        let continuity_ok =
            identity_ok && session_ok && observation.ingame && observation.scene_state == 2;
        let prev = FlaxPrevious::of(self);
        let flax_out = (prev.flax - observation.flax).max(0);
        let string_out = (prev.string - observation.bow_string).max(0);
        let named_partner = observation
            .trade_partner
            .as_deref()
            .is_some_and(|partner| account_identity_eq(partner, &self.partner));
        self.note_wrong_partner(&observation);
        let offer_rising = observation.trade_offer_open
            && self.latest.as_ref().is_none_or(|row| !row.trade_offer_open);
        let stage_before = self.exchange_stage;
        if self.saw_wrong_partner || !continuity_ok {
            self.drop_episode();
        } else if offer_rising {
            self.open_offer_episode(&observation, &prev, named_partner);
        } else {
            self.advance_exchange(&observation, named_partner);
        }
        debug_trade_edge_flax(
            &self.account,
            &self.latest,
            &observation,
            stage_before,
            self.exchange_stage,
        );
        self.note_spin(&observation, &prev, flax_out);
        self.note_bank_visit(&observation, string_out);
        self.note_deposit_and_return(&observation, string_out);
        self.string_from_script = (observation.bow_string - self.baseline.bow_string)
            .max(0)
            .max(self.string_from_script);
        self.xp_from_script = (observation.crafting_xp - self.baseline.crafting_xp).max(0);
        self.latest = Some(observation);
    }

    /// Records whether the observed player is the expected account, or unknown.
    /// Returns whether the player is the expected account.
    fn observe_identity(&mut self, observation: &FlaxObservation) -> bool {
        let identity_ok = observation
            .player
            .as_deref()
            .is_some_and(|player| account_identity_eq(player, &self.expected_player));
        if observation.player.is_none() {
            self.identity_unverified = true;
        } else if !identity_ok {
            self.mixed_identity = true;
        }
        identity_ok
    }

    /// Records a trade-session change or a non-ingame observation. Returns
    /// whether the session is still the baseline's.
    fn observe_session(&mut self, observation: &FlaxObservation) -> bool {
        let session_ok =
            observation.trade_session_generation == self.baseline.trade_session_generation;
        if !session_ok || !observation.ingame {
            self.session_mismatch = true;
        }
        session_ok
    }

    /// A named trade partner other than the expected counterpart marks the slot.
    fn note_wrong_partner(&mut self, observation: &FlaxObservation) {
        if names_wrong_partner(
            observation.trade_active(),
            observation.trade_partner.as_deref(),
            &self.partner,
        ) {
            self.saw_wrong_partner = true;
        }
    }

    /// A newly open offer starts a fresh episode when the partner named it and
    /// it carries a new trade modal.
    fn open_offer_episode(
        &mut self,
        observation: &FlaxObservation,
        prev: &FlaxPrevious,
        named_partner: bool,
    ) {
        // Every newly observed offer invalidates the previous local episode.
        self.drop_episode();
        self.local_offer_sequence = self.local_offer_sequence.saturating_add(1);
        if named_partner
            && observation.trade_modal_generation > prev.modal_generation
            && observation.trade_accept_id >= 0
        {
            self.bind_episode(
                observation,
                prev.flax,
                prev.my_offer_packet,
                prev.their_offer_packet,
            );
            if !self.capture_offer_contents(observation) {
                self.drop_episode();
            }
        }
    }

    fn advance_exchange(&mut self, observation: &FlaxObservation, named_partner: bool) {
        match self.exchange_stage {
            FlaxExchangeStage::Offer => {}
            FlaxExchangeStage::Confirm => self.advance_confirm(observation, named_partner),
            FlaxExchangeStage::Transfer => self.advance_transfer(observation, named_partner),
        }
    }

    fn advance_confirm(&mut self, observation: &FlaxObservation, named_partner: bool) {
        if Self::partnerless_confirm(observation) || (observation.trade_active() && !named_partner)
        {
            self.drop_episode();
        } else if observation.trade_offer_open {
            self.offer_modal_step(observation, named_partner);
        } else if observation.trade_confirm_open {
            self.confirm_modal_step(observation, named_partner);
        } else {
            self.confirm_gap_step(observation);
        }
    }

    /// An inactive snapshot between the offer and the confirm opens the gap tick.
    fn confirm_gap_step(&mut self, observation: &FlaxObservation) {
        if !self.gap_still_belongs_to_episode(observation) {
            self.drop_episode();
        } else if self.confirm_gap_tick.is_none() {
            self.confirm_gap_tick = Some(observation.tick);
        }
    }

    /// The confirm modal opened: the named partner's confirm starts the transfer.
    fn confirm_modal_step(&mut self, observation: &FlaxObservation, named_partner: bool) {
        if named_partner && self.confirm_belongs_to_episode(observation) {
            self.saw_confirm_with_partner = true;
            self.exchange_stage = FlaxExchangeStage::Transfer;
        } else {
            self.drop_episode();
        }
    }

    /// The offer modal reopened: the named partner's offer must still hold the episode's contents.
    fn offer_modal_step(&mut self, observation: &FlaxObservation, named_partner: bool) {
        if !named_partner || !self.capture_offer_contents(observation) {
            self.drop_episode();
        }
    }

    fn advance_transfer(&mut self, observation: &FlaxObservation, named_partner: bool) {
        if observation.trade_active() {
            if !named_partner || observation.trade_offer_open {
                self.drop_episode();
            }
        } else if self.transfer_close_tick.is_none() {
            self.transfer_close_tick = Some(observation.tick);
        }
        if !observation.trade_active() && self.exchange_stage == FlaxExchangeStage::Transfer {
            self.settle_transfer(observation);
        }
    }

    /// The trade closed: the transfer completes only when it closed on the tick
    /// it was first seen closed, at the meeting point, for the episode's quantity.
    fn settle_transfer(&mut self, observation: &FlaxObservation) {
        if self.transfer_close_tick != Some(observation.tick) {
            self.drop_episode();
            return;
        }
        let at_meet = near(observation.tile, FLAX_MEET, 8);
        let transfer_qty = match self.role {
            FlaxRole::Runner => (self.episode_qty - observation.flax).max(0),
            FlaxRole::Spinner => (observation.flax - self.episode_qty).max(0),
        };
        let completed =
            at_meet && self.episode_offer_qty > 0 && transfer_qty == self.episode_offer_qty;
        if completed {
            self.record_transfer(transfer_qty);
            self.drop_episode();
        }
    }

    /// Books a completed transfer of `transfer_qty` flax on the role's side.
    fn record_transfer(&mut self, transfer_qty: i32) {
        if self.role == FlaxRole::Spinner && self.partner_transfer_events == 1 {
            if self.returned_to_meet {
                self.second_delivery_after_bank_return = true;
            } else {
                self.second_delivery_before_bank_return = true;
            }
        }
        match self.role {
            FlaxRole::Runner => {
                self.transferred_out += transfer_qty;
                self.exchange_outcomes.push(transfer_qty);
            }
            FlaxRole::Spinner => {
                self.transferred_in += transfer_qty;
                self.exchange_incomes.push(transfer_qty);
            }
        }
        self.partner_transfer_events = self.partner_transfer_events.saturating_add(1);
    }

    /// A spinner's craft that also spent flax and string counts as a spin.
    fn note_spin(&mut self, observation: &FlaxObservation, prev: &FlaxPrevious, flax_out: i32) {
        if self.role == FlaxRole::Spinner
            && flax_out > 0
            && observation.crafting_xp > prev.xp
            && observation.bow_string > prev.string
        {
            self.spin_events = self.spin_events.saturating_add(1);
        }
    }

    /// A loaded bank seen at the Seers bank, and any string deposited there.
    fn note_bank_visit(&mut self, observation: &FlaxObservation, string_out: i32) {
        if observation.bank_open && observation.bank_loaded {
            self.saw_bank_open_loaded = true;
            if near(observation.tile, FLAX_BANK, 8) {
                self.saw_bank_at_seers = true;
                if string_out > 0 {
                    self.physical_string_deposit_observed = true;
                    if self.partner_transfer_events == 0 {
                        self.bank_deposit_unlinked_to_first_transfer = true;
                    }
                }
            }
        }
    }

    /// The spinner's string deposit after a spin and transfer, and the return to
    /// the meeting point with the bank closed.
    fn note_deposit_and_return(&mut self, observation: &FlaxObservation, string_out: i32) {
        if self.role == FlaxRole::Spinner
            && self.partner_transfer_events >= 1
            && self.spin_events >= 1
            && observation.bank_open
            && observation.bank_loaded
            && near(observation.tile, FLAX_BANK, 8)
            && string_out > 0
        {
            self.deposited_strings = true;
        }
        if self.role == FlaxRole::Spinner
            && self.deposited_strings
            && !observation.bank_open
            && !observation.trade_active()
            && near(observation.tile, FLAX_MEET, 8)
        {
            self.returned_to_meet = true;
        }
    }
}
