//! The `carve-flax-pocket` row over [`script::acquire::flax_pocket`], with the
//! isolate's cached reach view as its `canStep`.

use crate::compat::task_host;
use crate::machine::{Begin, Cx, Family, Step};
use crate::materialize::reach_query;
use crate::scene::observed::{self, SceneRow};
use api::snapshot::WorldTile;
use script::acquire::flax_pocket::{self as core, CarveArgs};
use serde_json::Value;

pub(crate) use script::acquire::flax_pocket::{pocket_walls, CARVE_DROP, POCKET_CAP};

/// `canStep` over the cached reach view.
pub(crate) fn can_step(from: WorldTile, to: WorldTile) -> bool {
    reach_query::with_view(|view| view.can_step(from, to))
}

/// `flaxBlocksExit` over the posted scene.
pub(crate) fn blocks_exit(name: &str, op: &str) -> bool {
    observed::with(|scene| core::blocks_exit(scene, name, op, &can_step))
}

pub(crate) struct CarveFlaxPocket(core::CarveFlaxPocket<SceneRow>);

impl Family for CarveFlaxPocket {
    const NAME: &'static str = "carve-flax-pocket";
    const CALLBACKS: &'static [&'static str] = core::CALLBACKS;
    const SYNC_HOOKS: &'static [usize] = core::SYNC_HOOKS;
    const KICK_ON_START: bool = true;
    type Args = CarveArgs;
    type Output = Value;

    fn begin(args: CarveArgs, _: &mut Cx<'_>) -> Begin<Self> {
        task_host::begin(core::CarveFlaxPocket::begin(args), Self)
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        task_host::step(self.0.step(cx, &can_step))
    }
}
