//! The `bank_magic` row over [`script::bank::magic::BankMagic`]: one row runs
//! each async `BankMagicBot` method; the hooks the shim passes
//! (`shim/bank_magic_bot.js`) only forward to the existing bank, walking,
//! equipment and execution operations. The synchronous parts live in
//! `materialize/bank_magic_v8.rs`.

use crate::compat::task_host;
use crate::machine::{Begin, Cx, Family, Step};
use crate::scene::selected_data::selected_data;
use script::bank::magic::{self, Args};
use serde_json::Value;

pub(crate) use script::bank::magic::{FIRE_STAFF, NATURE_RUNE};

/// `FIRE_STAVES` on this isolate's selected content.
pub(crate) fn fire_staves() -> Vec<String> {
    magic::fire_staves(selected_data().as_deref())
}

pub(crate) struct BankMagic(magic::BankMagic);

impl Family for BankMagic {
    const NAME: &'static str = "bank_magic";
    const CALLBACKS: &'static [&'static str] = magic::CALLBACKS;
    const SYNC_HOOKS: &'static [usize] = magic::SYNC_HOOKS;
    /// The frozen async method's synchronous prefix (its reads, the first
    /// bank call) runs in the caller's turn.
    const KICK_ON_START: bool = true;
    type Args = Args;
    type Output = Value;

    fn begin(args: Args, _cx: &mut Cx<'_>) -> Begin<Self> {
        task_host::begin(magic::BankMagic::begin(args), Self)
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        task_host::step(self.0.step(cx, selected_data))
    }
}
