//! Per-slot frame work the core does on each slot's client thread, and the
//! hook a front end supplies for its own per-frame client work.
//!
//! The core owns the host-side frame duties both front ends share: manual
//! input cancels an armed walk, each frame's snapshot is published (a session
//! boundary clears the slot's walk and step latch), and after the front end's
//! hook the armed walk follows one leg per player tick. The front end's
//! [`FrameHook`] receives the slot's client as `&mut dyn Any` and downcasts it
//! once to the client type it links (one `TypeId` compare, no allocation).

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use api::snapshot::{GameSnapshot, WorldTile};
use host::{SlotFrameInput, WalkArms};
use nav_planner::router::Route;
use nav_planner::world::NavWorld;
use nav_planner::WorldState;

use crate::lock_order::Mutex;

mod audio;
mod demand;
#[cfg(test)]
mod demand_frame_tests;

pub use audio::{AudioChange, AudioGate};

/// A front end's per-frame client work for one slot.
pub trait FrameHook: Send + Sync + 'static {
    /// Called on `slot`'s client thread every frame, after the core
    /// published the frame's snapshot and before the armed walk follows.
    /// `client` is the slot's client; downcast it to the client type.
    fn frame(&self, client: &mut dyn Any, slot: &str, frame: &FrameContext<'_>);
}

/// The per-frame client work of a surface that does none (headless).
pub(crate) struct NoClientWork;

impl FrameHook for NoClientWork {
    fn frame(&self, _client: &mut dyn Any, _slot: &str, _frame: &FrameContext<'_>) {}
}

/// What the core observed this frame, for the front end's hook.
pub struct FrameContext<'a> {
    slot: &'a str,
    hold: bool,
    session_boundary: bool,
    walk_cancelled: bool,
    shared: &'a FrameShared,
}

/// The per-frame facts the core observed for one slot, bundled for
/// [`FrameShared::context`]: the operator's hold, a session-boundary
/// crossing, and a manual walk cancellation.
pub(crate) struct FrameObservation {
    hold: bool,
    session_boundary: bool,
    walk_cancelled: bool,
}

impl FrameContext<'_> {
    /// The operator holds the slot (scenario follow freezes).
    pub fn hold(&self) -> bool {
        self.hold
    }

    /// The client crossed a session boundary this frame (login, logout or
    /// reconnect); the core already ended the slot's armed walk.
    pub fn session_boundary(&self) -> bool {
        self.session_boundary
    }

    /// Manual input cancelled the slot's armed walk this frame.
    pub fn walk_cancelled(&self) -> bool {
        self.walk_cancelled
    }

    /// Flag the front end's walk destination for clearing (read back with
    /// [`crate::OperatorSession::take_walk_clear`]).
    pub fn mark_walk_clear(&self) {
        self.shared.mark_walk_clear();
    }

    /// Read the slot's running script route (if a script armed one) for
    /// paint. The script route owner stays locked while `read` runs.
    pub fn with_script_route<R>(
        &self,
        read: impl FnOnce(Option<crate::walk_map::RouteProjectionView<'_>>) -> R,
    ) -> R {
        let handle = self
            .shared
            .script_nav_paint
            .lock()
            .expect("script_nav_paint lock poisoned")
            .clone();
        match handle {
            Some(handle) => handle.with_map_route(self.slot, |route| {
                read(route.map(crate::walk_map::RouteProjectionView::from_host))
            }),
            None => read(None),
        }
    }

    /// The request id of the slot's live script route, if it has one.
    #[cfg(all(
        feature = "scenario-luau",
        any(feature = "live-harness", feature = "test-support")
    ))]
    pub fn script_route_request(&self) -> Option<u64> {
        let handle = self
            .shared
            .script_nav_paint
            .lock()
            .expect("script_nav_paint lock poisoned")
            .clone();
        handle?.route_request(self.slot)
    }

    /// The slot's renderer painted `frames` frames that drew script route
    /// `route`. An attached File scenario counts them as nav-paint evidence
    /// for the walk root that owns the route.
    #[cfg(all(
        feature = "scenario-luau",
        any(feature = "live-harness", feature = "test-support")
    ))]
    pub fn note_script_route_painted(&self, route: u64, frames: u64) {
        let handle = self
            .shared
            .script_nav_paint
            .lock()
            .expect("script_nav_paint lock poisoned")
            .clone();
        if let Some(handle) = handle {
            handle.note_painted_route(self.slot, route, frames);
        }
    }

    /// The slot's armed walk route and the tile it currently aims at.
    /// The slot's armed walk route, its current aim and the arm's route
    /// generation. The generation fences a route installed or cancelled
    /// since the last look.
    pub fn walk_route(&self) -> (Option<Arc<Route>>, Option<WorldTile>, Option<u64>) {
        let arm = self
            .shared
            .walk_arms
            .lock()
            .expect("walk_arms lock poisoned")
            .get(self.slot)
            .cloned();
        match arm {
            Some(arm) => {
                let arm = arm.lock().expect("arm lock poisoned");
                (
                    arm.route.as_ref().map(Arc::clone),
                    arm.current_aim(),
                    Some(arm.route_generation),
                )
            }
            None => (None, None, None),
        }
    }
}

/// One slot's latest published frame facts.
pub(crate) struct SlotSnapshot {
    pub(crate) snapshot: GameSnapshot,
    world_state: Option<WorldState>,
}

type StepLatch = (u64, (i32, i32, i32));

/// Frame state shared between the core and the slot threads.
pub(crate) struct FrameShared {
    walk_arms: WalkArms,
    snapshots: Mutex<HashMap<String, SlotSnapshot>>,
    /// The last player tick and tile each slot's walk stepped on.
    step_latch: Mutex<HashMap<String, StepLatch>>,
    /// Slots whose next frame must forget the client generations it
    /// published against (a fresh slot under a reused name).
    lifetime_resets: Mutex<HashSet<String>>,
    /// Set when a walk ended, was refused or was cancelled.
    walk_clear: AtomicBool,
    /// Also keep a [`WorldState`] per published snapshot.
    keep_world_state: AtomicBool,
    nav_world: Mutex<Option<Arc<NavWorld>>>,
    map_members: AtomicBool,
    script_nav_paint: Mutex<Option<host::ScriptNavPaint>>,
    /// The slot whose snapshot builds the projection scene (G1).
    scene_demand: demand::SceneDemand,
    /// Bumped whenever a publish reports `changed` or a slot's published
    /// state is dropped, so a poll can tell the shared snapshots moved
    /// without re-reading them.
    pub(crate) generation: AtomicU64,
}

impl FrameShared {
    pub(crate) fn new() -> Self {
        Self {
            walk_arms: WalkArms::default(),
            snapshots: Mutex::new(HashMap::new()),
            step_latch: Mutex::new(HashMap::new()),
            lifetime_resets: Mutex::new(HashSet::new()),
            walk_clear: AtomicBool::new(false),
            keep_world_state: AtomicBool::new(false),
            nav_world: Mutex::new(None),
            map_members: AtomicBool::new(false),
            script_nav_paint: Mutex::new(None),
            scene_demand: demand::SceneDemand::default(),
            generation: AtomicU64::new(0),
        }
    }

    pub(crate) fn walk_arms(&self) -> &WalkArms {
        &self.walk_arms
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn replace_walk_arms(&mut self, arms: WalkArms) {
        self.walk_arms = arms;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn publish_test_snapshot(
        &self,
        name: &str,
        snapshot: GameSnapshot,
        world_state: WorldState,
    ) {
        self.snapshots
            .lock()
            .expect("snapshots lock poisoned")
            .insert(
                name.to_owned(),
                SlotSnapshot {
                    snapshot,
                    world_state: Some(world_state),
                },
            );
    }

    pub(crate) fn set_keep_world_state(&self, keep: bool) {
        self.keep_world_state.store(keep, Ordering::Relaxed);
    }

    pub(crate) fn bind_world(&self, world: Option<Arc<NavWorld>>, map_members: bool) {
        *self.nav_world.lock().expect("nav_world lock poisoned") = world;
        self.map_members.store(map_members, Ordering::Relaxed);
    }

    pub(crate) fn bind_script_nav_paint(&self, paint: host::ScriptNavPaint) {
        *self
            .script_nav_paint
            .lock()
            .expect("script_nav_paint lock poisoned") = Some(paint);
    }

    /// Demand the projection scene of `slot`'s snapshot, or of none.
    pub(crate) fn set_scene_demand(&self, slot: Option<&str>) {
        self.scene_demand.set(slot);
    }

    #[cfg(test)]
    pub(crate) fn scene_demanded_for_test(&self, slot: &str) -> bool {
        self.scene_demand.wanted(slot)
    }

    pub(crate) fn take_walk_clear(&self) -> bool {
        self.walk_clear.swap(false, Ordering::Relaxed)
    }

    pub(crate) fn mark_walk_clear(&self) {
        self.walk_clear.store(true, Ordering::Relaxed);
    }

    /// Forget `name`'s step latch (a new walk steps on the next tick).
    pub(crate) fn clear_step_latch(&self, name: &str) {
        self.step_latch
            .lock()
            .expect("step_latch lock poisoned")
            .remove(name);
    }

    /// Read `name`'s latest published snapshot.
    pub(crate) fn with_snapshot<R>(
        &self,
        name: &str,
        f: impl FnOnce(&GameSnapshot) -> R,
    ) -> Option<R> {
        self.snapshots
            .lock()
            .expect("snapshots lock poisoned")
            .get(name)
            .map(|slot| f(&slot.snapshot))
    }

    /// Borrow the published snapshots for one confirmed group command.
    pub(crate) fn with_snapshots<R>(
        &self,
        f: impl FnOnce(&HashMap<String, SlotSnapshot>) -> R,
    ) -> R {
        f(&self.snapshots.lock().expect("snapshots lock poisoned"))
    }

    /// Read `name`'s latest published snapshot with its world state (only
    /// kept when the front end asked for it).
    pub(crate) fn with_world_state<R>(
        &self,
        name: &str,
        f: impl FnOnce(&GameSnapshot, &WorldState) -> R,
    ) -> Option<R> {
        let snapshots = self.snapshots.lock().expect("snapshots lock poisoned");
        let slot = snapshots.get(name)?;
        slot.world_state
            .as_ref()
            .map(|world| f(&slot.snapshot, world))
    }

    pub(crate) fn cancel_walk_on_manual_input(
        &self,
        name: &str,
        here: Option<(i32, i32, i32)>,
        frame: SlotFrameInput,
    ) -> bool {
        let cancelled = host::cancel_walk_arm_on_manual_input(
            name,
            &self.walk_arms,
            here.map(|(x, z, level)| WorldTile { x, z, level }),
            frame,
        );
        if cancelled {
            self.mark_walk_clear();
            self.generation.fetch_add(1, Ordering::Relaxed);
        }
        cancelled
    }

    pub(crate) fn take_lifetime_reset(&self, name: &str) -> bool {
        self.lifetime_resets
            .lock()
            .expect("lifetime_resets lock poisoned")
            .remove(name)
    }

    /// Publish `name`'s frame through `publish` into its retained snapshot;
    /// a session boundary ends the slot's walk. Returns whether the frame
    /// crossed a session boundary.
    pub(crate) fn publish(
        &self,
        name: &str,
        publish: impl FnOnce(&mut GameSnapshot) -> host::FrontendPublication,
    ) -> bool {
        let session_boundary = {
            let mut snapshots = self.snapshots.lock().expect("snapshots lock poisoned");
            if !snapshots.contains_key(name) {
                snapshots.insert(
                    name.to_owned(),
                    SlotSnapshot {
                        snapshot: GameSnapshot::new(),
                        world_state: None,
                    },
                );
            }
            let slot = snapshots
                .get_mut(name)
                .expect("the slot's snapshot was just ensured");
            let publication = publish(&mut slot.snapshot);
            if publication.changed || publication.session_boundary {
                self.generation.fetch_add(1, Ordering::Relaxed);
            }
            if self.keep_world_state.load(Ordering::Relaxed)
                && (publication.changed || slot.world_state.is_none())
            {
                slot.world_state = Some(WorldState::from_snapshot(&slot.snapshot));
            }
            publication.session_boundary
        };
        if session_boundary {
            self.end_session(name);
        }
        session_boundary
    }

    pub(crate) fn context<'a>(
        &'a self,
        slot: &'a str,
        observed: FrameObservation,
    ) -> FrameContext<'a> {
        FrameContext {
            slot,
            hold: observed.hold,
            session_boundary: observed.session_boundary,
            walk_cancelled: observed.walk_cancelled,
            shared: self,
        }
    }

    /// Step `name`'s armed walk one leg per player-info tick (a hop is sent
    /// once per server tick, not re-sent every frame). `step` sends the leg.
    pub(crate) fn follow_walk(
        &self,
        name: &str,
        facts: FollowFacts,
        step: impl FnOnce(&GameSnapshot, &mut host::WalkArm, Option<&NavWorld>, bool) -> bool,
    ) {
        let FollowFacts {
            here,
            tick,
            hold,
            host_move_owned,
        } = facts;
        let gate = crate::walk_permissions::WalkFollowGate {
            hold,
            host_move_owned,
        };
        if self.step_latched(name, tick, here) {
            return;
        }
        let Some(arm) = self.walk_arm_for(name) else {
            return;
        };
        let map_members = self.map_members.load(Ordering::Relaxed);
        let world = self
            .nav_world
            .lock()
            .expect("nav_world lock poisoned")
            .clone();
        let finished = {
            let snapshots = self.snapshots.lock().expect("snapshots lock poisoned");
            let Some(slot) = snapshots.get(name) else {
                return;
            };
            let mut arm = arm.lock().expect("arm lock poisoned");
            let refused = world.as_deref().is_some_and(|world| {
                host::observe_walk_arm_admission(
                    &slot.snapshot,
                    &mut arm,
                    world,
                    map_members,
                    Some(name),
                )
            });
            if refused || !crate::walk_permissions::manual_walk_may_follow(gate) {
                if refused {
                    self.mark_walk_clear();
                }
                return;
            }
            if !self.claim_step_latch(name, tick, here) {
                return;
            }
            step(&slot.snapshot, &mut arm, world.as_deref(), map_members)
        };

        if finished {
            self.mark_walk_clear();
        }
    }

    fn step_latched(&self, name: &str, tick: u64, here: (i32, i32, i32)) -> bool {
        self.step_latch
            .lock()
            .expect("step_latch lock poisoned")
            .get(name)
            == Some(&(tick, here))
    }

    fn claim_step_latch(&self, name: &str, tick: u64, here: (i32, i32, i32)) -> bool {
        let mut latch = self.step_latch.lock().expect("step_latch lock poisoned");
        if latch.get(name) == Some(&(tick, here)) {
            return false;
        }
        latch.insert(name.to_string(), (tick, here));
        true
    }

    fn walk_arm_for(&self, name: &str) -> Option<Arc<host::SharedMutex<host::WalkArm>>> {
        self.walk_arms
            .lock()
            .expect("walk_arms lock poisoned")
            .get(name)
            .cloned()
    }

    /// End `name`'s session: its armed walk is cancelled and its step latch
    /// cleared. Returns whether a walk was armed.
    fn end_session(&self, name: &str) -> bool {
        self.step_latch
            .lock()
            .expect("step_latch lock poisoned")
            .remove(name);
        let removed = self
            .walk_arms
            .lock()
            .expect("walk_arms lock poisoned")
            .remove(name);
        let Some(arm) = removed else {
            return false;
        };
        host::cancel_walk_arm(
            Some(name),
            &mut arm.lock().expect("arm lock poisoned"),
            None,
            "SessionEnded",
        );
        true
    }

    /// A slot spawn or removal under `name`: forget everything published for
    /// the previous client of that name and end its session. Returns whether
    /// a walk was armed.
    pub(crate) fn end_lifetime(&self, name: &str) -> bool {
        self.generation.fetch_add(1, Ordering::Relaxed);
        self.snapshots
            .lock()
            .expect("snapshots lock poisoned")
            .remove(name);
        self.lifetime_resets
            .lock()
            .expect("lifetime_resets lock poisoned")
            .insert(name.to_string());
        self.end_session(name)
    }
}

/// One frame's facts the armed-walk follow needs.
pub(crate) struct FollowFacts {
    pub(crate) here: (i32, i32, i32),
    pub(crate) tick: u64,
    pub(crate) hold: bool,
    pub(crate) host_move_owned: bool,
}

/// The host-play operations the slot frame applies to the client type `C`.
/// This crate cannot name the client type, so [`slot_frame`] takes them as
/// values and the call site passes host-play's own functions, whose types
/// fix `C` (and the client-generation type `G`).
pub(crate) struct ClientOps<H, P, T, S, L = NoLiveFrame> {
    /// The player's world tile, once a local player decodes.
    pub(crate) here: H,
    /// Publish the frame into the slot's snapshot against its generations.
    pub(crate) publish: P,
    /// The client's player-info tick.
    pub(crate) tick: T,
    /// Send the armed walk's next leg.
    pub(crate) step: S,
    live: L,
}

pub(crate) struct NoLiveFrame;

pub(crate) trait LiveClientFrame<C>: Send + Sync + 'static {
    fn run(&self, client: &mut C, name: &str, frame: SlotFrameInput);
}

impl<C> LiveClientFrame<C> for NoLiveFrame {
    fn run(&self, _: &mut C, _: &str, _: SlotFrameInput) {}
}

impl<C, F> LiveClientFrame<C> for F
where
    F: Fn(&mut C, &str, SlotFrameInput) + Send + Sync + 'static,
{
    fn run(&self, client: &mut C, name: &str, frame: SlotFrameInput) {
        self(client, name, frame);
    }
}

impl<H, P, T, S> ClientOps<H, P, T, S, NoLiveFrame> {
    /// Bundle the operations; the bounds give a closure argument (`tick`)
    /// its client type from the host-play functions passed beside it.
    pub(crate) fn new<C, G>(here: H, publish: P, step: S, tick: T) -> Self
    where
        H: Fn(&C) -> Option<(i32, i32, i32)>,
        P: Fn(&mut G, &mut GameSnapshot, &C) -> host::FrontendPublication,
        S: Fn(&mut C, &mut host::WalkArm, host::FollowFrame<'_>) -> bool,
        T: Fn(&C) -> u64,
    {
        Self {
            here,
            publish,
            tick,
            step,
            live: NoLiveFrame,
        }
    }
}

impl<H, P, T, S, L> ClientOps<H, P, T, S, L> {
    #[cfg(feature = "live-harness")]
    pub(crate) fn with_live_frame<F>(self, live: F) -> ClientOps<H, P, T, S, F> {
        ClientOps {
            here: self.here,
            publish: self.publish,
            tick: self.tick,
            step: self.step,
            live,
        }
    }
}

/// Everything the per-frame closure captures for one slot: the shared frame
/// state, the client hook, the host-play operations and the client generations.
struct SlotFrameCtx<G, H, P, T, S, L> {
    shared: Arc<FrameShared>,
    hook: Arc<dyn FrameHook>,
    ops: ClientOps<H, P, T, S, L>,
    gens: Mutex<HashMap<String, G>>,
}

/// The per-frame closure the core hands host-play for every slot.
pub(crate) fn slot_frame<C, G, H, P, T, S, L>(
    shared: Arc<FrameShared>,
    hook: Arc<dyn FrameHook>,
    ops: ClientOps<H, P, T, S, L>,
) -> impl Fn(&mut C, &str, SlotFrameInput) + Send + Sync + 'static
where
    C: Any,
    G: Default + Send + 'static,
    H: Fn(&C) -> Option<(i32, i32, i32)> + Send + Sync + 'static,
    P: Fn(&mut G, &mut GameSnapshot, &C) -> host::FrontendPublication + Send + Sync + 'static,
    T: Fn(&C) -> u64 + Send + Sync + 'static,
    S: Fn(&mut C, &mut host::WalkArm, host::FollowFrame<'_>) -> bool + Send + Sync + 'static,
    L: LiveClientFrame<C>,
{
    let ctx = SlotFrameCtx {
        shared,
        hook,
        ops,
        gens: Mutex::new(HashMap::new()),
    };
    move |client, name, frame| run_slot_frame(&ctx, client, name, frame)
}

/// One slot's frame: publish it, run the front end's hook and live frame,
/// then follow the armed walk. The per-frame body [`slot_frame`] returns.
fn run_slot_frame<C, G, H, P, T, S, L>(
    ctx: &SlotFrameCtx<G, H, P, T, S, L>,
    client: &mut C,
    name: &str,
    frame: SlotFrameInput,
) where
    C: Any,
    G: Default + Send + 'static,
    H: Fn(&C) -> Option<(i32, i32, i32)> + Send + Sync + 'static,
    P: Fn(&mut G, &mut GameSnapshot, &C) -> host::FrontendPublication + Send + Sync + 'static,
    T: Fn(&C) -> u64 + Send + Sync + 'static,
    S: Fn(&mut C, &mut host::WalkArm, host::FollowFrame<'_>) -> bool + Send + Sync + 'static,
    L: LiveClientFrame<C>,
{
    let SlotFrameCtx {
        shared,
        hook,
        ops,
        gens,
    } = ctx;
    let hold = frame.hold;
    let host_move_owned = frame.host_move_owned;
    let walk_cancelled = shared.cancel_walk_on_manual_input(name, (ops.here)(client), frame);
    let session_boundary = {
        let mut gens = gens.lock().expect("gens lock poisoned");
        if shared.take_lifetime_reset(name) {
            gens.remove(name);
        }
        if !gens.contains_key(name) {
            gens.insert(name.to_owned(), G::default());
        }
        let last = gens
            .get_mut(name)
            .expect("the slot's gens were just ensured");
        shared.publish(name, |snapshot| {
            snapshot.set_loc_projection_wanted(shared.scene_demand.wanted(name));
            snapshot.set_widgets_wanted(false);
            (ops.publish)(last, snapshot, client)
        })
    };
    hook.frame(
        client,
        name,
        &shared.context(
            name,
            FrameObservation {
                hold,
                session_boundary,
                walk_cancelled,
            },
        ),
    );
    ops.live.run(client, name, frame);
    let Some(here) = (ops.here)(client) else {
        return;
    };
    let facts = FollowFacts {
        here,
        tick: (ops.tick)(client),
        hold,
        host_move_owned,
    };
    shared.follow_walk(name, facts, |snapshot, arm, world, members| {
        (ops.step)(
            client,
            arm,
            host::FollowFrame {
                snapshot,
                world,
                here,
                map_members: members,
                slot: Some(name),
            },
        )
    });
}

/// Run the production slot-frame closure once with a caller-owned client.
/// This test-support entry keeps front ends from needing access to
/// `FrameContext` or the private slot-frame implementation. The last
/// argument is the client's operations: player tile, publication, walk step
/// and tick, as the production front ends pass them.
#[cfg(any(test, feature = "test-support"))]
pub fn run_frame_for_test<C, G, H, P, T, S>(
    client: &mut C,
    name: &str,
    hook: Arc<dyn FrameHook>,
    input: SlotFrameInput,
    (here, publish, step, tick): (H, P, S, T),
) where
    C: Any,
    G: Default + Send + 'static,
    H: Fn(&C) -> Option<(i32, i32, i32)> + Send + Sync + 'static,
    P: Fn(&mut G, &mut GameSnapshot, &C) -> host::FrontendPublication + Send + Sync + 'static,
    T: Fn(&C) -> u64 + Send + Sync + 'static,
    S: Fn(&mut C, &mut host::WalkArm, host::FollowFrame<'_>) -> bool + Send + Sync + 'static,
{
    let shared = Arc::new(FrameShared::new());
    let frame = slot_frame::<C, G, H, P, T, S, NoLiveFrame>(
        shared,
        hook,
        ClientOps::new::<C, G>(here, publish, step, tick),
    );
    frame(client, name, input);
}
