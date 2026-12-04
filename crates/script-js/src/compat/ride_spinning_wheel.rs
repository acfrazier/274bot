//! The `ride-spinning-wheel` row over [`script::task::spinning::RideSpinningWheel`].

use crate::compat::task_host;
use crate::machine::{Begin, Cx, Family, Step};
use script::task::spinning::{self, RideSpinningWheelArgs};

pub(crate) struct RideSpinningWheel(spinning::RideSpinningWheel);

impl Family for RideSpinningWheel {
    const NAME: &'static str = "ride-spinning-wheel";
    const CALLBACKS: &'static [&'static str] = spinning::CALLBACKS;
    const KICK_ON_START: bool = true;
    const SYNC_HOOKS: &'static [usize] = spinning::SYNC_HOOKS;

    type Args = RideSpinningWheelArgs;
    type Output = bool;

    fn begin(args: Self::Args, cx: &mut Cx<'_>) -> Begin<Self> {
        task_host::begin(spinning::RideSpinningWheel::begin(args, cx), Self)
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        task_host::step(self.0.step(cx))
    }
}
