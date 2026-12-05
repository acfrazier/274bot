//! The `dialog` row over [`script::economy::dialog`].

use crate::compat::economy_host::replied;
use crate::compat::task_host::begin;
use crate::machine::{Begin, Cx, Family, Step};
use script::economy::dialog;

/// One frozen `openDialogue` / `driveDialog` / `talkThrough`
/// ([`dialog::Dialog`]).
pub(crate) struct Dialog(dialog::Dialog);

impl Family for Dialog {
    const NAME: &'static str = "dialog";
    /// One dialogue at a time: a new one replaces the one in flight.
    const EXCLUSIVE: bool = true;
    const CALLBACKS: &'static [&'static str] = &["log"];
    /// A begin that settles with a log line writes it in the caller's tick.
    const KICK_ON_START: bool = true;
    /// Frozen `log(...)` is not awaited.
    const SYNC_HOOKS: &'static [usize] = &[dialog::LOG];
    type Args = dialog::DialogArgs;
    type Output = bool;

    fn begin(args: Self::Args, cx: &mut Cx<'_>) -> Begin<Self> {
        begin(dialog::Dialog::begin(args, cx), Self)
    }

    /// A throw of the caller's `log` rejects the row; its value is unused.
    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        replied(cx, |cx, _| self.0.step(cx))
    }
}
