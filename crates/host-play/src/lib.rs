//! `host-play`: run vaulted profiles through the host kernel. The binary
//! unlocks a vault and runs the named profiles; the `scenario` crate's integration tests link
//! this library so it can poll per-slot state instead of scraping logs.

#![recursion_limit = "256"]

pub mod admission;
pub mod audio;
pub mod cache;
#[cfg(any(
    test,
    feature = "live-harness",
    feature = "test-support",
    feature = "memory-profile"
))]
pub mod catalog_core;
pub mod combat_engine;
#[cfg(any(
    test,
    feature = "live-harness",
    feature = "test-support",
    feature = "memory-profile"
))]
pub mod engine_speed;
#[cfg(any(
    test,
    feature = "live-harness",
    feature = "test-support",
    feature = "memory-profile"
))]
pub mod evidence_writer;
pub mod external_loader;
pub mod fd_limit;
pub mod friendly;
#[cfg(any(
    test,
    feature = "live-harness",
    feature = "test-support",
    feature = "memory-profile"
))]
pub mod live_env;
#[cfg(any(
    test,
    feature = "live-harness",
    feature = "test-support",
    feature = "memory-profile"
))]
pub mod live_gate;
#[cfg(any(
    test,
    feature = "live-harness",
    feature = "test-support",
    feature = "memory-profile"
))]
pub mod live_ports;
#[cfg(any(
    test,
    feature = "live-harness",
    feature = "test-support",
    feature = "memory-profile"
))]
pub mod live_start;
pub mod local_state;
#[cfg(any(feature = "neural-combat", feature = "live-harness", test))]
pub mod lockstep_gym;
pub mod login_readiness;
pub mod map_bind;
pub mod map_cache;
mod map_producer;
pub mod nav_assets;
#[cfg(feature = "neural-combat")]
pub mod neural_combat;
#[cfg(any(
    test,
    feature = "live-harness",
    feature = "test-support",
    feature = "memory-profile"
))]
pub mod paired_core;
pub mod passphrase;
pub mod profile;
pub mod profile_vault;
pub mod progress;
pub mod public_worlds;
pub mod quest_pair;
pub mod servers;
#[cfg(feature = "test-support")]
pub mod tick_engine_test_support;
pub mod walk_map;
#[cfg(feature = "js")]
pub use card_siblings::card_siblings;
pub use client::Transport;
pub use profile::{
    install_resource_root, parse_profile_args, parse_revision, GameDataStatus, NavLoadCounters,
    ProfileClass, ProfileOptions, ProfileSelection, ServerProfile, TemplatePreparation,
    TemplateStep, WorldMembersFact, WorldMembersSource, TEMPLATE_STEP_WAIT,
};
pub use servers::{proposed_vault, LaunchProfile, LaunchTransport, LaunchWorld, LoginKey, Servers};

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

pub use host::lock_order::{Mutex as SharedMutex, MutexGuard as SharedMutexGuard};

#[cfg(test)]
use client::client::Client;
pub use host::debug_enabled;
pub use host::set_debug;
pub use host::Host;
/// The random-event guardian's published status (see [`SlotStatus::random`]
/// — the chrome contract both the panel and the TUI bind).
pub use host::{RandomClaim, RandomStatus};
#[cfg(feature = "js")]
mod card_siblings;
mod debug_replies;
#[cfg(test)]
mod gatherer_recovery_live;
mod play_bootstrap;
mod play_fight;
mod play_login;
mod play_status;
mod play_wires;
mod resource_view;
mod rss;
mod scatter;
#[cfg(any(test, feature = "test-support", feature = "live-probe"))]
mod script_api_live_probe;
#[cfg(feature = "js")]
mod script_channels;
#[cfg(feature = "neural-combat")]
mod script_neural;
mod script_runtime;
mod script_team;
mod slot_bank_memory;
mod slot_condition;
mod walk_arm;
mod walk_permissions;
mod walk_plan;
#[cfg(feature = "memory-profile")]
pub(crate) mod work_oracle_profile;
pub use combat_engine::{
    CombatEngineMode, CombatEnginePreference, BUNDLED_PVE_POLICY, BUNDLED_PVP_POLICY,
    COMBAT_ENGINE_KEY,
};
pub use friendly::{
    canonical_friendly_key, normalize_config_name, FriendlyNameError, FriendlySet,
    FriendlyTargetConfig, FRIENDLY_TARGETS_KEY, MAX_EXTRA_FRIENDLY_NAMES, MAX_FRIENDLY_NAME_CHARS,
};
pub use map_bind::{
    bake_shipped_map_bundle, load_navpois, map_demand_manager, map_profile_descriptor, map_ready,
    map_ready_catalogue, map_ready_images, open_map_demand, open_map_ready_terrain,
    peek_map_catalogue, poll_map_status, reap_map_demand,
};
pub use map_cache::{
    MapCacheError, MapDemandHandle, MapJobStatus, MapProgress, MapStage, ReadyCatalogue,
    ReadyImages, ReadyMap,
};
pub use map_producer::{map_artifact_policies, NativeMapProducer};
pub use walk_arm::{
    arm_walk_on, cancel_walk_arm, cancel_walk_arm_on_manual_input, observe_walk_arm_admission,
    step_walk_arm_bank_fetch, step_walk_arm_follow, walk_arm_bank_fetch_freezes_follow, ArmRoute,
    FollowFrame, ManualWalkPrereqContext, NoPath, WalkArm, WalkArms, WalkRoute,
};
pub use walk_permissions::{DangerDecision, DangerLevel, WalkGlobals};
mod play_scripts;
pub use play_scripts::{PreparedScriptConfig, ScriptNavPaint, ScriptStartHandle};

#[cfg(feature = "test-support")]
pub use play_scripts::{
    register_guard_action_observer_for_test, GuardActionObserver, GuardDrinkAction,
};
mod play_slots;
mod play_state;
#[cfg(all(
    feature = "scenario-luau",
    any(feature = "live-harness", feature = "test-support")
))]
pub mod scenario_luau;
use host::{FrameBuf, SlotInput};
pub use host::{ManualMoveIntent, MouseOwner};
use nav_planner::world::NavWorld;
use play_bootstrap::PlayConnection;
pub use play_bootstrap::{
    default_pack_path, is_loopback_host, live_vault_passphrase, mint_game_password,
    mint_live_entries, mint_live_names, mint_vault_passphrase, profile_password, run, run_channels,
    run_prepared_template, run_prepared_template_and_state, run_with_io, run_with_profile,
    run_with_template, run_with_template_and_state, validate_play_host, PlayOptions,
    ProfilePlayOptions, SharedClientTemplate, ValidatedTemplate,
};
use play_login::{publish_queue_place, sync_profile_arm, SharedLoginQueue};
pub use play_login::{LoginLatchReason, SlotArm};
use play_slots::SlotFrame;
pub use play_slots::SlotFrameInput;
use play_state::{PlayHarnesses, PlayNav, PlayScripting, PlaySlots, PlayWorldAssets};
use play_status::{clear_startup_progress, lock_statuses};
pub use play_status::{
    copy_stream_bytes, owned_terminal_startup_error, player_here_tile, player_world_tile,
    SlotStatus, StartupPhase, WorkerTerminal,
};
pub use play_wires::{CheatRefusal, OpRef, WireCmd};
pub use resource_view::{
    background_bot_count, background_bots_ack_error, background_bots_acked,
    begin_persist_background_bots_ack, clear_background_bots_ack_error, LiveSlot,
};
#[cfg(target_os = "macos")]
pub use rss::current_footprint_and_peak_bytes;
#[cfg(target_os = "linux")]
pub use rss::current_rss_and_peak_bytes;
pub use rss::{count_tcp_to, current_resident_bytes, parse_lsof_established, sample_process};
pub use scatter::{scatter_tile_for, tele_args};
use script_runtime::*;
use walk_plan::{BankFetchFlight, FlightTarget, RouteOutcome};
pub use walk_plan::{PendingBankFetch, StepProgress};

use script::SlotScript;
use vault::Profile;

/// Running slots and their shared status. Slots drive `mainloop` until the
/// process exits; callers poll [`Play::statuses`] and then exit.
///
/// [`Play::spawn_slot`] can add a profile after the initial [`run_with_io`]
/// call; later slots share the same login FIFO, cache, and per-frame hook.
///
/// Flat slot model (M2): every profile owns **one** full `Client` on its
/// own slot thread — there is no channel head and no lean baton.
/// [`Play::focus`] only records which slot the panel samples (the old
/// head); switching focus never touches a socket. `profiles` keeps the
/// vault credentials for later spawns and reconnects.
pub struct Play {
    /// Shared status rows; panel tests push fakes here for `pump_status`.
    pub statuses: Arc<Mutex<Vec<SlotStatus>>>,
    /// Shared content: game data, cache and interface tables.
    assets: PlayWorldAssets,
    /// Worker threads, arms, credentials, focus and wake ends.
    slots: PlaySlots,
    /// Nav world, nav bots and walk permissions.
    nav: PlayNav,
    /// Compiled scripts and their per-slot queues and memories.
    scripting: PlayScripting,
    /// Dormant proof and test-harness handles.
    harness: Box<PlayHarnesses>,
    connection: PlayConnection,
    auto_world: Option<u16>,
    queue: SharedLoginQueue,
    per_frame: SlotFrame,
    #[cfg(any(test, feature = "test-support"))]
    post_native_player_info: Option<play_slots::PostFrameObserver>,
    #[cfg(feature = "test-support")]
    post_host_frame: Option<play_slots::PostFrameObserver>,
    /// Host-capacity registry: each slot thread registers its own record
    /// once and writes only that record per service.
    capacity: Arc<host::CapacityMonitor>,
    /// The process local-state service and the identities this Play's
    /// slots read and write under (T5.2); `None` for the legacy direct
    /// connection, which has no launch profile.
    local_state: Option<Arc<local_state::StateComposition>>,
}

const _: () = assert!(std::mem::size_of::<Play>() <= 720);

impl Play {
    /// Host-capacity registry the operator session evaluates at UI cadence.
    pub fn capacity(&self) -> &host::CapacityMonitor {
        &self.capacity
    }

    /// Applies to new manual and compiled-native walks; compat wiring is unchanged.
    pub fn set_walk_globals(&self, globals: WalkGlobals) {
        *self
            .nav
            .walk_globals
            .lock()
            .expect("walk_globals mutex poisoned") = globals;
    }

    /// Bind the cached preferences view shared by every walk admission.
    pub fn set_walk_globals_store(&mut self, preferences: local_state::Preferences) {
        for bot in self
            .nav
            .navs
            .lock()
            .expect("navs mutex poisoned")
            .values_mut()
        {
            bot.walk_globals_store = Some(preferences.clone());
        }
        self.nav.walk_globals_store = Some(preferences);
    }

    /// Return the cached worker-built walk preferences, or fail closed if cold or refused.
    pub fn walk_globals(&self) -> WalkGlobals {
        match self.nav.walk_globals_store.as_ref() {
            Some(preferences) => preferences
                .walk_globals()
                .unwrap_or_else(|_| WalkGlobals::fail_closed()),
            None => *self
                .nav
                .walk_globals
                .lock()
                .expect("walk_globals mutex poisoned"),
        }
    }

    /// Use the process local-state service the composition root opened
    /// (a frontend's), in place of the one this Play opened for itself, so
    /// one process has one writer for its state files. Before any slot is
    /// spawned; the legacy direct connection opens no state and is left
    /// as it is.
    pub fn adopt_local_state(&mut self, service: Arc<local_state::LocalStateService>) {
        if let Some(composition) = self.local_state.as_mut() {
            if Arc::ptr_eq(composition.service(), &service) {
                return;
            }
            if composition.service().root() != service.root() {
                api::host_log!(
                    api::hostlog::Category::Lifecycle,
                    api::hostlog::Level::Warn,
                    "local state: the composition's root {} replaces this Play's {}",
                    service.root().path().display(),
                    composition.service().root().path().display()
                );
            }
            *composition = Arc::new(composition.with_service(service));
        }
    }

    /// The retained process writer, for end-to-end composition tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn local_state_for_test(&self) -> Option<&Arc<local_state::LocalStateService>> {
        self.local_state.as_ref().map(|state| state.service())
    }

    /// Changes only owner pausing, never movement detection or cancellation.
    /// Shared by current workers and workers spawned after this call.
    pub fn set_pause_script_on_manual_walk_abort(&self, enabled: bool) {
        self.nav
            .pause_script_on_manual_walk_abort
            .store(enabled, std::sync::atomic::Ordering::Relaxed);
    }

    /// Whether the UI should show the most recent manual-cancellation detail.
    pub fn script_walk_cancelled_by_user(&self, name: &str) -> bool {
        self.nav
            .navs
            .lock()
            .expect("navs mutex poisoned")
            .get(name)
            .is_some_and(|bot| bot.manual_walk_cancelled_detail)
    }

    /// The immutable process profile, absent only for the legacy 274 entry.
    pub fn server_profile(&self) -> Option<&Arc<ServerProfile>> {
        self.connection.profile()
    }

    /// The account's last-seen bank (design-bank-snapshot §1.2): one copy
    /// of the memory's rows with their origin, for an operator walk arm.
    /// `name` is the typed username, looked up by the login identity it
    /// decodes to ([`slot_bank_memory::memory_key`]). `Unknown` with no
    /// rows for a never-observed or unknown account.
    pub fn bank_rows(&self, name: &str) -> nav_planner::bank_fetch::BankRows {
        slot_bank_memory::planner_rows(
            self.scripting
                .bank_memories
                .get(slot_bank_memory::memory_key(name).as_ref())
                .map(|memory| &memory.bank),
        )
    }

    /// WORLD membership bound to this process profile. Unknown is false.
    pub fn map_members(&self) -> bool {
        self.connection
            .profile()
            .map(|p| p.map_members())
            .unwrap_or(false)
    }

    /// Make `name` the focused slot — the one the panel samples (the old
    /// channel head). Focus is pure bookkeeping in the flat model: every
    /// slot is a full `Client` on its own thread, so switching focus never
    /// parks/adopts a socket. Unknown names are allowed (the wall may spawn
    /// them later). The newly focused slot is kicked so a parked thread
    /// re-reads its draw state (the panel's per-frame hook applies
    /// `set_draw` on the next tick).
    pub fn focus(&mut self, name: &str) {
        self.slots.focused = Some(name.to_string());
        let owner = self.slots.arms.get(name).map(|arm| arm.queue_owner);
        self.queue.lock().set_preferred_owner(owner);
        self.wake(name);
    }

    /// The focused slot's name, `None` when nothing is focused yet.
    pub fn focused(&self) -> Option<String> {
        self.slots.focused.clone()
    }

    /// The shared nav world (collision + transport graph) the slots route
    /// with, cloned from the same `Arc` the picker maps. `None` when no
    /// pack loaded.
    pub fn world(&self) -> Option<Arc<NavWorld>> {
        self.nav.world.clone()
    }

    pub fn game_data(&self) -> Option<Arc<api::game_data::SelectedGameData>> {
        self.assets.game_data.clone()
    }

    pub fn named_banks(&self) -> Arc<api::named_banks::NamedBankFacts> {
        Arc::clone(&self.assets.named_banks)
    }

    /// Kick one slot's parked frame loop. Generic UI/script wakes do not
    /// shorten protocol retry deadlines.
    pub fn wake(&self, name: &str) {
        if let Some(w) = self.slots.wakes.get(name) {
            w.wake();
        }
    }

    /// Observe the real worker's control wake pair without creating or
    /// replacing a channel. Unknown and retired names have no snapshot.
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    pub fn slot_wake_snapshot(&self, name: &str) -> Option<host::SlotWakeSnapshot> {
        self.slots.wakes.get(name).map(host::SlotWake::snapshot)
    }

    /// Bind explicit render inputs before the named slot starts.
    #[cfg(feature = "render-test-hooks")]
    pub fn set_render_test_control(
        &mut self,
        name: &str,
        control: Arc<dyn host::render_head::test_hooks::RenderTestControl>,
    ) -> Result<(), host::render::RenderError> {
        if self.slots.spawned.contains(name) || self.slots.retiring.contains_key(name) {
            return Err(host::render::RenderError::ConfigurationLocked);
        }
        self.harness
            .render_test_controls
            .insert(name.to_owned(), control);
        Ok(())
    }

    /// Kick every running slot (wall-policy changes like
    /// `only_render_selected` affect every member's draw state).
    pub fn wake_all(&self) {
        for w in self.slots.wakes.values() {
            w.wake();
        }
    }

    /// Snapshot of every slot's status.
    pub fn statuses(&self) -> Vec<SlotStatus> {
        lock_statuses(&self.statuses).clone()
    }

    /// The shared obj-id → name table (built from the cache once per
    /// `Play`). Harness evidence and scripts resolve item names through
    /// it.
    pub fn obj_names(&self) -> Arc<api::obj_names::ObjNames> {
        Arc::clone(&self.assets.obj_names)
    }

    /// Shared headed catalog proof handle. It is disabled by default.
    #[cfg(any(
        test,
        feature = "live-harness",
        feature = "test-support",
        feature = "memory-profile"
    ))]
    pub fn catalog_core_watch(&self) -> catalog_core::CoreWatch {
        self.harness.catalog_core.clone()
    }

    /// Shared headed pair proof handle. It is disabled by default.
    #[cfg(any(
        test,
        feature = "live-harness",
        feature = "test-support",
        feature = "memory-profile"
    ))]
    pub fn paired_core_watch(&self) -> paired_core::PairWatch {
        self.harness.paired_core.clone()
    }

    /// Blocks until every slot thread exits (slot threads run forever, so
    /// this only returns if a slot panicked).
    pub fn join(mut self) {
        for (_, handle) in std::mem::take(&mut self.slots.handles) {
            let _ = handle.join();
        }
    }

    /// The control arm for a running slot, `None` when the name is not
    /// running. The panel flips the arm's flags to login/logout/stop.
    pub fn arm(&self, name: &str) -> Option<Arc<SlotArm>> {
        self.slots.arms.get(name).cloned()
    }

    /// Whether `arm` is the current arm of a slot that has a status row.
    /// Reads the rows in place: nothing is copied or allocated, so a
    /// caller may ask every frame.
    pub fn holds_arm(&self, arm: &Arc<SlotArm>) -> bool {
        lock_statuses(&self.statuses)
            .iter()
            .any(|status| self.slot_holds_arm(&status.username, arm))
    }

    /// Whether the live arm of slot `name` is `arm`.
    fn slot_holds_arm(&self, name: &str, arm: &Arc<SlotArm>) -> bool {
        self.slots
            .arms
            .get(name)
            .is_some_and(|live| Arc::ptr_eq(live, arm))
    }

    /// Keep vault credentials for a later [`Play::spawn_slot`] / reconnect,
    /// and publish handshake-time settings to an already-running slot.
    pub fn remember_profile(&mut self, profile: Profile) {
        self.harness.quest_pairs.remember(&profile.username);
        self.scripting
            .friendly
            .remember_vault_profile(&profile.username);
        if let Some(arm) = self.slots.arms.get(&profile.username) {
            sync_profile_arm(arm, &profile);
        }
        self.slots
            .profiles
            .insert(profile.username.clone(), profile);
    }

    /// Canonical configured identities only; no credentials leave the vault owner.
    pub fn set_quest_accounts<'a>(&self, names: impl IntoIterator<Item = &'a str>) {
        self.harness.quest_pairs.set_accounts(names);
    }

    /// Immutable sorted identities for the per-account partner picker.
    pub fn quest_accounts(&self) -> Arc<[script::pair::AccountKey]> {
        self.harness.quest_pairs.accounts()
    }

    /// Give `name` focused priority. Existing membership moves to the front;
    /// otherwise the preference is remembered until this worker reaches
    /// Queueing and creates its own place.
    pub fn prefer_login(&self, name: &str) {
        let Some(arm) = self.slots.arms.get(name) else {
            return;
        };
        let event = {
            let mut q = self.queue.lock();
            q.prefer_owner(arm.queue_owner);
            publish_queue_place(
                &q,
                &mut lock_statuses(&self.statuses),
                name,
                arm.queue_owner,
            )
        };
        if let Some(event) = event {
            arm.publish_queued(event);
        }
    }

    /// Snapshot of the worker-owned login FIFO (front first).
    pub fn login_queue_uids(&self) -> Vec<i32> {
        self.queue.lock().queued_uids()
    }
}

/// Stop every worker before joining any of them, so one slot stuck in
/// cooperative shutdown cannot delay the stop signal for the rest.
impl Drop for Play {
    fn drop(&mut self) {
        let names: Vec<String> = self.slots.handles.keys().cloned().collect();
        for name in &names {
            self.signal_slot_stop(name);
            self.wake(name);
        }
        for name in names {
            self.stop_slot(&name);
        }
        for (_, handle) in self.slots.retiring.drain() {
            let _ = handle.join();
        }
    }
}

#[cfg(feature = "memory-profile")]
pub mod memory;

#[cfg(feature = "memory-profile")]
mod memory_diagnostics;

#[cfg(feature = "memory-profile")]
mod memory_slots;

#[cfg(feature = "memory-profile")]
mod memory_startup;

#[cfg(test)]
mod combat_proof;

#[cfg(all(test, feature = "live-harness", feature = "test-support"))]
mod walk_net_live_tests;

#[cfg(all(test, feature = "luau"))]
mod api_combat_live_tests;
#[cfg(test)]
mod api_gather_live_tests;
#[cfg(test)]
mod bank_core_live;
#[cfg(test)]
mod bank_fetch_closed_live;
#[cfg(test)]
mod bank_memory_live;
#[cfg(any(test, all(feature = "live-harness", feature = "test-support")))]
pub mod bank_npc_live;
#[cfg(test)]
mod slot_condition_live_tests;
#[cfg(test)]
mod survival_eat_live_tests;
#[cfg(test)]
mod tick_health_live_tests;

#[cfg(all(target_os = "linux", feature = "test-support"))]
pub use script_runtime::measures_captured_native_bank_pick_cpu;
#[cfg(feature = "test-support")]
pub use script_runtime::resolve_script_cross_zones_for_live_test;
#[cfg(all(test, feature = "live-harness", feature = "test-support"))]
mod buy_reply_probe_live;
#[cfg(test)]
mod gather_bait_live;
#[cfg(test)]
mod gather_held_live;
#[cfg(test)]
mod gather_return_live;
#[cfg(all(test, feature = "live-harness", feature = "test-support"))]
mod gather_tool_buy_live;

#[cfg(test)]
#[path = "quest_watch_live_tests.rs"]
mod quest_watch_live_tests;

#[cfg(test)]
mod nav_arrival_live_tests;

#[cfg(test)]
mod relog_live_tests;

#[cfg(test)]
mod walk_optins_live_tests;

#[cfg(all(test, feature = "live-harness", feature = "test-support"))]
#[path = "acquire_shop_live.rs"]
mod acquire_shop_live;
