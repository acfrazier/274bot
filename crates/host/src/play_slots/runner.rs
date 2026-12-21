use std::sync::Arc;

use crate::ScriptRunPolicy;
use api::host_log;
use api::hostlog::{Category, Level};
use api::snapshot::{Family, GameSnapshot};
use client_adapter::{Client, SnapshotExt};

use crate::play_login::{should_handshake, RelogParkReason};
use crate::play_status::{publish_session_boundary_status, BoundarySample};
#[cfg(all(
    feature = "scenario-luau",
    any(feature = "live-harness", feature = "test-support")
))]
use crate::script_runtime::reset_script_nav;
use crate::script_runtime::{
    nav_world_state_for_observe, observe_script_inv, script_slot, ScriptInvGate, WorldStateNeeds,
};
#[cfg(feature = "js")]
use crate::script_runtime::{project_npc_boxes_for_isolate_snapshot, projected_npc_boxes};
#[cfg(feature = "test-support")]
use crate::tick_engine_test_support::{BeforeFrameFlags, TickEngineTestHook};
use crate::{login_readiness, RandomStatus};

use super::catalog::active_guardian_event_name;
use super::frame::{
    dispatch_client_frame, project_slot_frame_host_move_owned, script_evidence_dirty,
};
use super::observe_ctx::{dispatch_frame_tail, FrameTail, SlotObserveCtx};
use super::status_row::{FrameStatusInput, PublishedFrameStatus};
#[cfg(all(
    feature = "scenario-luau",
    any(feature = "live-harness", feature = "test-support")
))]
use super::title::SlotTickBusy;
use super::worker::SlotThreadArgs;

/// Per-ingame-stretch state machine advancing frames, status, and script observe.
pub(super) struct SlotFrameRunner<'a> {
    pub(super) ctx: SlotObserveCtx<'a>,
    mainland: bool,
    #[cfg(feature = "js")]
    public_world_profile: bool,
    mainland_sent: bool,
    pub(super) nav_snapshot: GameSnapshot,
    pub(super) welcome: login_readiness::LoginReadiness,
    pub(super) status_row_hint: std::cell::Cell<usize>,
    pub(super) status_cache: std::cell::RefCell<Option<super::status_row::FrameStatusCache>>,
    title_park_reason: &'a mut Option<RelogParkReason>,
}

/// Frame-level inputs passed into `script_observe_cached_with_channels`.
pub(super) struct ObservePassInput<'a> {
    pub(super) up: bool,
    pub(super) here: Option<(i32, i32, i32)>,
    pub(super) hold: bool,
    pub(super) guardian_hold: bool,
    pub(super) ours: bool,
    pub(super) guardian_active_event: Option<&'a str>,
    pub(super) inv: Option<&'a [(i32, i32)]>,
    #[cfg(feature = "js")]
    pub(super) npc_boxes: Option<&'a [script::native::snapshot_source::NpcBoxInput]>,
    #[cfg(feature = "js")]
    pub(super) broker_world: crate::script_channels::BrokerWorld,
}

/// One frame's script/nav facts gathered while the nav locks are held.
pub(super) struct NavStepFacts {
    pub(super) script_state: Option<script::RunState>,
    pub(super) running: bool,
    pub(super) nav_facts: bool,
    pub(super) tick_edge: bool,
    pub(super) manual_guard_observed: bool,
    pub(super) nav_owned: bool,
    pub(super) nav_armed: bool,
}

/// This frame's boolean state, bundled so the frame-phase methods stay under
/// the boolean-parameter threshold. The flags are computed as the frame
/// advances: `session_boundary` and `ready` first, then `hold` and
/// `guardian_hold`, then `client_active`, then `manual`.
pub(super) struct FrameFlags {
    pub(super) session_boundary: bool,
    pub(super) ready: bool,
    pub(super) hold: bool,
    pub(super) guardian_hold: bool,
    pub(super) client_active: bool,
    pub(super) manual: bool,
}

/// This frame's gathered state, computed before the frame is dispatched: the
/// condition, readiness, holds, queued input and nav facts. All owned.
struct GatheredFrame {
    condition: api::condition::BotCondition,
    ready: bool,
    welcome_step: login_readiness::WelcomeStep,
    flags: FrameFlags,
    frame_input: super::frame::SlotFrameInput,
    wires: std::collections::VecDeque<crate::play_wires::WireCmd>,
    facts: NavStepFacts,
}

impl<'a> SlotFrameRunner<'a> {
    pub(super) fn new(
        args: &'a SlotThreadArgs,
        username: &'a str,
        script_tick: &'a mut u64,
        title_park_reason: &'a mut Option<RelogParkReason>,
    ) -> Self {
        let mainland = match &args.connection {
            crate::play_bootstrap::PlayConnection::Direct(options) => options.mainland,
            crate::play_bootstrap::PlayConnection::Bound { mainland, .. } => *mainland,
        };
        #[cfg(feature = "js")]
        let public_world_profile = args
            .connection
            .profile()
            .and_then(|profile| profile.public_worlds())
            .is_some();
        let slot_canlight = args.connection.profile().and_then(|p| p.canlight());
        let map_members = args
            .connection
            .profile()
            .map(|p| p.map_members())
            .unwrap_or(false);
        Self {
            ctx: SlotObserveCtx {
                args,
                username,
                slot_canlight,
                map_members,
                script_tick,
                last_nav_step: None,
                last_nav_step_pending_only: None,
                nav_world_state_cache: crate::script_runtime::NavWorldStateCache::default(),
                session_epoch: 0,
                debug_replies: crate::debug_replies::DebugReplies::default(),
            },
            mainland,
            #[cfg(feature = "js")]
            public_world_profile,
            mainland_sent: false,
            nav_snapshot: GameSnapshot::new(),
            welcome: login_readiness::LoginReadiness::default(),
            status_row_hint: std::cell::Cell::new(0),
            status_cache: std::cell::RefCell::new(None),
            title_park_reason,
        }
    }

    /// Gather this frame's condition, readiness, holds, queued input and nav
    /// facts, dispatch the script frame and advance the tick. All returned
    /// values are owned. The `Err` case carries the fenced owner-file early
    /// return.
    fn gather_frame_facts(
        &mut self,
        c: &mut Client,
        name: &str,
        status: &RandomStatus,
        session_boundary: bool,
        drain: &crate::DrainResult,
    ) -> Result<(GatheredFrame, bool), bool> {
        let condition = self.observe_condition_and_catalog(status, session_boundary, drain);
        let (ready, welcome_step) = self.welcome_readiness(c, session_boundary);
        let mut flags = FrameFlags {
            session_boundary,
            ready,
            hold: false,
            guardian_hold: false,
            client_active: c.ingame() && !session_boundary,
            manual: false,
        };
        self.holds_and_ready(&mut flags, status, &welcome_step);
        let (mut frame_input, wires, took_over) = self.take_frame_input(name, status, &flags);
        flags.manual = self.manual_fight_takeover(status, &flags, frame_input, took_over);
        let facts = self.step_manual_guard_and_nav_facts(c, name, &flags, drain.packet_delta);
        frame_input.host_move_owned =
            project_slot_frame_host_move_owned(facts.script_state, facts.nav_owned)
                || self.ctx.neural_combat_running();
        #[cfg(feature = "memory-profile")]
        crate::memory::client_frame(c, name, flags.hold, facts.script_state);
        let gathered = GatheredFrame {
            condition,
            ready,
            welcome_step,
            flags,
            frame_input,
            wires,
            facts,
        };
        (self.ctx.args.slot_frame)(c, name, gathered.frame_input);
        #[cfg(all(
            feature = "scenario-luau",
            any(feature = "live-harness", feature = "test-support")
        ))]
        if let Some(file) = self.ctx.file_dispatch() {
            if let Some(fenced) = self.owner_file_frame(
                c,
                name,
                file,
                gathered.flags.hold || gathered.flags.guardian_hold,
            ) {
                return Err(fenced);
            }
        }
        let frame_delivered = self.dispatch_script_frame(name, gathered.facts.script_state);
        self.mainland_hop(c, gathered.ready);
        *self.ctx.script_tick = self.ctx.script_tick.wrapping_add(drain.packet_delta);
        Ok((gathered, frame_delivered))
    }

    /// Keep the widget and side-tab views published for a script that runs
    /// or a host observer that reads them. A script's first tick, and an
    /// observer's first frame, see them populated before the policy catches
    /// up on the next drain.
    fn demand_widgets(&mut self, c: &mut Client, run_policy: &mut ScriptRunPolicy) {
        let observed = self.widget_observers_attached();
        run_policy.set_widgets_pinned(observed);
        let demanded = observed
            || crate::script_runtime::script_active(&self.ctx.args.slot_scripts, self.ctx.username);
        if demanded && !self.nav_snapshot.widgets_wanted() {
            self.nav_snapshot.set_widgets_wanted(true);
            self.nav_snapshot.rebuild_family(c, Family::Widgets);
            self.nav_snapshot.rebuild_family(c, Family::SideTabs);
        }
    }

    fn widget_observers_attached(&self) -> bool {
        #[cfg(any(
            test,
            feature = "live-harness",
            feature = "test-support",
            feature = "memory-profile"
        ))]
        if self.ctx.args.slot_catalog_core.configured()
            || self.ctx.args.slot_paired_core.configured()
        {
            return true;
        }
        #[cfg(feature = "test-support")]
        if self.ctx.args.post_host_frame.is_some() || TickEngineTestHook::current().is_some() {
            return true;
        }
        #[cfg(all(
            feature = "scenario-luau",
            any(feature = "live-harness", feature = "test-support")
        ))]
        if self.ctx.file_dispatch().is_some() {
            return true;
        }
        false
    }

    /// Publish this frame's status row and gather the observer's nav world
    /// state for the observe pass.
    fn publish_and_observe_inputs(
        &mut self,
        c: &mut Client,
        input: &FrameStatusInput<'_>,
        facts: &NavStepFacts,
    ) -> (PublishedFrameStatus, Option<Arc<nav_planner::WorldState>>) {
        let published = self.publish_frame_status(c, input);
        let nav_state = self.observe_inputs(&published, facts);
        (published, nav_state)
    }

    pub(super) fn observe_frame(
        &mut self,
        c: &mut Client,
        run_sends: u32,
        status: &RandomStatus,
        run_policy: &mut ScriptRunPolicy,
        (outer_snapshot, drain, snapshot_was_ingame): (&mut GameSnapshot, crate::DrainResult, bool),
    ) -> bool {
        std::mem::swap(&mut self.nav_snapshot, outer_snapshot);
        let busy =
            self.observe_frame_inner(c, run_sends, status, run_policy, drain, snapshot_was_ingame);
        std::mem::swap(&mut self.nav_snapshot, outer_snapshot);
        busy
    }

    fn observe_frame_inner(
        &mut self,
        c: &mut Client,
        run_sends: u32,
        status: &RandomStatus,
        run_policy: &mut ScriptRunPolicy,
        drain: crate::DrainResult,
        snapshot_was_ingame: bool,
    ) -> bool {
        let name = self.ctx.username;
        self.demand_widgets(c, run_policy);
        #[cfg(all(
            feature = "scenario-luau",
            any(feature = "live-harness", feature = "test-support")
        ))]
        let _file_boundary = self.ctx.file_dispatch().map(|file| file.role.boundary());
        let setup = self.frame_setup(c, drain, snapshot_was_ingame);
        let (gathered, frame_delivered) =
            match self.gather_frame_facts(c, name, status, setup.1, &setup.0) {
                Ok(parts) => parts,
                Err(fenced) => return fenced,
            };
        #[cfg(feature = "test-support")]
        self.run_before_observe_hooks(c, name, gathered.facts.tick_edge);
        let publish_out = self.publish_and_observe_inputs(
            c,
            &FrameStatusInput {
                ready: gathered.ready,
                run_sends,
                status,
                session_boundary: setup.1,
                condition: gathered.condition,
                welcome_step: &gathered.welcome_step,
                dirty: setup.0.dirty,
                packet_delta: setup.0.packet_delta,
            },
            &gathered.facts,
        );
        #[cfg(not(feature = "test-support"))]
        let inv = observe_script_inv(
            ScriptInvGate {
                running: gathered.facts.running,
                tick_edge: gathered.facts.tick_edge,
            },
            &self.nav_snapshot,
        );
        #[cfg(feature = "test-support")]
        let test_inv = observe_script_inv(
            ScriptInvGate {
                running: gathered.facts.running,
                tick_edge: gathered.facts.tick_edge,
            },
            &self.nav_snapshot,
        )
        .map(<[_]>::to_vec);
        #[cfg(feature = "test-support")]
        let inv = test_inv.as_deref();
        #[cfg(feature = "js")]
        let npc_boxes = project_npc_boxes_for_isolate_snapshot(
            &self.ctx.args.slot_scripts,
            self.ctx.username,
            gathered.facts.tick_edge,
            || projected_npc_boxes(c),
        );
        let pass_input = ObservePassInput {
            up: publish_out.0.up,
            here: publish_out.0.here,
            hold: gathered.flags.hold,
            guardian_hold: gathered.flags.guardian_hold,
            ours: status.ours,
            guardian_active_event: active_guardian_event_name(status),
            inv,
            #[cfg(feature = "js")]
            npc_boxes: npc_boxes.as_deref(),
            #[cfg(feature = "js")]
            broker_world: if self.public_world_profile {
                publish_out.0.active_world.map_or(
                    crate::script_channels::BrokerWorld::Unavailable,
                    crate::script_channels::BrokerWorld::Public,
                )
            } else {
                crate::script_channels::BrokerWorld::Local
            },
        };
        #[cfg(feature = "neural-combat")]
        self.prepare_guardian_neural_frame();
        #[cfg(feature = "test-support")]
        let nav_snapshot_ref = &mut self.nav_snapshot;
        #[cfg(not(feature = "test-support"))]
        let nav_snapshot_ref = &self.nav_snapshot;
        let mut observation = self.ctx.run_observe(
            c,
            nav_snapshot_ref,
            &pass_input,
            (
                gathered.facts.tick_edge,
                script_evidence_dirty(setup.0.dirty),
            ),
            publish_out.1,
            run_policy,
        );
        let _ = observation.wrote;
        #[cfg(feature = "test-support")]
        self.run_after_observe_hooks(self.ctx.username, gathered.facts.tick_edge);
        #[cfg(feature = "test-support")]
        self.run_post_frame_observers(c, self.ctx.username);
        #[cfg(test)]
        self.record_proof_frame(
            self.ctx.username,
            observation.exclusive,
            gathered.facts.tick_edge,
        );
        observation.exclusive |=
            self.step_neural_combat_frame(c, &gathered.flags, gathered.facts.tick_edge);
        #[cfg(feature = "test-support")]
        let nav_snapshot_ref = &mut self.nav_snapshot;
        #[cfg(not(feature = "test-support"))]
        let nav_snapshot_ref = &self.nav_snapshot;
        dispatch_frame_tail(
            &mut self.ctx,
            c,
            nav_snapshot_ref,
            &pass_input,
            run_policy,
            FrameTail {
                wires: gathered.wires,
                exclusive: observation.exclusive,
                journal_paint_hidden: observation.journal_paint_hidden,
                frame_delivered,
                nav_facts: gathered.facts.nav_facts,
                tick_edge: gathered.facts.tick_edge,
                manual_guard_observed: gathered.facts.manual_guard_observed,
                running: gathered.facts.running,
            },
        )
    }

    /// Apply the outer `SlotLoop` drain and run the frame's opening hooks:
    /// the native test hook, the logged-out title pump, the session
    /// condition and the open-bank observation.
    fn frame_setup(
        &mut self,
        c: &mut Client,
        drain: crate::DrainResult,
        snapshot_was_ingame: bool,
    ) -> (crate::DrainResult, bool) {
        #[cfg(feature = "test-support")]
        self.bind_native_test_hook(c);
        if !c.ingame() {
            self.step_logged_out_title_frame(c);
        }
        let session_boundary = self.observe_boundary(c, drain, snapshot_was_ingame);
        if session_boundary && c.ingame() {
            self.start_session_condition(c);
        }
        self.ctx.args.slot_bank.observe_frame(&self.nav_snapshot);
        (drain, session_boundary)
    }

    #[cfg(feature = "test-support")]
    fn bind_native_test_hook(&mut self, c: &mut Client) {
        if let Some(test_hook) = TickEngineTestHook::bind_current_for_account(self.ctx.username) {
            test_hook.bind_client(c, self.ctx.username, Arc::clone(&self.ctx.args.slot_input));
        }
    }

    /// Publish session-boundary status from the single outer drain, resetting
    /// the slot's session references when the boundary landed.
    fn observe_boundary(
        &mut self,
        c: &mut Client,
        drain: crate::DrainResult,
        snapshot_was_ingame: bool,
    ) -> bool {
        #[cfg(feature = "memory-profile")]
        {
            if drain.session_changed {
                crate::work_oracle_profile::reset_session(self.ctx.username);
            }
            let latest_sequence = drain
                .gens
                .player_info
                .wrapping_sub(c.api_session_start_gens().player_info);
            crate::work_oracle_profile::receive_range(
                self.ctx.username,
                latest_sequence,
                drain.packet_delta,
            );
        }
        let session_boundary = publish_session_boundary_status(
            &self.ctx.args.slot_statuses,
            self.ctx.username,
            BoundarySample {
                session_changed: drain.session_changed,
                client_ingame: c.ingame(),
                snapshot_ingame: snapshot_was_ingame,
            },
        );
        if session_boundary {
            self.ctx.handle_session_boundary(c);
        }
        session_boundary
    }

    fn start_session_condition(&mut self, c: &mut Client) {
        self.ctx
            .args
            .slot_nav
            .lock()
            .expect("slot_nav mutex poisoned")
            .guard
            .condition
            .session_started(
                self.nav_snapshot.tick(),
                c.chat_seq() as i32,
                self.ctx
                    .args
                    .slot_world
                    .as_deref()
                    .and_then(crate::admission::condition_tables),
            );
    }

    /// Run the scenario file's owner frame; a fenced role stops this frame and
    /// reports the busy tick flag.
    #[cfg(all(
        feature = "scenario-luau",
        any(feature = "live-harness", feature = "test-support")
    ))]
    fn owner_file_frame(
        &mut self,
        c: &mut Client,
        name: &str,
        file: crate::scenario_luau::FileDispatch<'_>,
        held: bool,
    ) -> Option<bool> {
        use crate::scenario_luau::{OwnerInputs, WalkObservation};
        let args = self.ctx.args;
        let nav = WalkObservation::capture(&args.slot_nav.lock().expect("slot nav lock poisoned"));
        let slot = crate::script_runtime::script_slot_or_insert(&args.slot_scripts, name);
        let mut slot = slot.lock().expect("slot script lock poisoned");
        file.role.owner_frame(
            file.run,
            c,
            &self.nav_snapshot,
            Some(&mut slot),
            OwnerInputs {
                held,
                selected: args.file_data.selected.as_ref(),
                named_banks: &args.file_data.named_banks,
                start_hold: &args.file_data.start_hold,
                nav,
                arm: args.arm.as_ref(),
                statuses: &args.slot_statuses,
            },
        );
        if file.role.fenced() {
            reset_script_nav(&args.slot_nav, None);
            return Some(self.ctx.slot_requires_tick(SlotTickBusy {
                script_running: true,
                frame_delivered: false,
            }));
        }
        None
    }

    /// Operator pause parks ScriptRunner work, not BotHost client frames
    /// (`BotHost.ts:48-55`).
    fn dispatch_script_frame(
        &mut self,
        name: &str,
        script_state: Option<script::RunState>,
    ) -> bool {
        let mut frame_delivered = false;
        if matches!(
            script_state,
            Some(script::RunState::Starting | script::RunState::Running | script::RunState::Paused,)
        ) {
            if let Some(slot) = script_slot(&self.ctx.args.slot_scripts, name) {
                frame_delivered = dispatch_client_frame(&slot, name);
            }
        }
        frame_delivered
    }

    fn mainland_hop(&mut self, c: &mut Client, ready: bool) {
        if !self.mainland_sent && self.mainland && ready {
            api::interact::mainland_hop(c);
            self.mainland_sent = true;
            host_log!(Category::Lifecycle, Level::Info, "mainland hop queued");
        }
    }

    #[cfg(feature = "test-support")]
    fn run_before_observe_hooks(&mut self, c: &mut Client, name: &str, tick_edge: bool) {
        if let Some(test_hook) = TickEngineTestHook::current() {
            let tick_engine_suppressed_openchat = test_hook.before_snapshot_observe(
                name,
                &mut self.nav_snapshot,
                *self.ctx.script_tick as u32,
            );
            test_hook.before_frame(
                c,
                name,
                &self.nav_snapshot,
                *self.ctx.script_tick as u32,
                BeforeFrameFlags {
                    tick_edge,
                    suppressed_openchat: tick_engine_suppressed_openchat,
                },
            );
        }
    }

    /// Gather the observer's nav world state for this frame from the nav
    /// facts and the current snapshot.
    fn observe_inputs(
        &mut self,
        published: &PublishedFrameStatus,
        facts: &NavStepFacts,
    ) -> Option<Arc<nav_planner::WorldState>> {
        nav_world_state_for_observe(
            &mut self.ctx.nav_world_state_cache,
            published.here,
            &self.nav_snapshot,
            WorldStateNeeds {
                script_running: facts.nav_facts,
                nav_armed: facts.nav_armed,
                map_members: self.ctx.map_members,
            },
            self.ctx.session_epoch,
        )
    }

    #[cfg(test)]
    fn record_proof_frame(&self, name: &str, exclusive: bool, tick_edge: bool) {
        if crate::combat_proof::capture_enabled(name) {
            crate::combat_proof::record_frame(name, *self.ctx.script_tick, &self.nav_snapshot);
            crate::combat_proof::record_observation(
                name,
                *self.ctx.script_tick,
                &self.nav_snapshot,
                exclusive,
                tick_edge,
            );
            if let Some(status) = script_slot(&self.ctx.args.slot_scripts, name)
                .and_then(|slot| slot.lock().ok()?.native_status())
            {
                crate::combat_proof::record_status(name, &status, Some(*self.ctx.script_tick));
            }
        }
    }

    #[cfg(feature = "test-support")]
    fn run_after_observe_hooks(&self, name: &str, tick_edge: bool) {
        if let Some(test_hook) = TickEngineTestHook::current() {
            let status = script_slot(&self.ctx.args.slot_scripts, name)
                .and_then(|slot| slot.lock().ok()?.native_status());
            test_hook.after_frame(name, tick_edge, status);
        }
    }

    #[cfg(feature = "test-support")]
    fn run_post_frame_observers(&self, c: &mut Client, name: &str) {
        if let Some(observer) = &self.ctx.args.post_host_frame {
            observer(c, name);
        }
    }

    #[cfg(feature = "neural-combat")]
    fn prepare_guardian_neural_frame(&self) {
        let args = self.ctx.args;
        crate::script_neural::GuardianNeural {
            hub: &args.slot_neural.hub,
            scripts: &args.slot_scripts,
            combat_engine: &args.slot_neural.friendly.combat_engine,
            account: self.ctx.username,
            world: args.slot_world.clone(),
            snapshot: Some(&self.nav_snapshot),
            has_game_data: args.slot_neural.game_data.is_some(),
        }
        .prepare();
    }

    fn step_neural_combat_frame(
        &self,
        c: &mut Client,
        flags: &FrameFlags,
        tick_edge: bool,
    ) -> bool {
        #[cfg(feature = "neural-combat")]
        {
            let args = self.ctx.args;
            let guardian = crate::script_neural::GuardianNeural {
                hub: &args.slot_neural.hub,
                scripts: &args.slot_scripts,
                combat_engine: &args.slot_neural.friendly.combat_engine,
                account: self.ctx.username,
                world: args.slot_world.clone(),
                snapshot: Some(&self.nav_snapshot),
                has_game_data: args.slot_neural.game_data.is_some(),
            };
            let script = crate::script_neural::ScriptNeural {
                hub: &args.slot_neural.hub,
                scripts: &args.slot_scripts,
                combat_engine: &args.slot_neural.friendly.combat_engine,
                account: self.ctx.username,
                world: args.slot_world.clone(),
                snapshot: Some(&self.nav_snapshot),
                has_game_data: args.slot_neural.game_data.is_some(),
            };
            let started = script.begin();
            if self.ctx.neural_combat_running() {
                let mut bot = args.slot_nav.lock().expect("slot_nav mutex poisoned");
                if bot.has_route() || bot.guard.walk_guard.is_some() {
                    bot.clear_route();
                    bot.guard.walk_guard = None;
                }
            }
            let stepped = self.step_neural_hub(c, flags, tick_edge);
            let guardian_settled = guardian.settle(self.nav_snapshot.tick());
            if script.settle() || guardian_settled || started {
                args.slot_wake.wake();
            }
            stepped
        }
        #[cfg(not(feature = "neural-combat"))]
        {
            let _ = (c, flags, tick_edge);
            false
        }
    }

    #[cfg(feature = "neural-combat")]
    fn step_neural_hub(&self, c: &mut Client, flags: &FrameFlags, tick_edge: bool) -> bool {
        let args = self.ctx.args;
        let neural = &args.slot_neural;
        let name = self.ctx.username;
        if !c.ingame() {
            neural
                .hub
                .notify_session_exit(name, &self.nav_snapshot, c, neural.game_data.as_ref());
            return false;
        }
        if !tick_edge {
            return false;
        }
        let guardian_online = args.arm.fight.open().is_some_and(|(_, online)| online);
        if guardian_online && neural.hub.guardian_token(name).is_some() {
            return neural
                .hub
                .step_guardian_slot_tick(crate::neural_combat::NeuralSlotTickEnv {
                    account: name,
                    client: c,
                    snapshot: &self.nav_snapshot,
                    game_data: neural.game_data.as_ref(),
                    registry: &neural.friendly,
                    preferences: neural.preferences.as_ref(),
                    teams: &args.slot_teams,
                });
        }
        if flags.hold || flags.guardian_hold {
            return false;
        }
        neural
            .hub
            .step_slot_tick(crate::neural_combat::NeuralSlotTickEnv {
                account: name,
                client: c,
                snapshot: &self.nav_snapshot,
                game_data: neural.game_data.as_ref(),
                registry: &neural.friendly,
                preferences: neural.preferences.as_ref(),
                teams: &args.slot_teams,
            })
    }

    fn step_logged_out_title_frame(&mut self, c: &mut Client) {
        if c.take_title_login_request() {
            self.ctx.args.arm.arm_explicit_login();
            self.ctx.args.slot_wake.wake();
        }
        super::worker::sync_offline_title_state(self.ctx.args, self.ctx.username);
        if should_handshake(&self.ctx.args.arm, c.ingame()) {
            *self.title_park_reason = None;
        } else {
            let reason = self.ctx.args.arm.relog_park_reason();
            if *self.title_park_reason != Some(reason) {
                host_log!(
                    Category::Login,
                    Level::Info,
                    "relog decision park reason={reason}"
                );
                *self.title_park_reason = Some(reason);
            }
        }
    }
}
