#[cfg(any(feature = "js", feature = "luau"))]
use super::super::{route_inspect, PostedWalkOutcome};
use super::super::{InteractContext, NavCell, ScriptWall};
use super::drain::DrainedRunPolicyUpdate;
use super::observe::ObserveWake;
use crate::play_login::SlotArm;
use crate::{ScriptRunPolicy, SlotInput};
use api::snapshot::GameSnapshot;
use client_adapter::config::Cache;
use nav_planner::world::NavWorld;
use nav_planner::WorldState;
use std::collections::{HashMap, VecDeque};
use std::ops::Deref;
use std::sync::{Arc, Mutex};

/// The selected pack's Wilderness levels, lent to the script crate's combat
/// zone gate through the crate's own `WildernessLevels` trait.
#[derive(Debug, Clone, Copy)]
pub(super) struct PackWilderness<'a>(pub(super) nav_planner::contract::WildernessView<'a>);

impl script::native::WildernessLevels for PackWilderness<'_> {
    fn level(&self, tile: api::snapshot::WorldTile) -> i32 {
        self.0.level(tile)
    }
}

/// Paint ownership leaves the same locked observation that admits and drains
/// game work. The client flag is applied before this pump can rasterize.
#[derive(Default)]
pub(crate) struct ScriptObservation {
    pub wrote: bool,
    pub journal_paint_hidden: bool,
    /// A live nonzero native batch was drained; freeze follow for this key.
    pub exclusive: bool,
}

/// The observed run ended in this frame and its navigation is reset, once per
/// run: its published rows end with it, as in an explicit Stop
/// (`retire_script_run_status`). Runs under the slot lock, which keeps the
/// order script, then statuses. `None` is a caller without status rows.
pub(super) fn retire_run_status(statuses: Option<&Arc<Mutex<Vec<crate::SlotStatus>>>>, name: &str) {
    if let Some(statuses) = statuses {
        crate::play_scripts::retire_script_run_status(statuses, name);
    }
}

/// Snapshot argument passed by the host observer. The mutable form is used
/// only by the live tick-engine test hook at the ordered-dispatch boundary.
pub(crate) struct SnapshotArgument<'a> {
    pub(super) source: SnapshotSource<'a>,
    #[cfg(all(
        feature = "scenario-luau",
        any(feature = "live-harness", feature = "test-support")
    ))]
    pub(super) file: Option<crate::scenario_luau::FileDispatch<'a>>,
}

pub(super) enum SnapshotSource<'a> {
    ReadOnly(Option<&'a GameSnapshot>),
    Mutable(&'a mut GameSnapshot),
}

impl<'a> From<Option<&'a GameSnapshot>> for SnapshotArgument<'a> {
    fn from(snapshot: Option<&'a GameSnapshot>) -> Self {
        Self {
            source: SnapshotSource::ReadOnly(snapshot),
            #[cfg(all(
                feature = "scenario-luau",
                any(feature = "live-harness", feature = "test-support")
            ))]
            file: None,
        }
    }
}

impl<'a> From<&'a mut GameSnapshot> for SnapshotArgument<'a> {
    fn from(snapshot: &'a mut GameSnapshot) -> Self {
        Self {
            source: SnapshotSource::Mutable(snapshot),
            #[cfg(feature = "scenario-luau")]
            file: None,
        }
    }
}

impl SnapshotArgument<'_> {
    pub(super) fn read(&self) -> Option<&GameSnapshot> {
        match &self.source {
            SnapshotSource::ReadOnly(snapshot) => *snapshot,
            SnapshotSource::Mutable(snapshot) => Some(snapshot),
        }
    }

    pub(super) fn as_mut(&mut self) -> Option<&mut GameSnapshot> {
        match &mut self.source {
            SnapshotSource::ReadOnly(_) => None,
            SnapshotSource::Mutable(snapshot) => Some(snapshot),
        }
    }
}

#[cfg(all(
    feature = "scenario-luau",
    any(feature = "live-harness", feature = "test-support")
))]
impl<'a> SnapshotArgument<'a> {
    pub(crate) fn with_file(
        mut self,
        dispatch: Option<crate::scenario_luau::FileDispatch<'a>>,
    ) -> Self {
        self.file = dispatch;
        self
    }
}

impl Deref for SnapshotArgument<'_> {
    type Target = GameSnapshot;

    fn deref(&self) -> &Self::Target {
        self.read()
            .expect("snapshot access requires a published snapshot")
    }
}

/// Immutable host inputs shared across helpers within one observe pass.
pub(super) struct ObserveFrame<'f> {
    pub(super) name: &'f str,
    pub(super) up: bool,
    pub(super) tick_edge: bool,
    pub(super) wait_families_dirty: bool,
    pub(super) tick: u64,
    pub(super) here: Option<(i32, i32, i32)>,
    pub(super) inv: Option<&'f [(i32, i32)]>,
    pub(super) state: Option<Arc<WorldState>>,
    pub(super) bank_memory: Option<&'f parking_lot::RwLock<api::bank_memory::BankMemory>>,
    #[cfg(feature = "js")]
    pub(super) npc_boxes: Option<&'f [script::native::snapshot_source::NpcBoxInput]>,
    pub(super) obj_names: Option<&'f api::obj_names::ObjNames>,
    pub(super) scripts: &'f ScriptWall,
    pub(super) nav: &'f Arc<NavCell>,
    pub(super) world: &'f Option<Arc<NavWorld>>,
    pub(super) hold: bool,
    pub(super) guardian_hold: bool,
    pub(super) ours: bool,
    #[cfg(any(feature = "js", feature = "luau"))]
    pub(super) guardian_active_event: Option<&'f str>,
    pub(super) canlight: Option<&'f api::query::SparseBitset>,
    pub(super) slot_input: Option<&'f SlotInput>,
    pub(super) cache: Option<Arc<Cache>>,
    pub(super) obj_names_arc: Option<Arc<api::obj_names::ObjNames>>,
    pub(super) service_arm: Option<&'f SlotArm>,
    pub(super) teams: Option<&'f script::team::TeamHub>,
    pub(super) statuses: Option<&'f Arc<Mutex<Vec<crate::SlotStatus>>>>,
    pub(super) cure_poison: script::survival::CurePoison,
    #[cfg(all(
        feature = "scenario-luau",
        any(feature = "live-harness", feature = "test-support")
    ))]
    pub(super) file: Option<crate::scenario_luau::FileDispatch<'f>>,
}

impl<'f> ObserveFrame<'f> {
    pub(super) fn interact_context<'s>(
        &'s self,
        snapshot: &'s GameSnapshot,
        compatibility_scope: Option<api::identity::Scope>,
    ) -> InteractContext<'s> {
        InteractContext {
            snapshot,
            obj_names: self.obj_names,
            here: self.here,
            nav: self.nav,
            world: self.world,
            state: self.state.as_ref(),
            bank: self.bank_memory,
            name: self.name,
            compatibility_scope,
            cache: &self.cache,
            obj_names_arc: &self.obj_names_arc,
        }
    }

    pub(super) fn walk_arm(&self) -> super::super::ScriptWalkArm {
        super::super::ScriptWalkArm {
            here: self.here,
            world: self.world.clone(),
            nav: Arc::clone(self.nav),
            name: self.name.to_owned(),
            state: self.state.clone(),
            bank: super::super::slot_bank_memory::planner_rows(self.bank_memory),
        }
    }
}

/// Mutable state accumulated across one slot observe and dispatch pass.
#[derive(Default)]
pub(super) struct ObservePassState {
    pub(super) wrote: bool,
    pub(super) journal_paint_hidden: bool,
    pub(super) exclusive: bool,
    pub(super) interact: Vec<script::interact::QueuedInteract>,
    pub(super) pending_withdraw_x_active: bool,
    pub(super) pending_bank_op_active: bool,
    pub(super) slot_work_epoch: Option<u64>,
    pub(super) has_native_actions: bool,
    pub(super) has_approach_watch: bool,
    pub(super) walk_permissions: Option<script::native::WalkPermissions>,
    #[cfg(feature = "js")]
    pub(super) channel_generation: u64,
    #[cfg(feature = "js")]
    pub(super) channel_active: bool,
    pub(super) policy_runtime_generation: Option<u64>,
    pub(super) run_policy_update: Option<DrainedRunPolicyUpdate>,
    pub(super) loc_projection_wanted: bool,
    /// The script's own wait for the result of its own interaction, read after
    /// this frame's script tick; the host holds its auto-run press meanwhile.
    pub(super) script_wait: Option<crate::ScriptWait>,
    /// The Guardian's Fight child has rows to dispatch this frame, and may.
    pub(super) child_rows: bool,
    /// The slot's run state after this frame's tick, for the team hub.
    pub(super) run_state: Option<script::RunState>,
    /// The runtime generation of the run that state belongs to.
    pub(super) run_generation: u64,
}

/// Per-tick inputs passed into `tick_running_slot`.
pub(super) struct SlotTickInput<'a> {
    pub(super) wake: ObserveWake,
    pub(super) isolate_hold: bool,
    pub(super) walk_permissions: Option<script::native::WalkPermissions>,
    #[cfg(any(feature = "js", feature = "luau"))]
    pub(super) bank_selection: script::native::snapshot_source::BankSelectionInput,
    pub(super) nav: Option<&'a nav_planner::contract::NavLease>,
}

/// Snapshot of navigation outcomes posted to a script surface.
#[cfg(any(feature = "js", feature = "luau"))]
pub(super) struct PostedNavState {
    pub(super) teleports_enabled: bool,
    pub(super) walk: PostedWalkOutcome,
    pub(super) door_crossing: Option<(u64, Arc<nav_executor::DoorCrossing>)>,
    pub(super) walk_missing_carry: Vec<super::super::script_nav::MissingCarry>,
    pub(super) inspect_posted: route_inspect::PostedInspect,
    pub(super) bank_selection: script::native::snapshot_source::BankSelectionInput,
}

/// Host metadata for one drained batch of native/surface interactions.
pub(super) struct NativeInteractionMeta {
    pub(super) authority: script::native::HostAuthority,
    pub(super) request: script::interact::InteractReq,
    #[cfg(test)]
    pub(super) batch: u64,
    pub(super) bank_deposit: Option<Arc<script::native::BankDepositTrace>>,
    pub(super) compatibility_work_scope: Option<api::identity::Scope>,
}

/// The slot's host inputs for one observe pass, beside the driver and the
/// snapshot.
pub(crate) struct ObserveInputs<'i> {
    pub(crate) name: &'i str,
    pub(crate) up: bool,
    pub(crate) tick_edge: bool,
    pub(crate) wait_families_dirty: bool,
    pub(crate) tick: u64,
    pub(crate) here: Option<(i32, i32, i32)>,
    pub(crate) inv: Option<&'i [(i32, i32)]>,
    pub(crate) state: Option<Arc<WorldState>>,
    pub(crate) bank_memory: Option<&'i parking_lot::RwLock<api::bank_memory::BankMemory>>,
    #[cfg(feature = "js")]
    pub(crate) npc_boxes: Option<&'i [script::native::snapshot_source::NpcBoxInput]>,
    pub(crate) obj_names: Option<&'i api::obj_names::ObjNames>,
    pub(crate) scripts: &'i ScriptWall,
    pub(crate) cheats: &'i Arc<Mutex<HashMap<String, VecDeque<String>>>>,
    pub(crate) nav: &'i Arc<NavCell>,
    pub(crate) world: &'i Option<Arc<NavWorld>>,
    pub(crate) hold: bool,
    pub(crate) guardian_hold: bool,
    pub(crate) ours: bool,
    pub(crate) guardian_active_event: Option<&'i str>,
    pub(crate) canlight: Option<&'i api::query::SparseBitset>,
    pub(crate) slot_input: Option<&'i SlotInput>,
    pub(crate) cache: Option<Arc<Cache>>,
    pub(crate) obj_names_arc: Option<Arc<api::obj_names::ObjNames>>,
    #[cfg(feature = "js")]
    pub(crate) channels: Option<&'i super::super::script_channels::SlotChannels>,
    #[cfg(feature = "js")]
    pub(crate) channel_world: super::super::script_channels::BrokerWorld,
    pub(crate) run_policy: Option<&'i mut ScriptRunPolicy>,
    pub(crate) debug_replies: Option<&'i mut super::super::debug_replies::DebugReplies>,
    pub(crate) service_arm: Option<&'i SlotArm>,
    pub(crate) teams: Option<&'i script::team::TeamHub>,
    pub(crate) statuses: Option<&'i Arc<Mutex<Vec<crate::SlotStatus>>>>,
}
