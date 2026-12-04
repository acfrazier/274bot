//! The `eating` row: `eatSelectedFood` over [`script::survival::eat::EatSelectedFood`].

use crate::compat::task_host;
use crate::machine::{Begin, Cx, Family, Step};
use crate::scene::selected_data::{selected_data, GAME_DATA_UNAVAILABLE};
use script::survival::eat::{self, EatArgs};

pub(crate) struct EatSelectedFood(eat::EatSelectedFood);

impl Family for EatSelectedFood {
    const NAME: &'static str = "eating";
    const CALLBACKS: &'static [&'static str] = eat::EAT_CALLBACKS;
    const SYNC_HOOKS: &'static [usize] = eat::EAT_SYNC_HOOKS;
    const KICK_ON_START: bool = true;
    type Args = EatArgs;
    type Output = bool;

    fn begin(args: EatArgs, _: &mut Cx<'_>) -> Begin<Self> {
        let Some(data) = selected_data() else {
            return Begin::Refuse(GAME_DATA_UNAVAILABLE.into());
        };
        task_host::begin(eat::EatSelectedFood::begin(args, &data), Self)
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        task_host::step(self.0.step(cx))
    }
}
