//! Economy family adapters. Native shop, production, dialogue, duel and
//! partner policies consume borrowed scene facts. The isolate owns the
//! callback order, pending interrupts and clock for each row.

pub mod dialog;
pub mod duel;
pub mod fire;
pub mod js;
pub mod production;
pub mod scene;
pub mod shop;
pub mod trade;

use crate::task::Tick;
use scene::Scene;
use serde_json::Value;
use std::convert::Infallible;

/// What one family step decided ([`crate::task::Tick`] without a carried
/// throw).
pub type Poll<T> = Tick<T, Infallible>;

/// A synchronous callback ended the row; the core returns at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ended;

/// A stepping row as the economy cores see it: the travel host plus the
/// posted scene and the isolate services only these families read.
pub trait Host: crate::travel::Host {
    /// Read the posted scene.
    fn scene(&self, read: &mut dyn FnMut(&dyn Scene));
    /// Call the callback at `hook` now (frozen synchronous `log(...)`);
    /// promises are never awaited.
    fn ask(&mut self, hook: usize, args: &[Value]) -> Result<Value, Ended>;
    /// How many posts so far carried the cooperative interrupt.
    fn pending_posts(&self) -> u64;
    /// Whether a posted npc named `npc` stands where it can be talked to.
    fn npc_talkable(&self, npc: &str) -> bool;
}

/// Read the posted scene through `host`.
pub fn with_scene<R>(host: &dyn Host, read: impl FnOnce(&dyn Scene) -> R) -> R {
    let mut read = Some(read);
    let mut out = None;
    host.scene(&mut |scene| {
        let read = read.take().expect("the scene read runs once");
        out = Some(read(scene));
    });
    out.expect("the host did not lend its scene")
}
