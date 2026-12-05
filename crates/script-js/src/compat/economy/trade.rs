//! The `trade` and `partner-trade` rows over [`script::economy::trade`].

use crate::compat::economy_host::replied;
use crate::compat::task_host::begin;
use crate::machine::{Begin, Cx, Family, Step};
use script::economy::trade::{self, drive};
use serde_json::Value;

/// One frozen `Trade` call ([`trade::Trade`]).
pub(crate) struct Trade(trade::Trade);

impl Family for Trade {
    const NAME: &'static str = "trade";
    /// A new trade call replaces the one in flight.
    const EXCLUSIVE: bool = true;
    const CALLBACKS: &'static [&'static str] = &["pick"];
    /// `pick` runs in the caller's tick, like the frozen `find(pick)`.
    const KICK_ON_START: bool = true;
    /// Frozen `matches.find(pick)` does not await: a promise is truthy.
    const SYNC_HOOKS: &'static [usize] = &[trade::PICK];
    type Args = trade::TradeArgs;
    type Output = Value;

    fn begin(args: Self::Args, cx: &mut Cx<'_>) -> Begin<Self> {
        begin(trade::Trade::begin(args, cx), Self)
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        replied(cx, |cx, reply| self.0.step(cx, reply))
    }
}

/// One frozen `driveActivePartnerTrade` iteration ([`drive::PartnerTrade`]).
pub(crate) struct PartnerTrade(drive::PartnerTrade);

impl Family for PartnerTrade {
    const NAME: &'static str = "partner-trade";
    /// One trade screen: a new call replaces the one in flight.
    const EXCLUSIVE: bool = true;
    const CALLBACKS: &'static [&'static str] = &[
        "productNamesToOffer",
        "inventoryMetric",
        "myOfferReady",
        "theirProductMatch",
        "setStatus",
        "log",
        "onMissingPartner",
        "receiverCanAccept",
        "onComplete",
        "onDecline",
        "baseline",
    ];
    /// Every callback in the frozen iteration is synchronous.
    const SYNC_HOOKS: &'static [usize] = &[
        drive::hook::NAMES,
        drive::hook::METRIC,
        drive::hook::READY,
        drive::hook::MATCH,
        drive::hook::SET_STATUS,
        drive::hook::LOG,
        drive::hook::ON_MISSING,
        drive::hook::GATE,
        drive::hook::ON_COMPLETE,
        drive::hook::ON_DECLINE,
        drive::hook::BASELINE,
    ];
    /// The frozen iteration's synchronous stretch runs in the caller's turn.
    const KICK_ON_START: bool = true;
    type Args = drive::PartnerTradeArgs;
    /// Always void: outcomes reach the caller through its callbacks.
    type Output = Value;

    fn begin(args: Self::Args, _cx: &mut Cx<'_>) -> Begin<Self> {
        Begin::Run(Self(drive::PartnerTrade::new(args)))
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        replied(cx, |cx, reply| self.0.step(cx, reply))
    }
}
