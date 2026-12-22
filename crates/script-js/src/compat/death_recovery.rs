//! The isolate side of DeathRecovery: one [`RecoveryLatch`] per JS task
//! instance, and the `death_recovery` row over
//! [`DeathRecovery`].
//!
//! `validate` is one typed helper (`materialize/bank_tasks_v8.rs`): it
//! observes ([`observe`]), fires the caller's `onDeath` for each new death
//! line, and, as frozen `validate` on every pass while the death is latched
//! (and no run is live), clears the latch and fires `onRecovered` when the
//! posted tile is within Chebyshev `radius` of the anchor ([`near`],
//! [`recover`]); otherwise it answers due and `execute` runs (again). A death
//! beside the anchor therefore recovers at once, with no run.

use crate::compat::task_host;
use crate::machine::{self, Begin, Cx, Family, Step};
use crate::materialize::reach_query::arrived;
use crate::scene::observed;
use api::snapshot::WorldTile as Tile;

mod recovery {
    use crate::task::{posted_tick, Host, SceneView, Start, Tick, Ticked};
    use api::snapshot::WorldTile;
    use script::interact::InteractReq;
    use script::native::death::{normalized_radius, DeathLatch};
    use serde::Deserialize;
    use serde_json::Value;

    /// `DeathRecovery`'s walk-back bound.
    pub const WALK_BOUND_MS: u64 = 60_000;
    /// `DeathRecovery`'s respawn wait.
    pub const RESPAWN_WAIT_MS: u64 = 20_000;
    /// Ticks `DeathRecovery` waits after the respawn.
    pub const RESPAWN_TICKS: u64 = 3;

    /// One `DeathRecovery` instance's death cursor and recovery flag: only a new
    /// death line (a seq past the first observation) latches; seeded, old and
    /// duplicate chat does not.
    #[derive(Default)]
    pub struct RecoveryLatch {
        cursor: DeathLatch,
        latched: bool,
    }

    impl RecoveryLatch {
        /// Observe a new death line, including while recovery is already latched.
        pub fn observe<'a, I, F>(&mut self, lines: F) -> bool
        where
            F: FnMut() -> I,
            I: Iterator<Item = (i32, &'a str)>,
        {
            let died = self.cursor.observe_lines(lines);
            self.latched |= died;
            died
        }

        /// Whether a death is latched and not yet recovered.
        pub fn latched(&self) -> bool {
            self.latched
        }

        /// Frozen `this.died = false`.
        pub fn recover(&mut self) {
            self.latched = false;
        }
    }

    /// `DeathRecovery.execute`'s callbacks: `walkBack`, awaited. `onRecovered`
    /// belongs to `validate`.
    pub const RECOVERY_CALLBACKS: &[&str] = &["walkBack"];
    const WALK_BACK: usize = 0;

    #[derive(Deserialize)]
    pub struct RecoveryArgs {
        #[serde(default)]
        anchor: Value,
        #[serde(default)]
        radius: Value,
    }

    enum RecoveryPhase {
        Respawn,
        Ticks(u64),
        WalkBack { asked: bool },
        Walk,
        Walking,
    }

    /// Frozen `DeathRecovery.execute`: wait for the respawn (bounded 20 s), three
    /// ticks, then the caller's `walkBack` or a walk to the anchor. Neither result
    /// is read: `validate` decides.
    pub struct DeathRecovery {
        anchor: Option<WorldTile>,
        radius: i32,
        phase: RecoveryPhase,
    }

    fn read_anchor(value: &Value) -> Option<WorldTile> {
        let tile = value.get("tile").unwrap_or(value);
        Some(WorldTile {
            x: i32::try_from(tile.get("x")?.as_i64()?).ok()?,
            z: i32::try_from(tile.get("z")?.as_i64()?).ok()?,
            level: i32::try_from(tile.get("level")?.as_i64()?).ok()?,
        })
    }

    impl DeathRecovery {
        pub fn begin<H: Host>(args: RecoveryArgs, host: &mut H) -> Start<Self, Value> {
            let anchor = read_anchor(&args.anchor);
            if anchor.is_none() && !host.has(WALK_BACK) {
                return Start::Done(Value::Null);
            }
            host.arm(RESPAWN_WAIT_MS);
            Start::Run(Self {
                anchor,
                radius: normalized_radius(args.radius.as_f64()),
                phase: RecoveryPhase::Respawn,
            })
        }

        /// One step; `arrived(anchor, radius)` is the frozen `isArrived`.
        pub fn step<H: Host>(
            &mut self,
            host: &mut H,
            arrived: impl Fn(WorldTile, i32) -> bool,
        ) -> Ticked<Value, H> {
            loop {
                let settled = match self.phase {
                    RecoveryPhase::Respawn => self.respawn(host),
                    RecoveryPhase::Ticks(due) => self.wait_ticks(host, due),
                    RecoveryPhase::WalkBack { asked: false } => self.ask_walk_back::<H>(),
                    RecoveryPhase::WalkBack { asked: true } => self.validate_walk_back(host),
                    RecoveryPhase::Walk => self.start_walk(host, &arrived),
                    RecoveryPhase::Walking => self.settle_walk(host, &arrived),
                };
                if let Some(ticked) = settled {
                    return ticked;
                }
            }
        }
        /// The respawn wait's result is frozen and not read; the tick wait starts after it.
        fn respawn<H: Host>(&mut self, host: &mut H) -> Option<Ticked<Value, H>> {
            let respawned =
                host.observe(|scene| scene.ingame().unwrap_or(false) && scene.here().is_some());
            if !respawned && !host.bound_reached() {
                return Some(Ok(Tick::Wait));
            }
            self.phase = RecoveryPhase::Ticks(posted_tick(host).saturating_add(RESPAWN_TICKS));
            None
        }
        fn wait_ticks<H: Host>(&mut self, host: &mut H, due: u64) -> Option<Ticked<Value, H>> {
            if posted_tick(host) < due {
                return Some(Ok(Tick::Wait));
            }
            self.phase = if host.has(WALK_BACK) {
                RecoveryPhase::WalkBack { asked: false }
            } else {
                RecoveryPhase::Walk
            };
            None
        }
        fn ask_walk_back<H: Host>(&mut self) -> Option<Ticked<Value, H>> {
            self.phase = RecoveryPhase::WalkBack { asked: true };
            Some(Ok(Tick::call(WALK_BACK, Vec::new())))
        }
        fn validate_walk_back<H: Host>(&mut self, host: &mut H) -> Option<Ticked<Value, H>> {
            if let Some(Err(thrown)) = host.reply() {
                return Some(Ok(Tick::thrown(thrown)));
            }
            Some(Ok(Tick::Done(Value::Null)))
        }
        fn start_walk<H: Host>(
            &mut self,
            host: &mut H,
            arrived: &impl Fn(WorldTile, i32) -> bool,
        ) -> Option<Ticked<Value, H>> {
            let Some(anchor) = self.anchor else {
                return Some(Ok(Tick::Done(Value::Null)));
            };
            if arrived(anchor, self.radius) {
                return Some(Ok(Tick::Done(Value::Null)));
            }
            host.arm(WALK_BOUND_MS);
            host.emit(InteractReq::WalkNear {
                x: anchor.x,
                z: anchor.z,
                level: anchor.level,
                radius: self.radius,
                compat_tile_intent: true,
                allow_teleports: false,
                allow_wilderness: true,
                allow_bank_fetch: true,
                request_id: 0,
                track_door_crossing: false,
                avoid: Vec::new(),
                cross: Vec::new(),
                allow_prereq_dialogue: None,
                allow_quest_start: None,
                allow_danger_zones: false,
            });
            self.phase = RecoveryPhase::Walking;
            Some(Ok(Tick::Wait))
        }
        fn settle_walk<H: Host>(
            &mut self,
            host: &mut H,
            arrived: &impl Fn(WorldTile, i32) -> bool,
        ) -> Option<Ticked<Value, H>> {
            let Some(anchor) = self.anchor else {
                return Some(Ok(Tick::Done(Value::Null)));
            };
            if arrived(anchor, self.radius) || host.bound_reached() {
                return Some(Ok(Tick::Done(Value::Null)));
            }
            Some(Ok(Tick::Wait))
        }
    }
}

use crate::js_engine::{JsResult, Obj, RootFn, RootObj, Scope, Throw};
use crate::runtime::v8_runtime::Runtime;
use recovery::{RecoveryArgs, RecoveryLatch};
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub(crate) use script::native::death::{near, normalized_radius};

#[derive(Default)]
pub(crate) struct InstanceLatch(RefCell<RecoveryLatch>);

/// Weak keys let even frozen tasks own a latch without keeping the task alive.
/// Each private map value is a native function holding only its Rust latch.
struct LatchesSlot {
    constructor: RootFn,
    get: RootFn,
    set: RootFn,
    map: RefCell<Option<RootObj>>,
    selected: Cell<Option<Rc<InstanceLatch>>>,
}

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    let slot = runtime.with_scope(|scope| {
        LatchesSlot::new(scope).map_err(|_| "death recovery: WeakMap unavailable".to_string())
    })?;
    runtime.set_slot(Rc::new(slot));
    Ok(())
}

impl LatchesSlot {
    fn new<'js>(scope: &Scope<'js>) -> JsResult<'js, Self> {
        let ctor = scope.global().get(scope, "WeakMap")?;
        let prototype = scope.to_object(&ctor)?.get(scope, "prototype")?;
        let prototype = scope.to_object(&prototype)?;
        let method = |name| -> JsResult<'js, RootFn> {
            let function = prototype
                .get(scope, name)?
                .as_fn()
                .ok_or(Throw::Terminated)?;
            Ok(RootFn::new(scope, function))
        };
        Ok(Self {
            constructor: RootFn::new(scope, ctor.as_fn().ok_or(Throw::Terminated)?),
            get: method("get")?,
            set: method("set")?,
            map: RefCell::default(),
            selected: Cell::default(),
        })
    }

    fn map<'js>(&self, scope: &Scope<'js>) -> JsResult<'js, Obj<'js>> {
        if let Some(map) = self.map.borrow().as_ref() {
            return map.open(scope).ok_or(Throw::Terminated);
        }
        let map = self
            .constructor
            .open(scope)
            .ok_or(Throw::Terminated)?
            .construct(scope, &[])?
            .as_obj()
            .ok_or(Throw::Terminated)?;
        self.map.replace(Some(RootObj::new(scope, map.clone())));
        Ok(map)
    }
}

pub(crate) fn latch<'js>(
    scope: &Scope<'js>,
    instance: &Obj<'js>,
) -> JsResult<'js, Rc<InstanceLatch>> {
    let slot = scope.slot::<LatchesSlot>().ok_or(Throw::Terminated)?;
    let map = slot.map(scope)?.into_val();
    let key = instance.as_val();
    let get = slot.get.open(scope).ok_or(Throw::Terminated)?;
    let existing = get.call(scope, map.clone(), std::slice::from_ref(&key))?;
    if let Some(select) = existing.as_fn() {
        select.call(scope, scope.undefined(), &[])?;
        return slot.selected.take().ok_or(Throw::Terminated);
    }

    let latch = Rc::new(InstanceLatch::default());
    let saved = Rc::clone(&latch);
    let select = scope.new_fn(move |scope, _| {
        let slot = scope.slot::<LatchesSlot>().ok_or(Throw::Terminated)?;
        slot.selected.set(Some(Rc::clone(&saved)));
        Ok(scope.undefined())
    })?;
    let set = slot.set.open(scope).ok_or(Throw::Terminated)?;
    set.call(scope, map, &[key, select.into_val()])?;
    Ok(latch)
}

/// What `validate` read: whether a new death arrived, and the posted tile to
/// check against the anchor (latched, no run live, a tile posted).
pub(crate) struct Observed {
    pub(crate) died: bool,
    pub(crate) check_from: Option<Tile>,
}

/// `DeathRecovery.validate`'s first half: observe the posted chat for one task.
pub(crate) fn observe(latch: &InstanceLatch) -> Observed {
    let (died, here, latched) = observed::with(|scene| observe_scene(latch, scene));
    Observed {
        died,
        check_from: here.filter(|_| due_while_idle(latched)),
    }
}

fn observe_scene(latch: &InstanceLatch, scene: &observed::Scene) -> (bool, Option<Tile>, bool) {
    let session = scene.since_login();
    let lines = session.chat_lines().map(Vec::as_slice).unwrap_or_default();
    let (died, latched) = observe_latch(&mut latch.0.borrow_mut(), lines);
    let here = session.here().map(|t| Tile {
        x: t.x,
        z: t.z,
        level: t.level,
    });
    (died, here, latched)
}

fn observe_latch(latch: &mut RecoveryLatch, lines: &[observed::ChatLine]) -> (bool, bool) {
    let died = latch.observe(|| observed::chat_seq_text(lines));
    (died, latch.latched())
}

fn due_while_idle(latched: bool) -> bool {
    latched && !machine::live(DeathRecovery::NAME)
}

/// Frozen `this.died = false` (the caller then fires `onRecovered`).
pub(crate) fn recover(latch: &InstanceLatch) {
    latch.0.borrow_mut().recover();
}

/// `return this.died`, while no recovery run is live.
pub(crate) fn due(latch: &InstanceLatch) -> bool {
    due_while_idle(latch.0.borrow().latched())
}

pub(crate) fn on_reset(runtime: &mut Runtime) {
    if let Some(slot) = runtime.slot::<LatchesSlot>() {
        slot.map.take();
    }
}

/// One awaited frozen `DeathRecovery.execute`.
pub(crate) struct DeathRecovery(recovery::DeathRecovery);

impl Family for DeathRecovery {
    const NAME: &'static str = "death_recovery";
    const CALLBACKS: &'static [&'static str] = recovery::RECOVERY_CALLBACKS;
    type Args = RecoveryArgs;
    type Output = Value;

    fn begin(args: RecoveryArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        task_host::begin(recovery::DeathRecovery::begin(args, cx), Self)
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        task_host::step(self.0.step(cx, arrived))
    }
}
