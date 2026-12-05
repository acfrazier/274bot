//! The `chat-dialog` row over [`script::economy::production`].

use crate::compat::economy_host::settle;
use crate::compat::task_host::begin;
use crate::machine::{Begin, Cx, Family, Step};
use script::economy::production;

/// One `ChatDialog` make or option call ([`production::ChatDialog`]).
pub(crate) struct ChatDialog(production::ChatDialog);

impl Family for ChatDialog {
    const NAME: &'static str = "chat-dialog";
    /// One chat dialog: a new call replaces the one in flight.
    const EXCLUSIVE: bool = true;
    type Args = production::ChatArgs;
    type Output = bool;

    fn begin(args: Self::Args, cx: &mut Cx<'_>) -> Begin<Self> {
        begin(production::ChatDialog::begin(args, cx), Self)
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        settle(self.0.step(cx))
    }
}
