use super::*;

/// The values of the previous observation that the exchange and runecraft
/// rules compare against: the latest row, or the baseline before the first row.
struct MulePrevious {
    essence: i32,
    air: i32,
    xp: i32,
}

impl MulePrevious {
    fn of(record: &MuleSlotRecord) -> Self {
        let row = record.latest.as_ref().unwrap_or(&record.baseline);
        Self {
            essence: row.essence_unnoted,
            air: row.air_runes,
            xp: row.runecraft_xp,
        }
    }
}

/// The essence and rune movement of one completed exchange, from the crafter's
/// and the mule's sides alike.
struct ExchangeFlow {
    essence_out: i32,
    essence_in: i32,
    air_out: i32,
    air_in: i32,
}

impl MuleSlotRecord {
    pub fn observe(&mut self, observation: AirObservation) {
        self.post_start = self.post_start.saturating_add(1);
        if observation
            .player
            .as_deref()
            .is_some_and(|player| !account_identity_eq(player, &self.expected_player))
        {
            self.mixed_identity = true;
        }
        let prev = MulePrevious::of(self);
        let essence_in = (observation.essence_unnoted - prev.essence).max(0);
        let air_out = (prev.air - observation.air_runes).max(0);
        let named_partner = observation
            .trade_partner
            .as_deref()
            .is_some_and(|partner| account_identity_eq(partner, &self.partner));
        self.note_wrong_partner(&observation);
        let offer_rising = observation.trade_offer_open
            && self.latest.as_ref().is_none_or(|row| !row.trade_offer_open);
        let stage_before = self.exchange_stage;
        if self.saw_wrong_partner {
            self.drop_episode();
        } else if offer_rising {
            self.open_offer_episode(&observation, named_partner);
        } else {
            self.advance_exchange(&observation, named_partner);
        }
        debug_trade_edge_mule(
            &self.account,
            &self.latest,
            &observation,
            stage_before,
            self.exchange_stage,
        );
        self.note_runecraft(&observation, &prev);
        self.note_peaks(&observation);
        self.note_bank_sightings(&observation);
        self.note_restock(&observation, essence_in, air_out);
        self.air_from_script = self
            .air_from_script
            .max((observation.air_runes - self.baseline.air_runes).max(0));
        self.xp_from_script = (observation.runecraft_xp - self.baseline.runecraft_xp).max(0);
        self.latest = Some(observation);
    }

    /// A named trade partner other than the expected counterpart marks the slot.
    fn note_wrong_partner(&mut self, observation: &AirObservation) {
        if crate::paired_core::flax::names_wrong_partner(
            observation.trade_active(),
            observation.trade_partner.as_deref(),
            &self.partner,
        ) {
            self.saw_wrong_partner = true;
        }
    }

    /// A new offer ends the old episode even before its partner is known.
    fn open_offer_episode(&mut self, observation: &AirObservation, named_partner: bool) {
        self.drop_episode();
        self.reset_craft();
        if named_partner {
            self.bind_episode(observation);
        }
    }

    /// Clears the crafter's count of essence taken from the exchange.
    fn reset_craft(&mut self) {
        self.craft_input_from_exchange = 0;
        self.craft_consumed = 0;
        self.craft_xp_at_consume = 0;
        self.craft_air_at_consume = 0;
        self.craft_from_exchange = false;
    }

    fn advance_exchange(&mut self, observation: &AirObservation, named_partner: bool) {
        match self.exchange_stage {
            MuleExchangeStage::Offer => {}
            MuleExchangeStage::Confirm => self.advance_confirm(observation, named_partner),
            MuleExchangeStage::Transfer => self.advance_transfer(observation),
        }
    }

    fn advance_confirm(&mut self, observation: &AirObservation, named_partner: bool) {
        if observation.partnerless_confirm() {
            self.drop_episode();
        } else if observation.trade_confirm_open && named_partner {
            self.confirm_modal_step(observation);
        } else if !observation.trade_active() {
            self.confirm_gap_step(observation);
        }
    }

    /// The partner's confirm screen: it starts the transfer when it lands on the
    /// gap tick or the one after it.
    fn confirm_modal_step(&mut self, observation: &AirObservation) {
        // The offer-to-confirm interface swap can post
        // inactive snapshots for a tick before the confirm
        // screen (the flax witness's gap rule,
        // `pair_flax.rs` `confirm_belongs_to_episode`):
        // a confirm on the gap tick or the one after it
        // still belongs to this episode.
        let after_gap = self.confirm_gap_tick.is_none_or(|gap_tick| {
            observation.tick >= gap_tick && observation.tick.saturating_sub(gap_tick) <= 1
        });
        if after_gap {
            self.saw_confirm_with_partner = true;
            self.exchange_stage = MuleExchangeStage::Transfer;
        } else {
            self.drop_episode();
        }
    }

    /// An inactive snapshot before the confirm screen opens the gap tick.
    fn confirm_gap_step(&mut self, observation: &AirObservation) {
        match self.confirm_gap_tick {
            None => self.confirm_gap_tick = Some(observation.tick),
            Some(gap_tick)
                if observation.tick >= gap_tick
                    && observation.tick.saturating_sub(gap_tick) <= 1 => {}
            Some(_) => self.drop_episode(),
        }
    }

    fn advance_transfer(&mut self, observation: &AirObservation) {
        if observation.trade_active() {
            return;
        }
        if self.transfer_close_tick.is_none() {
            self.transfer_close_tick = Some(observation.tick);
        }
        if self.transfer_close_tick != Some(observation.tick) {
            self.drop_episode();
        } else {
            let at_ruins = near(observation.tile, AIR_RUINS, 8);
            self.settle_transfer(observation, at_ruins);
        }
    }

    /// The trade closed on the tick it was first seen closed: book the exchange
    /// when the movement matches the episode at the ruins.
    fn settle_transfer(&mut self, observation: &AirObservation, at_ruins: bool) {
        let flow = ExchangeFlow {
            essence_out: (self.episode_qty - observation.essence_unnoted).max(0),
            essence_in: (observation.essence_unnoted - self.episode_qty).max(0),
            air_out: (self.episode_qty_air - observation.air_runes).max(0),
            air_in: (observation.air_runes - self.episode_qty_air).max(0),
        };
        let completed = at_ruins
            && match self.role {
                MuleRole::Crafter => flow.essence_in > 0 && flow.air_out > 0,
                MuleRole::Mule => flow.essence_out > 0 && flow.air_in > 0,
            };
        if completed {
            self.record_exchange(flow);
            self.drop_episode();
        }
    }

    /// Books a completed exchange in the running totals.
    fn record_exchange(&mut self, flow: ExchangeFlow) {
        if self.role == MuleRole::Mule && self.partner_transfer_events == 1 {
            if self.returned_to_ruins {
                self.second_exchange_after_bank_return = true;
            } else {
                self.second_exchange_before_bank_return = true;
            }
        }
        self.transferred_out += flow.essence_out;
        self.transferred_in += flow.essence_in;
        self.air_transferred_out += flow.air_out;
        self.air_transferred_in += flow.air_in;
        self.partner_transfer_events = self.partner_transfer_events.saturating_add(1);
        if self.role == MuleRole::Crafter {
            self.craft_input_from_exchange = self
                .craft_input_from_exchange
                .saturating_add(flow.essence_in);
        }
    }

    /// The crafter's runecraft work, or the reset of it when the craft expires.
    fn note_runecraft(&mut self, observation: &AirObservation, prev: &MulePrevious) {
        let expire_craft = !observation.ingame
            || self.mixed_identity
            || self.saw_wrong_partner
            || observation.bank_open;
        if self.role == MuleRole::Crafter {
            observe_runecraft_work(
                observation,
                RunecraftPrior {
                    essence: prev.essence,
                    air: prev.air,
                    xp: prev.xp,
                },
                expire_craft,
                CraftCounters {
                    input_from_exchange: &mut self.craft_input_from_exchange,
                    consumed: &mut self.craft_consumed,
                    xp_at_consume: &mut self.craft_xp_at_consume,
                    air_at_consume: &mut self.craft_air_at_consume,
                    from_exchange: &mut self.craft_from_exchange,
                    craft_events: &mut self.craft_events,
                    post_exchange_craft_events: &mut self.post_exchange_craft_events,
                },
                self.partner_transfer_events,
            );
        } else if expire_craft {
            self.reset_craft();
        }
    }

    fn note_peaks(&mut self, observation: &AirObservation) {
        self.peak_essence = self.peak_essence.max(observation.essence_unnoted);
        self.peak_air = self.peak_air.max(observation.air_runes);
        self.min_essence_after_start = self
            .min_essence_after_start
            .min(observation.essence_unnoted);
    }

    /// A loaded bank seen at Falador East.
    fn note_bank_sightings(&mut self, observation: &AirObservation) {
        if observation.bank_open && observation.bank_loaded {
            self.saw_bank_open_loaded = true;
            if near(observation.tile, FALADOR_EAST, 8) {
                self.saw_bank_at_falador = true;
            }
        }
    }

    /// The mule's restock: withdrawing the crafter's essence at Falador East
    /// after the first exchange, depositing the received air, and returning to
    /// the ruins.
    fn note_restock(&mut self, observation: &AirObservation, essence_in: i32, air_out: i32) {
        if self.role == MuleRole::Mule
            && self.partner_transfer_events == 1
            && self.deposited_received_air
            && observation.bank_open
            && observation.bank_loaded
            && near(observation.tile, FALADOR_EAST, 8)
            && essence_in > 0
        {
            self.restock_withdraw = true;
        }
        if self.role == MuleRole::Mule
            && self.partner_transfer_events == 1
            && !self.deposited_received_air
            && observation.bank_open
            && observation.bank_loaded
            && near(observation.tile, FALADOR_EAST, 8)
            && air_out > 0
        {
            self.deposited_received_air = true;
        }
        if self.role == MuleRole::Mule
            && self.partner_transfer_events == 1
            && self.restock_withdraw
            && !observation.trade_active()
            && observation.essence_unnoted > 0
            && near(observation.tile, AIR_RUINS, 8)
        {
            self.returned_to_ruins = true;
        }
    }
}
