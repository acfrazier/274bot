//! The `climb-ladder` row over [`script::task::ladder::ClimbLadder`].

use crate::compat::task_host;
use crate::machine::{Begin, Cx, Family, Step};
use script::task::ladder::{self, ClimbLadderArgs};

pub(crate) struct ClimbLadder(ladder::ClimbLadder);

impl Family for ClimbLadder {
    const NAME: &'static str = "climb-ladder";
    const CALLBACKS: &'static [&'static str] = ladder::CALLBACKS;
    const KICK_ON_START: bool = true;
    const SYNC_HOOKS: &'static [usize] = ladder::SYNC_HOOKS;

    type Args = ClimbLadderArgs;
    type Output = bool;

    fn begin(args: Self::Args, cx: &mut Cx<'_>) -> Begin<Self> {
        task_host::begin(ladder::ClimbLadder::begin(args, cx), Self)
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        task_host::step(self.0.step(cx))
    }
}
