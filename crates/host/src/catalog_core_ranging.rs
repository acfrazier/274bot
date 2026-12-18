//! RangingGuild family observers. Qualifies post-Start work only; seeded
//! tickets or arrows cannot satisfy a spend, payout, or shop-then-bank.

use crate::catalog_core::catalog_tile;
use scenario::catalog_constants as shared;
use serde::Serialize;

use super::{catalog_item_id, near, Observation};

/// Selected 289 `obj.pack` / `289.json` `archery_ticket`.
pub use scenario::catalog_constants::ARCHERY_TICKET_ID;
/// Packed `varp.pack`: `156=targetcount`.
pub use scenario::catalog_constants::VARP_TARGET_COUNT;
/// Packed `varp.pack`: `157=targetscore`.
pub const VARP_TARGET_SCORE: i32 = 157;
/// Packed `varp.pack`: `158=targethit`.
pub const VARP_TARGET_HIT: i32 = 158;
/// `RangingGuildLogic` / `competition_judge.rs2`.
pub use scenario::catalog_constants::ENTRY_FEE;
/// Frozen live `RANGED = 70`. Door needs 40; Magic shortbow needs 50.
pub use scenario::catalog_constants::RANGED_LIVE;
/// Frozen live / Logic / `tickets_shop:com_90`.
pub use scenario::catalog_constants::{RUNE_ARROWS_PER_TRADE, TICKETS_PER_TRADE};
/// Logic `STAND` / live `--phase round` seat.
pub const RANGING_GUILD_STAND: (i32, i32, i32) = catalog_tile(shared::RANGING_GUILD_STAND);
/// Logic `MERCHANT_STAND` / live `--phase redeem` seat.
pub const RANGING_GUILD_MERCHANT_STAND: (i32, i32, i32) =
    catalog_tile(shared::RANGING_GUILD_MERCHANT_STAND);
/// Logic `SEERS_BANK` / live `--phase full` booth stand. Live `teleTo` r6.
pub const RANGING_GUILD_SEERS_BANK: (i32, i32, i32) =
    catalog_tile(shared::RANGING_GUILD_SEERS_BANK);
/// Live `--phase full` `teleTo(SEERS_BANK, 6)` and Fire Camelot Seers radius.
pub const SEERS_BANK_RADIUS: i32 = 6;
/// Live full `coinsPerTrip` / two-round funding. Bank withdraw-X target.
pub use scenario::catalog_constants::COINS_PER_TRIP;
/// Live `--phase full` seeds `TICKETS_PER_TRADE - 1` so redeem is not first.
pub use scenario::catalog_constants::SEED_KEEP_TICKETS;
/// Logic `TARGET_RESULT_MODAL` / selected-289 `interface.pack`. Not the
/// ticket shop (`4461`) and not a bank root.
pub const TARGET_RESULT_MODAL: i32 = 446;
/// Frozen live `--phase full` / `rangingguild-live.ts` `minutes` default.
pub const RANGING_GUILD_FULL_MINUTES: u64 = 15;
/// `RangingGuild.bank()` `this.stop('out of coins, …')` needle. Live full
/// requires `runner==='stopped'` and `/out of coins/` on the stop reason.
pub const RANGING_GUILD_FULL_STOP_NEEDLE: &str = "out of coins";

/// Ordered fee, shot, payout reset, ticket gain, then a further enter.
#[derive(Debug, Clone, Default, Serialize)]
pub struct RangingGuildRoundCycle {
    pub paid: bool,
    pub started: bool,
    pub progressed: bool,
    pub reset: bool,
    pub paid_out: bool,
    pub further: bool,
}

impl RangingGuildRoundCycle {
    pub fn observe(&mut self, baseline: &Observation, now: &Observation) {
        let coins_spent = baseline
            .item_id(catalog_item_id("coins"))
            .saturating_sub(now.inventory_count("coins"));
        let count = now.varp(VARP_TARGET_COUNT);
        let score = now.varp(VARP_TARGET_SCORE);
        self.paid |= coins_spent >= ENTRY_FEE && count >= 1;
        if !self.paid {
            return;
        }
        self.started |= count >= 1;
        if !self.started {
            return;
        }
        self.progressed |= count >= 2
            || score > baseline.varp(VARP_TARGET_SCORE)
            || now.skill_xp("ranged") > baseline.skill_xp("ranged");
        if !self.progressed {
            return;
        }
        self.reset |= count == 0;
        if !self.reset {
            return;
        }
        self.paid_out |= now.item_id(ARCHERY_TICKET_ID) > baseline.item_id(ARCHERY_TICKET_ID);
        if !self.paid_out {
            return;
        }
        self.further |= coins_spent >= ENTRY_FEE * 2 && count >= 1;
    }

    pub fn qualified(&self) -> bool {
        self.further
    }
}

/// Seeded-ticket spend plus a resulting rune-arrow gain. Not an earned round.
#[derive(Debug, Clone, Default, Serialize)]
pub struct RangingGuildRedeemCycle {
    pub spent: bool,
    pub received: bool,
}

impl RangingGuildRedeemCycle {
    pub fn observe(&mut self, baseline: &Observation, now: &Observation) {
        let tickets_spent = baseline
            .item_id(ARCHERY_TICKET_ID)
            .saturating_sub(now.item_id(ARCHERY_TICKET_ID));
        let arrows_gained = now
            .item_id(catalog_item_id("rune_arrow"))
            .saturating_sub(baseline.inventory_count("rune_arrow"));
        self.spent |= tickets_spent >= TICKETS_PER_TRADE;
        self.received |= arrows_gained >= RUNE_ARROWS_PER_TRADE;
    }

    pub fn qualified(&self) -> bool {
        self.spent && self.received
    }
}

pub fn ranging_guild_round_baseline_ready(baseline: &Observation) -> bool {
    super::near(baseline.tile, RANGING_GUILD_STAND, 2)
        && baseline.level("ranged") >= RANGED_LIVE
        && baseline.effective_level("ranged") >= RANGED_LIVE
        && baseline.inventory_count("magic_shortbow") >= 1
        && baseline.inventory_count("coins") >= ENTRY_FEE * 2
        && baseline.item_id(ARCHERY_TICKET_ID) == 0
        && baseline.inventory_count("rune_arrow") == 0
        && baseline.varp(VARP_TARGET_COUNT) == 0
}

pub fn ranging_guild_redeem_baseline_ready(baseline: &Observation) -> bool {
    super::near(baseline.tile, RANGING_GUILD_MERCHANT_STAND, 3)
        && baseline.level("ranged") >= RANGED_LIVE
        && baseline.effective_level("ranged") >= RANGED_LIVE
        && baseline.inventory_count("magic_shortbow") >= 1
        && baseline.item_id(ARCHERY_TICKET_ID) >= TICKETS_PER_TRADE
        && baseline.inventory_count("rune_arrow") == 0
}

/// Seers KEEP deposit, coin withdraw-X, close, STAND return, then a real fee.
/// Seeded tickets/arrows are setup, not earned gold.
#[derive(Debug, Clone, Default, Serialize)]
pub struct RangingGuildBankCycle {
    pub deposited: bool,
    pub coin_withdrawn: bool,
    pub closed: bool,
    pub returned: bool,
    pub further: bool,
    pub wrong_bank: bool,
    pub banked: Option<Observation>,
    pub coins_at_withdraw: i32,
}

impl RangingGuildBankCycle {
    fn keep_held(baseline: &Observation, now: &Observation) -> bool {
        now.item_id(ARCHERY_TICKET_ID) >= baseline.item_id(ARCHERY_TICKET_ID)
    }

    pub fn observe(&mut self, baseline: &Observation, now: &Observation) {
        let open = now.bank_open && now.bank_loaded;
        let at_seers = near(now.tile, RANGING_GUILD_SEERS_BANK, SEERS_BANK_RADIUS);
        if open && !at_seers {
            self.wrong_bank = true;
        }
        let deposited_now = open
            && at_seers
            && now.bank_generation > baseline.bank_generation
            && now.inventory_count("rune_arrow") == 0
            && now.bank_count("rune_arrow") > baseline.bank_count("rune_arrow")
            && Self::keep_held(baseline, now);
        if self.banked.is_none() && deposited_now {
            self.deposited = true;
            self.banked = Some(now.clone());
            if now.inventory_count("coins") > baseline.inventory_count("coins") {
                self.coin_withdrawn = true;
                self.coins_at_withdraw = now.inventory_count("coins");
            }
        }
        if let Some(banked) = &self.banked {
            if open && now.bank_generation == banked.bank_generation {
                let from_bank = now.bank_count("coins") < banked.bank_count("coins")
                    || now.inventory_count("coins") > banked.inventory_count("coins")
                    || banked.inventory_count("coins") > baseline.inventory_count("coins");
                if now.inventory_count("coins") > baseline.inventory_count("coins") && from_bank {
                    self.coin_withdrawn = true;
                    self.coins_at_withdraw =
                        self.coins_at_withdraw.max(now.inventory_count("coins"));
                }
            }
            self.closed |=
                !now.bank_open && !now.bank_loaded && now.bank_generation > banked.bank_generation;
        }
        if self.closed {
            self.returned |= !now.bank_open && near(now.tile, RANGING_GUILD_STAND, 2);
            if self.returned {
                self.further |= self.coin_withdrawn
                    && self.coins_at_withdraw >= ENTRY_FEE
                    && now.inventory_count("coins") + ENTRY_FEE <= self.coins_at_withdraw
                    && now.varp(VARP_TARGET_COUNT) >= 1;
            }
        }
    }

    pub fn qualified(&self) -> bool {
        self.deposited
            && self.coin_withdrawn
            && self.closed
            && self.returned
            && self.further
            && !self.wrong_bank
    }
}

pub fn ranging_guild_bank_baseline_ready(baseline: &Observation) -> bool {
    near(baseline.tile, RANGING_GUILD_SEERS_BANK, SEERS_BANK_RADIUS)
        && baseline.level("ranged") >= RANGED_LIVE
        && baseline.effective_level("ranged") >= RANGED_LIVE
        && baseline.item_id(ARCHERY_TICKET_ID) == SEED_KEEP_TICKETS
        && baseline.inventory_count("rune_arrow") == RUNE_ARROWS_PER_TRADE
        && baseline.inventory_count("coins") == 0
        && baseline.inventory_count("magic_shortbow") == 0
        && baseline.equipment_id(catalog_item_id("magic_shortbow")) == 0
        && baseline.varp(VARP_TARGET_COUNT) == 0
}

/// Live `--phase full`: shop-bought rune arrows then the same stack banked,
/// target-result modal 446 opened/closed with later script work, and an
/// honest `out of coins` ScriptRunner.stop. Seeded tickets are not a buy;
/// seeded arrows are not shop-earned; bank close is not a result-modal close.
#[derive(Debug, Clone, Default, Serialize)]
pub struct RangingGuildFullCycle {
    pub tickets_peak: i32,
    pub bought: bool,
    pub bought_arrows: i32,
    pub banked_bought: bool,
    pub result_opened: bool,
    pub result_closed: bool,
    pub continued: bool,
    pub result_count: i32,
    pub empty_coins: bool,
    pub stopped: Option<script::ScriptLifecycleReceipt>,
    pub wrong_bank: bool,
}

impl RangingGuildFullCycle {
    pub fn observe(&mut self, baseline: &Observation, now: &Observation) {
        let tickets = now.item_id(ARCHERY_TICKET_ID);
        let arrows = now.inventory_count("rune_arrow");
        let coins = now.inventory_count("coins");
        let count = now.varp(VARP_TARGET_COUNT);
        self.tickets_peak = self.tickets_peak.max(tickets);

        let open = now.bank_open && now.bank_loaded;
        let at_seers = near(now.tile, RANGING_GUILD_SEERS_BANK, SEERS_BANK_RADIUS);
        if open && !at_seers {
            self.wrong_bank = true;
        }

        if !self.bought
            && self.tickets_peak >= TICKETS_PER_TRADE
            && self.tickets_peak.saturating_sub(tickets) >= TICKETS_PER_TRADE
            && arrows.saturating_sub(baseline.inventory_count("rune_arrow"))
                >= RUNE_ARROWS_PER_TRADE
        {
            self.bought = true;
            self.bought_arrows = arrows.saturating_sub(baseline.inventory_count("rune_arrow"));
        }

        if self.bought
            && !self.banked_bought
            && open
            && at_seers
            && now.bank_generation > baseline.bank_generation
            && arrows == 0
            && now.bank_count("rune_arrow") >= self.bought_arrows
            && now.bank_count("rune_arrow") > baseline.bank_count("rune_arrow")
        {
            self.banked_bought = true;
        }

        if now.main_modal == TARGET_RESULT_MODAL {
            self.result_opened = true;
            self.result_count = count;
        }
        if self.result_opened && now.main_modal != TARGET_RESULT_MODAL {
            self.result_closed = true;
        }
        if self.result_closed {
            self.continued |= count > self.result_count || (self.result_count >= 1 && count == 0);
        }

        self.empty_coins |= coins < ENTRY_FEE && tickets < TICKETS_PER_TRADE;
    }

    pub fn observe_script_lifecycle(&mut self, receipt: script::ScriptLifecycleReceipt) {
        if self.banked_bought
            && self.empty_coins
            && receipt.runtime_generation > 0
            && receipt.state == script::ScriptTerminalState::Stopped
            && receipt.reason.contains(RANGING_GUILD_FULL_STOP_NEEDLE)
        {
            self.stopped = Some(receipt);
        }
    }

    pub fn qualified(&self) -> bool {
        self.bought
            && self.banked_bought
            && self.result_opened
            && self.result_closed
            && self.continued
            && self.empty_coins
            && self.stopped.is_some()
            && !self.wrong_bank
    }
}

/// Live `--phase full` Seers seat: KEEP tickets one short of a trade, no
/// pack/shop arrows, no pack coins/bow. Seeded 50 arrows belong to bank.
pub fn ranging_guild_full_baseline_ready(baseline: &Observation) -> bool {
    near(baseline.tile, RANGING_GUILD_SEERS_BANK, SEERS_BANK_RADIUS)
        && baseline.level("ranged") >= RANGED_LIVE
        && baseline.effective_level("ranged") >= RANGED_LIVE
        && baseline.item_id(ARCHERY_TICKET_ID) == SEED_KEEP_TICKETS
        && baseline.inventory_count("rune_arrow") == 0
        && baseline.bank_count("rune_arrow") == 0
        && baseline.inventory_count("coins") == 0
        && baseline.inventory_count("magic_shortbow") == 0
        && baseline.equipment_id(catalog_item_id("magic_shortbow")) == 0
        && baseline.varp(VARP_TARGET_COUNT) == 0
}
