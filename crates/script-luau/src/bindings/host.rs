//! The one handle through which a binding acts. Each method is one call
//! into the run state, which owns the seat client of `script`
//! (`design-r3.md` 7.4 rule T5).

use super::convert::Refusal;
use crate::runtime::RunState;
use script::acquire::seat::AcquireSeatArgs;
use script::api_combat::CombatSessionRequest;
use script::bank::request::BankSeatArgs;
use script::interact::InteractReq;
use script::native::snapshot_source::{NativeFactsInput, SnapshotInput};
use script::native::SettingsBag;
use script::native_shop::ShopSeatArgs;

/// The posted inputs that the slot lends to one dispatch (ADR 0023 item 2).
pub(crate) struct Frame<'a> {
    pub(crate) input: &'a SnapshotInput<'a>,
    pub(crate) native: &'a NativeFactsInput<'a>,
    pub(crate) game_data: Option<&'a api::game_data::SelectedGameData>,
}

#[derive(Clone, Copy)]
pub(crate) struct Host<'a> {
    state: &'a RunState,
    pub(crate) frame: Option<&'a Frame<'a>>,
    pub(crate) game_data: Option<&'a api::game_data::SelectedGameData>,
}

impl<'a> Host<'a> {
    pub(crate) fn new(state: &'a RunState, frame: Option<&'a Frame<'a>>) -> Self {
        Self {
            state,
            frame,
            game_data: state.game_data(),
        }
    }

    pub(crate) fn log(self, line: String) -> Result<(), Refusal> {
        self.state.log_line(line)
    }

    pub(crate) fn stop(self, reason: String) -> Result<(), Refusal> {
        self.state.request_self_stop(reason)
    }

    pub(crate) fn wait_next_tick(self) -> Result<(), Refusal> {
        self.state.await_next_tick()
    }

    pub(crate) fn setting(self, key: &str) -> Option<serde_json::Value> {
        self.state.setting(key)
    }

    pub(crate) fn walk(self, request: InteractReq) -> Result<(), Refusal> {
        self.state.await_walk(request, self.frame)
    }

    pub(crate) fn bank(self, args: BankSeatArgs) -> Result<(), Refusal> {
        self.state.await_bank(args, self.frame)
    }

    pub(crate) fn interact(self, request: InteractReq) -> Result<(), Refusal> {
        self.state.queue_interaction(request, self.frame)
    }

    #[cfg(feature = "neural-combat")]
    pub(crate) fn neural(
        self,
        config: script::neural_combat::NeuralCombatConfig,
    ) -> Result<(), Refusal> {
        self.state.await_neural(config, self.frame)
    }

    pub(crate) fn combat(self, request: CombatSessionRequest) -> Result<(), Refusal> {
        self.state.await_combat(request, self.frame)
    }

    pub(crate) fn shop(self, args: ShopSeatArgs) -> Result<(), Refusal> {
        self.state.await_shop(args, self.frame)
    }

    pub(crate) fn acquire(self, args: AcquireSeatArgs) -> Result<(), Refusal> {
        self.state.await_acquire(args, self.frame)
    }

    pub(crate) fn gather(self, settings: SettingsBag) -> Result<(), Refusal> {
        self.state.await_gather(settings, self.frame)
    }

    pub(crate) fn quest_progress(self, name: String) -> Result<(), Refusal> {
        self.state.await_quest_progress(name, self.frame)
    }
}
