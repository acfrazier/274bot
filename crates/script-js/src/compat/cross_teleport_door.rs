//! The `cross-teleport-door` row over
//! [`script::task::teleport_door::CrossTeleportDoor`].

use crate::compat::task_host::{self, Kids};
use crate::machine::{Begin, Cx, Family, Step};
use script::interact::InteractReq;
use script::task::teleport_door::{self as door, CrossArgs};

pub(crate) struct CrossTeleportDoor {
    core: door::CrossTeleportDoor,
    kids: Kids,
}

impl Family for CrossTeleportDoor {
    const NAME: &'static str = "cross-teleport-door";
    const CALLBACKS: &'static [&'static str] = door::CALLBACKS;
    /// Frozen `isFar()` and `log(...)` are called, not awaited; `await
    /// Sustain.run()` is.
    const SYNC_HOOKS: &'static [usize] = door::SYNC_HOOKS;
    /// The first check, the stray-box close and the first walk go out in the
    /// caller's turn.
    const KICK_ON_START: bool = true;
    type Args = CrossArgs;
    type Output = bool;

    fn begin(args: CrossArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        task_host::begin(door::CrossTeleportDoor::begin(args, cx), |core| Self {
            core,
            kids: Kids::default(),
        })
    }

    /// The host walk the stand walk has armed, stopped when the row ends or is
    /// dropped before the walk does.
    fn release(&self) -> Option<InteractReq> {
        self.core
            .walking()
            .then(|| self.kids.release_walk())
            .flatten()
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        task_host::step(self.core.step(cx, &mut self.kids))
    }
}
