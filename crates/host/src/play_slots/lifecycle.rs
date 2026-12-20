use std::panic::{catch_unwind, AssertUnwindSafe};
#[cfg(feature = "test-support")]
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::thread;
#[cfg(feature = "test-support")]
use std::time::Duration;

use crate::{wake_channel, FrameBuf, SlotInput, SlotPark, SlotRender, SlotWake};
use api::host_log;
use api::hostlog::{Category, Level};
use api::lifecycle::Intent;
use script::local_state::SlotState;
use vault::Profile;

#[cfg(all(
    feature = "scenario-luau",
    any(feature = "live-harness", feature = "test-support")
))]
use super::worker::FileSlotData;
use super::worker::{spawn_slot_thread, SlotThreadArgs};
use crate::play_login::{sync_profile_arm, SlotArm};
use crate::play_status::{lock_statuses, SlotStatus};
use crate::script_runtime::{
    nav_cell_or_insert, nav_cell_remove, script_slot_bind_incarnation, NavCell, ScriptSlot,
};
use crate::{public_worlds, Play};

#[derive(Clone, Copy, PartialEq, Eq)]
enum SlotRetirement {
    Stop,
    Reap,
}

/// Retire one failed lifetime's script state without replaying its poisoned
/// mutex on the UI thread. `stop` is still attempted to tear down a usable
/// isolate; a second cleanup panic is contained because the slot has already
/// been removed from the wall and cannot be observed again.
fn stop_retired_script(slot: ScriptSlot) {
    let stopped = catch_unwind(AssertUnwindSafe(|| {
        let mut script = slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        script.stop_removed();
    }))
    .is_ok();
    if stopped {
        slot.clear_poison();
    }
}

/// The per-lifetime spawn handles minted before the worker thread is built:
/// the render head, the park end and the worker wake end, plus the slot arm.
struct SpawnState {
    slot_render: Option<SlotRender>,
    park: SlotPark,
    worker_wake: SlotWake,
    arm: Arc<SlotArm>,
}

/// The values a fresh slot worker thread owns, moved in from the spawning
/// thread: profile, world round, input, bank and the per-lifetime spawn state.
struct SpawnPrep {
    profile: Profile,
    world_round: Option<public_worlds::WorldRound>,
    slot_input: Arc<SlotInput>,
    slot_bank: crate::slot_bank_memory::SlotBankMemory,
    slot_nav: Arc<NavCell>,
    state: SpawnState,
    #[cfg(feature = "js")]
    slot_channels: crate::script_channels::SlotChannels,
}

impl Play {
    /// Publish Stop before any join. The queue lock is taken only after the
    /// arm control lock has been released by `notify_retry_wait`; no shared
    /// status/script lock is held here.
    pub(crate) fn signal_slot_stop(&self, name: &str) {
        if let Some(arm) = self.slots.arms.get(name) {
            let connected = self.slot_connected(name);
            arm.post_intent(Intent::RemoveSlot);
            self.queue.lock().leave_owner(arm.queue_owner);
            if connected {
                host_log!(
                    Category::Lifecycle,
                    Level::Info,
                    slot = name,
                    "session exit reason=removal"
                );
            } else {
                host_log!(
                    Category::Lifecycle,
                    Level::Info,
                    slot = name,
                    "slot stop reason=removal"
                );
            }
        }
    }

    /// Retire all name-owned registries and return the worker handle without
    /// joining it. Registry guards are always released before stopping a
    /// removed script, so cleanup adds no script-wall -> script-slot edge.
    /// The unloaded run ends as a Stop's does: the script stops first, then
    /// [`SlotStatus::retire_script_run`] retires its row once, and only then
    /// is the row removed. Lock order is the Stop paths' (script, then
    /// statuses), never nested: each guard ends before the next is taken.
    fn take_slot_for_stop(&mut self, name: &str) -> Option<thread::JoinHandle<()>> {
        self.signal_slot_stop(name);
        self.slots.spawned.remove(name);
        self.slots.arms.remove(name);
        let wake = self.retire_slot_registries(name, SlotRetirement::Stop);
        let handle = self.slots.handles.remove(name);
        if let (Some(_), Some(wake)) = (&handle, wake) {
            wake.wake();
        }
        handle
    }

    /// Remove `name` from every name-owned registry, one guard at a time in
    /// the order scripts, statuses, cheats, wires, wire refusals, neural
    /// combat, navs, wakes, focus; no guard is held while taking the next.
    /// The removed script stops after the script wall is released. Only a
    /// Stop retires the run on the status row and drops it; a reaped worker
    /// keeps its terminal row for the operator. Returns the removed control
    /// wake so a Stop can wake its worker last.
    fn retire_slot_registries(
        &mut self,
        name: &str,
        retirement: SlotRetirement,
    ) -> Option<SlotWake> {
        let removed = self
            .scripting
            .scripts
            .lock()
            .expect("scripts mutex poisoned")
            .remove(name);
        if let Some(slot) = removed {
            stop_retired_script(slot);
        }
        if retirement == SlotRetirement::Stop {
            lock_statuses(&self.statuses).retain_mut(|status| {
                if status.username != name {
                    return true;
                }
                status.retire_script_run();
                false
            });
        }
        self.scripting
            .cheats
            .lock()
            .expect("cheats mutex poisoned")
            .remove(name);
        self.scripting
            .wires
            .lock()
            .expect("wires mutex poisoned")
            .remove(name);
        self.scripting
            .wire_refusals
            .lock()
            .expect("wire_refusals mutex poisoned")
            .remove(name);
        #[cfg(feature = "neural-combat")]
        self.scripting.neural_combat.remove_slot(name);
        nav_cell_remove(&self.nav.navs, name);
        let wake = self.slots.wakes.remove(name);
        if self.slots.focused.as_deref() == Some(name) {
            self.slots.focused = None;
            self.queue.lock().set_preferred_owner(None);
        }
        wake
    }

    /// Retire workers that ended without Stop while preserving their terminal
    /// status row for the operator. Joins are non-blocking because every
    /// selected handle has already finished. Registry guards are never nested;
    /// a removed script is stopped only after releasing the script wall.
    pub fn reap_finished_workers(&mut self) -> Vec<String> {
        let finished: Vec<String> = self
            .slots
            .handles
            .iter()
            .filter(|(_, handle)| handle.is_finished())
            .map(|(name, _)| name.clone())
            .collect();
        for name in &finished {
            self.retire_finished_worker(name);
        }
        finished
    }

    /// Remove one finished worker's registries and join its handle.
    fn retire_finished_worker(&mut self, name: &str) {
        let arm = self.slots.arms.remove(name);
        if let Some(arm) = arm.as_ref() {
            self.queue.lock().leave_owner(arm.queue_owner);
        }
        self.slots.spawned.remove(name);
        self.retire_slot_registries(name, SlotRetirement::Reap);
        if let Some(handle) = self.slots.handles.remove(name) {
            let _ = handle.join();
        }
    }

    /// Join workers whose threads have already finished, including
    /// asynchronous Stop. Frontends call this once per UI pump before
    /// sampling live arms.
    pub fn pump_worker_reaps(&mut self) {
        self.reap_finished_workers();
        self.reap_stopped_slots();
    }

    /// Stop and retire a slot without joining its worker on the caller.
    /// [`Play::reap_stopped_slots`] joins only handles already known finished.
    pub fn begin_stop_slot(&mut self, name: &str) {
        self.pump_worker_reaps();
        if self.slots.retiring.contains_key(name) {
            return;
        }
        if let Some(handle) = self.take_slot_for_stop(name) {
            self.slots.retiring.insert(name.to_string(), handle);
        }
    }

    /// Join completed asynchronous stops. `is_finished` makes every join in
    /// this method non-blocking. A cold wall lookup can still re-insert a
    /// nav cell after Stop removed it, so every Stop join drops it again.
    /// The worker itself holds its cell and never goes back to the wall.
    pub fn reap_stopped_slots(&mut self) {
        let finished: Vec<String> = self
            .slots
            .retiring
            .iter()
            .filter(|(_, handle)| handle.is_finished())
            .map(|(name, _)| name.clone())
            .collect();
        for name in finished {
            if let Some(handle) = self.slots.retiring.remove(&name) {
                let _ = handle.join();
                self.drop_stopped_nav_bot(&name);
            }
        }
    }

    fn drop_stopped_nav_bot(&self, name: &str) {
        if self.slots.spawned.contains(name) {
            return;
        }
        nav_cell_remove(&self.nav.navs, name);
    }

    /// Copy every status row into `out`, reusing its rows' buffers (see
    /// [`SlotStatus`]'s `clone_from`): no allocation when nothing grew.
    pub fn statuses_into(&self, out: &mut Vec<SlotStatus>) {
        out.clone_from(&lock_statuses(&self.statuses));
    }

    /// Whether `name`'s row reports a connected session, read in place.
    pub fn slot_connected(&self, name: &str) -> bool {
        lock_statuses(&self.statuses)
            .iter()
            .any(|status| status.username == name && status.connected)
    }

    /// Whether `name`'s stopped worker ([`Play::begin_stop_slot`]) has not
    /// exited yet. A respawn of the same name is refused until it has.
    pub fn slot_stopping(&self, name: &str) -> bool {
        self.slots
            .retiring
            .get(name)
            .is_some_and(|handle| !handle.is_finished())
    }

    /// Synchronous stop for CLI/tests and final teardown. UI removal uses
    /// [`Play::begin_stop_slot`] instead.
    pub fn stop_slot(&mut self, name: &str) {
        if let Some(handle) = self.slots.retiring.remove(name) {
            let _ = handle.join();
            self.drop_stopped_nav_bot(name);
            return;
        }
        if let Some(handle) = self.take_slot_for_stop(name) {
            let _ = handle.join();
            self.drop_stopped_nav_bot(name);
        }
    }

    /// Register a control arm without spawning a slot thread (panel unit
    /// tests that drive login/logout flags through [`Play::arm`]).
    pub fn attach_arm(&mut self, name: &str, arm: Arc<SlotArm>) {
        self.slots.arms.insert(name.to_string(), arm);
    }

    /// Arm plus an already-finished join handle. UI pumps must reap this
    /// before treating the name as a live background bot.
    #[cfg(feature = "test-support")]
    pub fn attach_finished_worker_for_test(&mut self, name: &str, arm: Arc<SlotArm>) {
        self.attach_arm(name, arm);
        self.slots.spawned.insert(name.to_string());
        let (exited, observe_exit) = std::sync::mpsc::channel();
        self.slots.handles.insert(
            name.to_string(),
            thread::spawn(move || {
                let _ = exited.send(());
            }),
        );
        observe_exit
            .recv()
            .expect("observer thread signals its exit");
        while !self.slots.handles[name].is_finished() {
            thread::yield_now();
        }
    }

    /// Arm plus a worker that runs until the returned sender is used or
    /// dropped, so a Stop leaves it [`Play::slot_stopping`] for as long as
    /// the caller holds it (a slow worker exit, deterministically).
    #[cfg(feature = "test-support")]
    pub fn attach_blocked_worker_for_test(
        &mut self,
        name: &str,
        arm: Arc<SlotArm>,
    ) -> std::sync::mpsc::Sender<()> {
        self.attach_arm(name, arm);
        self.slots.spawned.insert(name.to_string());
        let (release, released) = std::sync::mpsc::channel::<()>();
        self.slots.handles.insert(
            name.to_string(),
            thread::spawn(move || {
                let _ = released.recv();
            }),
        );
        release
    }

    /// Attach a worker that records its exit after the Play signals shutdown.
    #[cfg(feature = "test-support")]
    pub fn attach_stop_observed_worker_for_test(
        &mut self,
        name: &str,
        arm: Arc<SlotArm>,
    ) -> std::sync::mpsc::Receiver<()> {
        let stop = Arc::clone(&arm.stop);
        self.attach_arm(name, arm);
        self.slots.spawned.insert(name.to_string());
        let (exited, observe_exit) = std::sync::mpsc::channel();
        self.slots.handles.insert(
            name.to_string(),
            thread::spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    thread::sleep(Duration::from_millis(1));
                }
                let _ = exited.send(());
            }),
        );
        observe_exit
    }

    /// Spawn one more slot on this play's FIFO. No-op if `username` is
    /// already in the status list (already running). `None` arm behaves as
    /// [`SlotArm::new(profile.uid, true)`] — the slot logs in immediately
    /// (CLI/e2e); the panel passes a real arm so it can sit on the title.
    pub fn spawn_slot(
        &mut self,
        profile: Profile,
        input: Option<Arc<SlotInput>>,
        mailbox: Option<Arc<FrameBuf>>,
        arm: Option<Arc<SlotArm>>,
    ) {
        let username = profile.username.clone();
        if let Err(error) = self.try_spawn_slot(profile, input, mailbox, arm) {
            host_log!(stderr; Category::Lifecycle, Level::Error, slot = &username, "{error}");
        }
    }

    pub fn try_spawn_slot(
        &mut self,
        profile: Profile,
        input: Option<Arc<SlotInput>>,
        mailbox: Option<Arc<FrameBuf>>,
        arm: Option<Arc<SlotArm>>,
    ) -> Result<(), String> {
        self.connection.require_bot_operation()?;
        self.reap_finished_workers();
        if self
            .slots
            .retiring
            .get(&profile.username)
            .is_some_and(|handle| !handle.is_finished())
        {
            return Err(format!("slot {} is still stopping", profile.username));
        }
        if let Some(handle) = self.slots.retiring.remove(&profile.username) {
            let _ = handle.join();
        }
        let world_round = self.resolve_spawn_world_round(&profile)?;
        self.remember_profile(profile.clone());
        if self.slots.spawned.contains(&profile.username) {
            return Ok(());
        }
        let state = self.prepare_spawn_state(&profile, mailbox, arm);
        let username = profile.username.clone();
        let slot_input = input.unwrap_or_else(SlotInput::new);
        let slot_state = self
            .local_state
            .as_ref()
            .and_then(|state| state.slot_state(&username));
        let slot_nav = self.bind_slot_script_registries(
            &username,
            state.arm.slot_incarnation(),
            &slot_input,
            slot_state.as_ref(),
        );
        let slot_bank = self.resolve_slot_bank(&username, slot_state.as_ref());
        self.publish_slot_status_row(&username, world_round.as_ref());
        #[cfg(feature = "js")]
        let slot_channels = self.scripting.channels.slot(&profile.username);
        let args = self.slot_thread_args(SpawnPrep {
            profile,
            world_round,
            slot_input,
            slot_bank,
            slot_nav,
            state,
            #[cfg(feature = "js")]
            slot_channels,
        });
        spawn_slot_thread(args, &mut self.slots.handles);
        Ok(())
    }

    /// Register the spawn state and arm, and open the control wake; the
    /// handles feed the worker-thread args. The render head carries the
    /// arm's slot key, the one its queue owner and script seat use.
    fn prepare_spawn_state(
        &mut self,
        profile: &Profile,
        mailbox: Option<Arc<FrameBuf>>,
        arm: Option<Arc<SlotArm>>,
    ) -> SpawnState {
        self.slots.spawned.insert(profile.username.clone());
        let arm = arm.unwrap_or_else(|| SlotArm::new(profile.uid, true));
        sync_profile_arm(&arm, profile);
        self.slots
            .arms
            .insert(profile.username.clone(), Arc::clone(&arm));
        let (wake, park) = wake_channel();
        let slot_render = mailbox.map(|mailbox| SlotRender::new(arm.slot(), mailbox));
        #[cfg(feature = "render-test-hooks")]
        let slot_render = self.attach_render_test_control(slot_render, &profile.username);
        let worker_wake = wake.clone();
        self.slots.wakes.insert(profile.username.clone(), wake);
        SpawnState {
            slot_render,
            park,
            worker_wake,
            arm,
        }
    }

    /// Build the one argument bundle the slot worker thread owns from the
    /// spawn-prep values and the process's shared registries.
    fn slot_thread_args(&self, prep: SpawnPrep) -> SlotThreadArgs {
        SlotThreadArgs {
            connection: self.connection.clone(),
            profile: prep.profile,
            world_round: prep.world_round,
            slot_input: prep.slot_input,
            slot_render: prep.state.slot_render,
            park: Some(Arc::new(prep.state.park)),
            slot_wake: prep.state.worker_wake,
            arm: prep.state.arm,
            slot_cache: Arc::clone(&self.assets.cache),
            ifaces_template: self.assets.ifaces.clone(),
            ifaces_mut_template: self.assets.ifaces_mut_template.clone(),
            slot_queue: Arc::clone(&self.queue),
            slot_statuses: Arc::clone(&self.statuses),
            slot_scripts: Arc::clone(&self.scripting.scripts),
            slot_teams: Arc::clone(&self.scripting.teams),
            #[cfg(feature = "neural-combat")]
            slot_neural: self.neural_slot_data(),
            #[cfg(all(
                feature = "scenario-luau",
                any(feature = "live-harness", feature = "test-support")
            ))]
            file_scenario: Arc::clone(&self.harness.file_scenario),
            #[cfg(all(
                feature = "scenario-luau",
                any(feature = "live-harness", feature = "test-support")
            ))]
            file_data: self.file_slot_data(),
            #[cfg(feature = "js")]
            slot_channels: prep.slot_channels,
            slot_cheats: Arc::clone(&self.scripting.cheats),
            slot_wires: Arc::clone(&self.scripting.wires),
            slot_wire_refusals: Arc::clone(&self.scripting.wire_refusals),
            slot_nav: prep.slot_nav,
            slot_bank: prep.slot_bank,
            slot_manual_abort_pause: Arc::clone(&self.nav.pause_script_on_manual_walk_abort),
            slot_world: self.nav.world.clone(),
            slot_obj_names: Arc::clone(&self.assets.obj_names),
            #[cfg(any(
                test,
                feature = "live-harness",
                feature = "test-support",
                feature = "memory-profile"
            ))]
            slot_catalog_core: self.harness.catalog_core.clone(),
            #[cfg(any(
                test,
                feature = "live-harness",
                feature = "test-support",
                feature = "memory-profile"
            ))]
            slot_paired_core: self.harness.paired_core.clone(),
            slot_frame: Arc::clone(&self.per_frame),
            #[cfg(any(test, feature = "test-support"))]
            post_native_player_info: self.post_native_player_info.clone(),
            #[cfg(feature = "test-support")]
            post_host_frame: self.post_host_frame.clone(),
            slot_capacity: Arc::clone(&self.capacity),
        }
    }

    #[cfg(feature = "neural-combat")]
    fn neural_slot_data(&self) -> super::worker::NeuralSlotData {
        super::worker::NeuralSlotData {
            hub: Arc::clone(&self.scripting.neural_combat),
            friendly: Arc::clone(&self.scripting.friendly),
            preferences: self.nav.walk_globals_store.clone(),
            game_data: self.assets.game_data.clone(),
        }
    }

    #[cfg(all(
        feature = "scenario-luau",
        any(feature = "live-harness", feature = "test-support")
    ))]
    fn file_slot_data(&self) -> FileSlotData {
        FileSlotData {
            selected: self.assets.game_data.clone(),
            named_banks: Arc::clone(&self.assets.named_banks),
            start_hold: Arc::clone(&self.scripting.script_start_hold),
        }
    }

    /// The spawn's world round: the bound public-world list priced with the
    /// profile's world choice and this Play's auto-world default.
    fn resolve_spawn_world_round(
        &self,
        profile: &Profile,
    ) -> Result<Option<public_worlds::WorldRound>, String> {
        let Some((bound, worlds)) = self.bound_public_worlds() else {
            return Ok(None);
        };
        let default = self
            .auto_world
            .or_else(|| Self::endpoint_world_number(worlds, bound));
        public_worlds::WorldRound::new(worlds, profile.settings.world, default).map(Some)
    }

    /// The world number bound to this Play's client endpoint, if any.
    fn endpoint_world_number(
        worlds: &Arc<public_worlds::PublicWorlds>,
        bound: &crate::profile::ServerProfile,
    ) -> Option<u16> {
        worlds
            .by_endpoint(bound.client().game_host(), bound.client().game_port())
            .map(|world| world.number)
    }

    /// The bound server profile and its public-world list, if this Play's
    /// connection carries a launch profile with a public-world list.
    fn bound_public_worlds(
        &self,
    ) -> Option<(
        &crate::profile::ServerProfile,
        &Arc<public_worlds::PublicWorlds>,
    )> {
        let bound = self.connection.profile()?;
        let worlds = bound.public_worlds()?;
        Some((bound, worlds))
    }

    /// Attach a render-test control to the slot's render head when the
    /// harness configured one for this account.
    #[cfg(feature = "render-test-hooks")]
    fn attach_render_test_control(
        &self,
        slot_render: Option<SlotRender>,
        username: &str,
    ) -> Option<SlotRender> {
        slot_render.map(
            |render| match self.harness.render_test_controls.get(username) {
                Some(control) => render.with_test_control(Arc::clone(control)),
                None => render,
            },
        )
    }

    /// Bind the slot's script registries, local-state capability and nav bot
    /// before the worker can run. The script binds to `incarnation`, its
    /// arm's slot key, so its seat aligns with that arm's session gate.
    fn bind_slot_script_registries(
        &mut self,
        username: &str,
        incarnation: u64,
        slot_input: &SlotInput,
        slot_state: Option<&Arc<SlotState>>,
    ) -> Arc<NavCell> {
        let slot_script =
            script_slot_bind_incarnation(&self.scripting.scripts, username, incarnation);
        {
            let mut script = slot_script.lock().expect("slot_script mutex poisoned");
            script.bind_native_input(slot_input.authority());
            script.bind_world_members(self.connection.world_members());
        }
        slot_script
            .lock()
            .expect("slot_script mutex poisoned")
            .bind_quest_pairs(self.harness.quest_pairs.seat(
                username,
                self.connection.game_host(),
                self.connection.game_port(),
            ));
        Self::bind_slot_local_state(&slot_script, slot_state);
        self.scripting
            .cheats
            .lock()
            .expect("cheats mutex poisoned")
            .entry(username.to_owned())
            .or_default();
        self.scripting
            .wires
            .lock()
            .expect("wires mutex poisoned")
            .entry(username.to_owned())
            .or_default();
        self.bind_nav_bot_globals(username, &slot_script)
    }

    /// Bind the slot's local-state capability (T5.2): the process service
    /// plus the account identity, resolved here on the spawning thread
    /// from the composition's explicit root and namespace. A name the
    /// server would refuse at login gets none, with one warning line.
    fn bind_slot_local_state(slot_script: &ScriptSlot, slot_state: Option<&Arc<SlotState>>) {
        if let Some(state) = slot_state {
            slot_script
                .lock()
                .expect("slot_script mutex poisoned")
                .bind_local_state(Arc::clone(state));
        }
    }

    /// Seed the slot's nav bot with the script work scope and the process
    /// walk globals resolved for this spawn.
    fn bind_nav_bot_globals(&mut self, username: &str, slot_script: &ScriptSlot) -> Arc<NavCell> {
        let work_scope = slot_script
            .lock()
            .expect("slot script mutex is not poisoned")
            .work_scope();
        let cell = nav_cell_or_insert(&self.nav.navs, username);
        {
            let mut bot = cell.lock().expect("navs mutex poisoned");
            bot.work_scope = work_scope;
            bot.walk_globals = Some(Arc::clone(&self.nav.walk_globals));
            bot.walk_globals_store
                .clone_from(&self.nav.walk_globals_store);
        }
        cell
    }

    /// The slot thread's one handle on the account's bank memory and hint
    /// file, resolved here on the spawning thread.
    fn resolve_slot_bank(
        &mut self,
        username: &str,
        slot_state: Option<&Arc<SlotState>>,
    ) -> crate::slot_bank_memory::SlotBankMemory {
        let bank_memory = Arc::clone(
            self.scripting
                .bank_memories
                .entry(crate::slot_bank_memory::memory_key(username).into_owned())
                .or_default(),
        );
        let bank_hint = match (&self.local_state, slot_state) {
            (Some(composition), Some(state)) => Some(crate::slot_bank_memory::SlotHintPort::new(
                Arc::clone(composition.service()),
                state.identity(api::local_state::LocalStateDomain::BankHints),
            )),
            (Some(_), None) => {
                host_log!(
                    Category::BankOp,
                    Level::Warn,
                    slot = username,
                    "bank hints: the memory lives for this process only"
                );
                None
            }
            (None, _) => None,
        };
        crate::slot_bank_memory::SlotBankMemory::new(bank_memory, bank_hint)
    }

    /// Replace the slot's status row with a fresh one for this lifetime.
    fn publish_slot_status_row(
        &mut self,
        username: &str,
        world_round: Option<&public_worlds::WorldRound>,
    ) {
        let world = world_round.and_then(|round| self.world_number_at(round.index));
        let mut statuses = lock_statuses(&self.statuses);
        statuses.retain(|status| status.username != username);
        statuses.push(SlotStatus {
            username: username.to_owned(),
            world,
            ..SlotStatus::default()
        });
        drop(statuses);
    }

    /// The public world number at `index` when this Play's connection is bound
    /// to a public-world list; `None` for a legacy direct connection.
    fn world_number_at(&self, index: usize) -> Option<u16> {
        self.connection
            .profile()
            .and_then(|profile| profile.public_worlds())
            .map(|worlds| worlds.worlds[index].number)
    }
}

#[cfg(test)]
#[path = "lifecycle_tests.rs"]
mod lifecycle_tests;
