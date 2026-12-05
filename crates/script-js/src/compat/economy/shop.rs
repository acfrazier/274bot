//! The `shop` row over [`script::economy::shop`].

use crate::compat::economy_host::replied;
use crate::compat::task_host::begin;
use crate::machine::{Begin, Cx, Family, Step};
use script::economy::shop;
use script::interact::InteractReq;
use serde_json::Value;

/// Frozen `Shop.open`/`buy`/`sell`/`sellAll`/`close` ([`shop::Shop`]).
pub(crate) struct Shop(shop::Shop);

impl Family for Shop {
    const NAME: &'static str = "shop";
    /// A new shop call replaces the one in flight.
    const EXCLUSIVE: bool = true;
    const SNAPSHOT_SENSITIVE: bool = true;
    const CALLBACKS: &'static [&'static str] = &["pick"];
    /// `pick` runs in the caller's tick, like the frozen `find(pick)`.
    const KICK_ON_START: bool = true;
    /// Frozen `matches.find(pick)` does not await: a promise is truthy.
    const SYNC_HOOKS: &'static [usize] = &[shop::PICK];
    type Args = shop::ShopArgs;
    type Output = Value;

    fn begin(args: Self::Args, cx: &mut Cx<'_>) -> Begin<Self> {
        begin(shop::Shop::begin(args, cx), Self)
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        replied(cx, |cx, reply| self.0.step(cx, reply))
    }

    fn snapshot_step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        replied(cx, |cx, reply| self.0.snapshot_step(cx, reply))
    }

    /// The nav walk to an unreachable keeper is stopped when the call ends
    /// early.
    fn release(&self) -> Option<InteractReq> {
        self.0.release()
    }
}
