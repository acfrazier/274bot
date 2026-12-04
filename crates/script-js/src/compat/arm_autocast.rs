//! The `arm_autocast_task` row over [`script::task::autocast::ArmAutocastTask`].

use crate::compat::task_host;
use crate::machine::{Begin, Cx, Family, Step};
use script::task::autocast::{self, Args};
use serde_json::Value;

pub(crate) struct ArmAutocastTask(autocast::ArmAutocastTask);

impl Family for ArmAutocastTask {
    const NAME: &'static str = "arm_autocast_task";
    const CALLBACKS: &'static [&'static str] = autocast::CALLBACKS;
    const SYNC_HOOKS: &'static [usize] = autocast::SYNC_HOOKS;
    const KICK_ON_START: bool = true;

    type Args = Args;
    type Output = Value;

    fn begin(args: Self::Args, _cx: &mut Cx<'_>) -> Begin<Self> {
        task_host::begin(autocast::ArmAutocastTask::begin(args), Self)
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Self::Output> {
        task_host::step(self.0.step(cx))
    }
}
