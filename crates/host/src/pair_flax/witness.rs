use super::*;

#[derive(Debug, Clone, Serialize)]
pub struct FlaxPairWitness {
    pub runner: FlaxSlotRecord,
    pub spinner: FlaxSlotRecord,
}

impl FlaxPairWitness {
    pub fn qualify_supported(&self) -> Result<FlaxClaim, String> {
        self.qualify_common()?;
        self.qualify_offers()?;
        self.qualify_transfer_counts()?;
        self.qualify_exchange_conservation()?;
        Ok(FlaxClaim::FirstFlaxTransfer)
    }

    /// Both actors saw the offer and confirm phases with the partner.
    fn qualify_offers(&self) -> Result<(), String> {
        if !self.runner.saw_offer_with_partner || !self.spinner.saw_offer_with_partner {
            return Err("one-sided confirmation: both actors never observed the offer phase with the partner".into());
        }
        if !self.runner.saw_confirm_with_partner || !self.spinner.saw_confirm_with_partner {
            return Err("one-sided confirmation: both actors never observed the confirm phase with the partner".into());
        }
        Ok(())
    }

    /// Each side recorded a transfer right after a confirmed trade, and the
    /// runner's flax left the pack and reached the spinner.
    fn qualify_transfer_counts(&self) -> Result<(), String> {
        if self.runner.partner_transfer_events == 0 || self.spinner.partner_transfer_events == 0 {
            return Err(
                "missing conservation: no flax transfer immediately followed a confirmed counterpart trade"
                    .into(),
            );
        }
        if self.runner.transferred_out <= 0 {
            return Err("missing conservation: runner flax 1779 did not leave the pack".into());
        }
        if self.spinner.transferred_in <= 0 {
            return Err("missing conservation: spinner did not receive flax 1779".into());
        }
        Ok(())
    }

    /// Every bound delivery the runner sent is received, quantity for quantity.
    fn qualify_exchange_conservation(&self) -> Result<(), String> {
        if self.runner.exchange_outcomes.len() != self.spinner.exchange_incomes.len() {
            return Err(format!(
                "missing conservation: runner has {} bound deliveries, spinner has {}",
                self.runner.exchange_outcomes.len(),
                self.spinner.exchange_incomes.len()
            ));
        }
        for (index, (sent, received)) in self
            .runner
            .exchange_outcomes
            .iter()
            .zip(&self.spinner.exchange_incomes)
            .enumerate()
        {
            if sent != received {
                return Err(format!(
                    "missing conservation: exchange {} runner sent {sent} flax 1779, spinner received {received}",
                    index + 1
                ));
            }
        }
        if self.runner.transferred_out != self.spinner.transferred_in {
            return Err(format!(
                "missing conservation: runner sent {} flax 1779, spinner received {}",
                self.runner.transferred_out, self.spinner.transferred_in
            ));
        }
        Ok(())
    }

    pub fn qualify_full_cycle(&self) -> Result<FlaxClaim, String> {
        if self.spinner.bank_deposit_unlinked_to_first_transfer && !self.spinner.deposited_strings {
            return Err("bank observed but unlinked prior transfer: spinner physically deposited strings at Seers before a bilateral flax delivery was proven".into());
        }
        self.qualify_supported()?;
        self.qualify_before_bank_return()?;
        self.qualify_bank_deposit()?;
        self.qualify_second_delivery()?;
        Ok(FlaxClaim::SpinBankSecondDelivery)
    }

    /// The spinner's string and XP gains came from fresh spins after Start, and
    /// no second delivery preceded the bank return.
    fn qualify_before_bank_return(&self) -> Result<(), String> {
        if self.spinner.second_delivery_before_bank_return {
            return Err("no further work for full-cycle claims: second delivery occurred before spinner bank deposit/return".into());
        }
        if self.spinner.string_from_script <= 0 || self.spinner.xp_from_script <= 0 {
            return Err(
                "seed-only inventory/XP: spinner bow string 1777 / Crafting XP did not increase after Start"
                    .into(),
            );
        }
        if self.spinner.spin_events == 0 {
            return Err(
                "no fresh post-transfer work: seeded strings cannot qualify Make-X conversion"
                    .into(),
            );
        }
        Ok(())
    }

    /// The spinner opened a loaded bank at Seers, deposited spun strings there,
    /// and returned to the meet.
    fn qualify_bank_deposit(&self) -> Result<(), String> {
        if !self.spinner.saw_bank_at_seers {
            return Err("no physical bank observation: spinner never opened a loaded bank at Seers after the first spin".into());
        }
        if !self.spinner.deposited_strings
            || !self.spinner.saw_bank_open_loaded
            || !self.spinner.physical_string_deposit_observed
        {
            return Err(
                "bank observed but no linked string deposit: spinner did not physically deposit spun strings at Seers after the first transfer"
                    .into(),
            );
        }
        if !self.spinner.returned_to_meet {
            return Err(
                "no further work for full-cycle claims: spinner did not return to the meet after deposit"
                    .into(),
            );
        }
        Ok(())
    }

    /// A second delivery happened after the spinner's bank return.
    fn qualify_second_delivery(&self) -> Result<(), String> {
        if self.runner.partner_transfer_events < 2
            || self.spinner.partner_transfer_events < 2
            || !self.spinner.second_delivery_after_bank_return
        {
            return Err("no further work for full-cycle claims: no second flax delivery after spinner bank return".into());
        }
        Ok(())
    }

    fn qualify_common(&self) -> Result<(), String> {
        self.qualify_roles_and_identity()?;
        self.qualify_post_start_and_partner()?;
        self.qualify_seed_baseline()
    }

    /// The slots are a Runner and a Spinner on distinct accounts, with identity
    /// and session observed throughout.
    fn qualify_roles_and_identity(&self) -> Result<(), String> {
        if self.runner.role != FlaxRole::Runner || self.spinner.role != FlaxRole::Spinner {
            return Err("fixture miss: both Runner is not a Runner+Spinner pair".into());
        }
        if account_identity_eq(&self.runner.account, &self.spinner.account) {
            return Err("mixed identities: runner and spinner share one account".into());
        }
        if self.runner.mixed_identity || self.spinner.mixed_identity {
            return Err("mixed identities: published player did not match the minted slot".into());
        }
        if self.runner.identity_unverified || self.spinner.identity_unverified {
            return Err(
                "stale identity: local player identity was absent during pair observations".into(),
            );
        }
        if self.runner.session_mismatch || self.spinner.session_mismatch {
            return Err(
                "stale session identity: pair observations crossed the prepared client session"
                    .into(),
            );
        }
        Ok(())
    }

    /// Both slots observed the game after Start, and each names the minted counterpart.
    fn qualify_post_start_and_partner(&self) -> Result<(), String> {
        if self.runner.post_start == 0 || self.spinner.post_start == 0 {
            return Err("queued-only success: no post-Start observations".into());
        }
        if self.runner.saw_wrong_partner || self.spinner.saw_wrong_partner {
            return Err("wrong partner: trade header was not the minted counterpart".into());
        }
        if !account_identity_eq(&self.runner.partner, &self.spinner.expected_player)
            || !account_identity_eq(&self.spinner.partner, &self.runner.expected_player)
        {
            return Err("wrong partner: configured partner is not the minted counterpart".into());
        }
        Ok(())
    }

    /// The baselines hold no bow string and no flax, so the gains are from Start.
    fn qualify_seed_baseline(&self) -> Result<(), String> {
        if self.runner.baseline.bow_string > 0 || self.spinner.baseline.bow_string > 0 {
            return Err("seed-only inventory/XP: baseline already held bow string 1777".into());
        }
        if self.runner.baseline.flax > 0 || self.spinner.baseline.flax > 0 {
            return Err("seed-only inventory/XP: baseline already held flax 1779".into());
        }
        Ok(())
    }
}
