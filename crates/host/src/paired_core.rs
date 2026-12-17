//! Shared paired full-cycle witness used by the existing paired harness and
//! the opt-in headed pair-watch bridge.
//!
//! This is proof infrastructure, not a second gameplay engine. Headed pair
//! cells are Air, Mule, Flax, and Duel. Duel counterpart identity is native
//! witness-owned; Duel settings carry Train-mode schema defaults, including
//! the helper mode's inert empty partner field.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use api::game_data::{DuelControls, SelectedGameData};
use api::snapshot::{GameSnapshot, ItemView, WidgetView};
use client_adapter::util::JString;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
#[path = "pair_case.rs"]
mod case;
pub use case::*;
#[path = "pair_runecraft.rs"]
mod runecraft;
pub use runecraft::*;
#[path = "pair_air.rs"]
mod air;
pub use air::*;
#[path = "pair_mule.rs"]
mod mule;
pub use mule::*;
#[path = "pair_flax.rs"]
mod flax;
pub use flax::*;
#[path = "pair_duel.rs"]
mod duel;
pub use duel::*;
#[path = "pair_watch.rs"]
mod watch;
pub use watch::*;

/// The episode quantity and confirm reset a trade bind starts from.
pub(crate) fn bind_episode_common(
    latest: Option<&AirObservation>,
    observation: &AirObservation,
    episode_qty: &mut i32,
    confirm_gap_tick: &mut Option<u32>,
    transfer_close_tick: &mut Option<u32>,
) {
    let mine_stale = latest.is_some_and(|prev| {
        !prev.trade_offer_open
            && prev.trade_mine_essence == observation.trade_mine_essence
            && observation.trade_mine_essence > 0
    });
    let authoritative_mine = observation.trade_offer_open && !mine_stale;
    *episode_qty = observation.essence_unnoted
        + if authoritative_mine {
            observation.trade_mine_essence
        } else {
            0
        };
    *confirm_gap_tick = None;
    *transfer_close_tick = None;
}

/// One `PAIR_TRADE_EDGE` line when a trade edge changed under `BOT_DEBUG`.
pub(crate) fn debug_trade_edge<S: PartialEq + std::fmt::Debug>(
    actor: &str,
    previous: &Option<AirObservation>,
    observation: &AirObservation,
    stage_before: S,
    stage_after: S,
) {
    if std::env::var_os("BOT_DEBUG").is_none() {
        return;
    }
    let changed = previous.as_ref().is_none_or(|prev| {
        prev.trade_offer_open != observation.trade_offer_open
            || prev.trade_confirm_open != observation.trade_confirm_open
            || prev.trade_partner != observation.trade_partner
            || prev.trade_accept_id != observation.trade_accept_id
            || stage_before != stage_after
    });
    if changed {
        api::host_log!(
            stderr;
            api::hostlog::Category::InteractTrace,
            api::hostlog::Level::Info,
            "PAIR_TRADE_EDGE actor={actor} tick={} offer={} confirm={} partner={} accept_id={} held_ess={} held_air={} stage={stage_before:?}->{stage_after:?}",
            observation.tick,
            observation.trade_offer_open,
            observation.trade_confirm_open,
            observation.trade_partner.as_deref().unwrap_or("<none>"),
            observation.trade_accept_id,
            observation.essence_unnoted,
            observation.air_runes,
        );
    }
}

/// A named trade partner other than the expected counterpart marks the slot.
pub(crate) fn note_wrong_partner_common(
    active: bool,
    partner: Option<&str>,
    expected: &str,
    saw: &mut bool,
) {
    if flax::names_wrong_partner(active, partner, expected) {
        *saw = true;
    }
}

pub fn pair_settings(
    case: PairCase,
    schema: &[script::SettingDef],
    slot_index: usize,
    _self_name: &str,
    partner: &str,
) -> Result<Map<String, Value>, String> {
    let partner = JString::to_screen_name(partner);
    let partner = partner.as_str();
    match (case, slot_index) {
        (PairCase::Air, 0) => Ok(air_settings(schema, AirRole::Master, partner)),
        (PairCase::Air, 1) => Ok(air_settings(schema, AirRole::Runner, partner)),
        (PairCase::Mule, 0) => Ok(mule_settings(schema, MuleRole::Crafter, partner)),
        (PairCase::Mule, 1) => Ok(mule_settings(schema, MuleRole::Mule, partner)),
        (PairCase::Flax, 0) => Ok(flax_settings(schema, FlaxRole::Runner, partner)),
        (PairCase::Flax, 1) => Ok(flax_settings(schema, FlaxRole::Spinner, partner)),
        (PairCase::Duel, _) => Ok(duel_settings(schema)),
        _ => Err(format!(
            "pair settings require two headed slots for {case:?}, got index {slot_index}"
        )),
    }
}
