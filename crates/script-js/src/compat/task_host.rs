//! The isolate side of [`script::task`]: the posted scene as a
//! [`SceneView`], a stepping row's [`Cx`] as a task [`Host`], and the map from
//! a core's [`Tick`] onto a row's [`Step`].

use crate::compat::modals::Close;
use crate::machine::{Begin, Call, Cx, Ended, Family, Reply, Step, Thrown};
use crate::scene::observed::{self, ItemRow, QuestTab, Scene, SceneRow};
use api::snapshot::WorldTile;
use script::bank::ops::same_name;
use script::interact::InteractReq;
use script::task::{Children, Failure, Host, ResilientWalk, SceneView, Start, Tick};
use script::travel::walk::Resilient;
use serde_json::Value;
use std::time::Instant;

fn world(tile: observed::Tile) -> WorldTile {
    WorldTile {
        x: tile.x,
        z: tile.z,
        level: tile.level,
    }
}

impl SceneView for Scene {
    type Item = ItemRow;
    type Loc = SceneRow;

    fn tick(&self) -> Option<u64> {
        Scene::tick(self)
    }

    fn here(&self) -> Option<WorldTile> {
        self.since_login().here().map(world)
    }

    fn latest_here(&self) -> Option<WorldTile> {
        self.latest().here().map(world)
    }

    fn ingame(&self) -> Option<bool> {
        self.since_login().ingame()
    }

    fn hitpoints(&self) -> Option<(i32, i32)> {
        let hp = self.since_login().stats()?.hitpoints?;
        Some((hp.effective, hp.base))
    }

    fn magic(&self) -> Option<i32> {
        Some(self.since_login().stats()?.magic?.effective)
    }

    fn quest_status(&self, quest: &str) -> Option<&str> {
        let Some(QuestTab::Bound(rows)) = self.since_login().quest_statuses() else {
            return None;
        };
        rows.iter()
            .find(|row| same_name(&row.name, quest))
            .map(|row| &*row.status)
    }

    fn inv(&self) -> Option<&[ItemRow]> {
        self.since_login().inv().map(Vec::as_slice)
    }

    fn inv_size(&self) -> Option<i32> {
        self.since_login().inv_size()
    }

    fn bank(&self) -> Option<&[ItemRow]> {
        self.latest().bank().map(Vec::as_slice)
    }

    fn bank_open(&self) -> Option<bool> {
        self.since_login().bank_open()
    }

    fn bank_side(&self) -> Option<&[ItemRow]> {
        self.since_login().bank_side().map(Vec::as_slice)
    }

    fn side_modal_id(&self) -> Option<i32> {
        self.since_login().side_modal_id()
    }

    fn locs(&self) -> Option<&[SceneRow]> {
        self.since_login().locs().map(Vec::as_slice)
    }

    fn chat_continue(&self) -> Option<bool> {
        self.since_login().chat_continue()
    }

    fn chat_options(&self) -> Option<&[String]> {
        self.since_login().chat_options().map(Vec::as_slice)
    }

    fn chat_modal_id(&self) -> Option<i32> {
        self.since_login().chat_modal_id()
    }

    fn main_modal_id(&self) -> Option<i32> {
        self.since_login().main_modal_id()
    }

    fn chat_page_fingerprint(&self) -> Option<u64> {
        self.since_login().chat_page_fingerprint()
    }
}

impl Host for Cx<'_> {
    type Halt = Ended;
    type Thrown = Thrown;
    type Scene = Scene;

    fn observe<R>(&self, read: impl FnOnce(&Scene) -> R) -> R {
        observed::with(read)
    }

    fn has(&self, hook: usize) -> bool {
        Cx::has(self, hook)
    }

    fn ask(&mut self, hook: usize, args: &[Value]) -> Result<Value, Ended> {
        Cx::ask(self, hook, args)
    }

    fn reply(&mut self) -> Option<Result<Value, Thrown>> {
        Cx::reply(self).map(|reply| match reply {
            Reply::Value(value) => Ok(value),
            Reply::Threw(thrown) => Err(thrown),
        })
    }

    fn emit(&mut self, op: InteractReq) {
        Cx::emit(self, op);
    }

    fn arm(&mut self, ms: u64) {
        self.clock().arm(ms);
    }

    fn bound_reached(&self) -> bool {
        self.clock_ref().bound_reached()
    }

    fn now(&self) -> Instant {
        self.clock_ref().now()
    }

    fn game_messages_mark(&mut self) -> f64 {
        Cx::game_messages_mark(self)
    }

    fn event_pending(&self) -> bool {
        crate::scene::event_signal::pending()
    }
}

/// A core's step as a row's step. A halted ask returns at once.
pub(crate) fn step<T>(ticked: Result<Tick<T, Thrown>, Ended>) -> Step<T> {
    match ticked {
        Ok(Tick::Wait) | Err(Ended) => Step::Wait,
        Ok(Tick::Call { hook, args }) => Step::Call(Call { hook, args }),
        Ok(Tick::Done(value)) => Step::Done(value),
        Ok(Tick::Fail(failure)) => Step::Fail(thrown(failure)),
    }
}

/// A core's failure as the row's rejection.
pub(crate) fn thrown(failure: Failure<Thrown>) -> Thrown {
    match failure {
        Failure::Thrown(thrown) => thrown,
        Failure::Error(message) => Thrown::new(message),
        Failure::NotImplemented(message) => Thrown::not_implemented(message),
    }
}

/// A core's begin as a row's begin, wrapping the running core.
pub(crate) fn begin<F: Family, C>(
    start: Start<C, F::Output>,
    run: impl FnOnce(C) -> F,
) -> Begin<F> {
    match start {
        Start::Run(core) => Begin::Run(run(core)),
        Start::Done(value) => Begin::Done(value),
        Start::Refuse(reason) => Begin::Refuse(reason),
    }
}

/// A row's own step as a core's view of a child it composes.
pub(crate) fn tick<T>(step: Step<T>) -> Tick<T, Thrown> {
    match step {
        Step::Wait => Tick::Wait,
        Step::Call(Call { hook, args }) => Tick::Call { hook, args },
        Step::Done(value) => Tick::Done(value),
        Step::Fail(thrown) => Tick::thrown(thrown),
    }
}

/// The walk ladder and modal close a core composes.
#[derive(Default)]
pub(crate) struct Kids {
    walk: Option<Box<Resilient>>,
    close: Option<Close>,
}

impl Kids {
    /// The host walk the walk ladder has armed.
    pub(crate) fn release_walk(&self) -> Option<InteractReq> {
        self.walk.as_ref()?.release()
    }
}

fn resilient(walk: ResilientWalk) -> Resilient {
    Resilient::new(
        walk.to,
        walk.radius,
        walk.timeout_ms,
        walk.attempts,
        walk.allow_teleports,
    )
}

impl<'a> Children<Cx<'a>> for Kids {
    fn prepare_walk(&mut self, walk: ResilientWalk) {
        self.walk = Some(Box::new(resilient(walk)));
    }

    fn start_walk(&mut self, cx: &mut Cx<'a>, walk: ResilientWalk) -> Result<(), bool> {
        self.walk = Some(Box::new(resilient(walk).start(cx)?));
        Ok(())
    }

    fn step_walk(&mut self, cx: &mut Cx<'a>) -> Option<bool> {
        self.walk.as_mut().map_or(Some(false), |walk| walk.step(cx))
    }

    fn walk_log(&mut self) -> Option<String> {
        self.walk.as_mut()?.pop_log()
    }

    fn start_close(&mut self, cx: &mut Cx<'a>) -> Result<(), bool> {
        self.close = Some(Close::start(cx)?);
        Ok(())
    }

    fn step_close(&mut self, cx: &mut Cx<'a>) -> Option<bool> {
        self.close
            .as_ref()
            .map_or(Some(false), |close| close.step(cx))
    }
}
