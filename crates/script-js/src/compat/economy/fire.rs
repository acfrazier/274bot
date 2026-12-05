//! The fire rows over [`script::economy::fire`], and its row-less service
//! ops.

use crate::compat::economy_host::{scene_lens, settle};
use crate::compat::task_host::begin;
use crate::machine::{Begin, Cx, Family, Step};
use script::economy::fire;
use serde_json::Value;

/// Frozen `lightFire` ([`fire::LightFire`]).
pub(crate) struct LightFire(fire::LightFire);

impl Family for LightFire {
    const NAME: &'static str = "light-fire";
    /// A new light replaces the one in flight.
    const EXCLUSIVE: bool = true;
    type Args = fire::LightArgs;
    /// The frozen verdict: `lit`, `blocked` or `stalled`.
    type Output = &'static str;

    fn begin(args: Self::Args, cx: &mut Cx<'_>) -> Begin<Self> {
        begin(fire::LightFire::begin(args, cx), Self)
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<&'static str> {
        settle(self.0.step(cx))
    }
}

/// Frozen `waitForFireSpace` ([`fire::WaitForFireSpace`]).
pub(crate) struct WaitForFireSpace(fire::WaitForFireSpace);

impl Family for WaitForFireSpace {
    const NAME: &'static str = "wait-for-fire-space";
    type Args = fire::FireSpaceArgs;
    type Output = Value;

    fn begin(args: Self::Args, cx: &mut Cx<'_>) -> Begin<Self> {
        begin(fire::WaitForFireSpace::begin(args, cx), Self)
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        settle(self.0.step(cx))
    }
}

/// The fire service ops the shim calls without a row.
pub(crate) fn dispatch(request: &Value) -> Value {
    scene_lens(|scene| fire::service::dispatch(request, scene))
}
