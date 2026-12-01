//! `host-play`: run vaulted profiles through the host kernel. The binary
//! unlocks a vault and runs the named profiles; the `e2e` harness links
//! this library so it can poll per-slot state instead of scraping logs.

#![recursion_limit = "256"]

pub mod admission;
pub mod audio;
pub mod cache;
pub mod catalog_core;
pub mod engine_speed;
pub mod evidence_writer;
pub mod external_loader;
pub mod fd_limit;
pub mod live_gate;
pub mod live_ports;
pub mod live_start;
pub mod local_state;
pub mod login_readiness;
pub mod map_bind;
pub mod map_cache;
mod map_producer;
pub mod nav_assets;
pub mod paired_core;
pub mod passphrase;
pub mod profile;
pub mod profile_vault;
pub mod progress;
pub mod public_worlds;
pub mod quest_pair;
pub mod saved_data;
pub mod servers;
#[cfg(feature = "test-support")]
pub mod tick_engine_test_support;
pub mod walk_map;
pub use client::Transport;
pub use profile::{
    install_resource_root, parse_profile_args, parse_revision, GameDataStatus, NavLoadCounters,
    ProfileClass, ProfileOptions, ProfileSelection, ServerProfile, TemplatePreparation,
    TemplateStep, WorldMembersFact, WorldMembersSource, TEMPLATE_STEP_WAIT,
};
pub use servers::{
    proposed_vault, LaunchProfile, LaunchTransport, LaunchWorld, LoginKey, Servers, ServersError,
};

use std::collections::{HashMap, HashSet, VecDeque};
#[cfg(test)]
use std::panic::AssertUnwindSafe;
#[cfg(test)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub use host::lock_order::{Mutex as SharedMutex, MutexGuard as SharedMutexGuard};
use std::thread;
#[cfg(all(test, feature = "js"))]
use std::time::Duration;
#[cfg(all(test, feature = "js"))]
use std::time::Instant;

#[cfg(test)]
use api::interact::Driver;
#[cfg(test)]
use client::client::Client;
#[cfg(test)]
use client::client::LoginError;
use client::config::{Cache, IfType, IfTypeMut};
pub use host::debug_enabled;
#[cfg(test)]
use host::login_queue::{LoginBackoff, LoginQueue, Permit};
#[cfg(test)]
use host::prepare_client;
pub use host::set_debug;
pub use host::Host;
/// The random-event guardian's published status (see [`SlotStatus::random`]
/// — the chrome contract both the panel and the TUI bind).
pub use host::{RandomClaim, RandomStatus};
#[cfg(test)]
use parking_lot::Mutex as QueueMutex;
mod debug_replies;
#[cfg(test)]
mod gatherer_recovery_live;
mod instance_lock;
#[cfg(any(test, feature = "live-probe"))]
mod manual_click_live_probe;
mod play_bootstrap;
mod play_fight;
mod play_login;
mod play_status;
mod play_wires;
pub(crate) mod poison_hold;
mod resource_view;
mod rss;
mod scatter;
#[cfg(feature = "test-support")]
mod script_api_live_probe;
#[cfg(feature = "js")]
mod script_channels;
mod script_runtime;
mod slot_bank_memory;
mod slot_condition;
#[cfg(test)]
pub(crate) mod test_support;
mod walk_arm;
mod walk_permissions;
mod walk_plan;
#[cfg(feature = "memory-profile")]
pub(crate) mod work_oracle_profile;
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
    step_walk_arm_bank_fetch, step_walk_arm_follow, walk_arm_bank_fetch_freezes_follow,
    ManualWalkPrereqContext, NoPath, WalkArm, WalkArms, WalkRoute,
};
pub use walk_permissions::{DangerDecision, DangerLevel, WalkGlobals, NET_AVAILABLE};
mod play_scripts;
pub use play_scripts::{PreparedScriptConfig, ScriptNavPaint, ScriptStartHandle};

#[cfg(feature = "test-support")]
pub use play_scripts::{
    register_guard_action_observer_for_test, GuardActionObserver, GuardDrinkAction,
};
mod play_slots;
#[cfg(all(
    feature = "scenario-luau",
    any(feature = "live-harness", feature = "test-support")
))]
pub mod scenario_luau;
#[cfg(test)]
mod test_process;
#[cfg(test)]
use api::snapshot::{GameSnapshot, WorldTile};
#[cfg(test)]
use host::{wake_channel, DetectedRandom, Pump};
use host::{FrameBuf, SlotInput, SlotWake};
pub use host::{ManualMoveIntent, MouseOwner};
pub use instance_lock::{resolve_instance_permit, resolve_instance_permit_for, InstancePermit};
#[cfg(test)]
use nav_executor::Traveller;
#[cfg(test)]
use nav_planner::bank_fetch::BankStep;
#[cfg(test)]
use nav_planner::router::{find_with, FindOptions, Route};
use nav_planner::world::NavWorld;
#[cfg(test)]
use nav_planner::WorldState;
#[cfg(test)]
use play_bootstrap::bot_client_config;
use play_bootstrap::PlayConnection;
pub use play_bootstrap::{
    default_pack_path, is_loopback_host, live_vault_passphrase, mint_game_password,
    mint_live_entries, mint_live_names, mint_vault_passphrase, profile_password, run, run_channels,
    run_prepared_template, run_prepared_template_and_state, run_with_io, run_with_profile,
    run_with_template, run_with_template_and_state, validate_play_host, PlayOptions,
    ProfilePlayOptions, SharedClientTemplate, ValidatedTemplate,
};
#[cfg(test)]
use play_login::{
    apply_queue_wait, capture_login_authorization, configure_slot_world, drop_queue_place,
    enqueue_queue_place, granted_permit_world_is_current, login_retry_wait, on_login_success,
    permit_wait_cancelled, plan_login_retry, publish_login_latched_from_arm,
    refresh_slot_world_preference, server_hold, should_handshake, tick_flags, wait_for_permit,
    wait_for_transfer_response, GrantedReservation, PermitWait, WorldChoice,
    UNEXPECTED_LOGOUT_THRESHOLD, UNEXPECTED_LOGOUT_WINDOW,
};
use play_login::{publish_queue_place, sync_profile_arm, SharedLoginQueue};
pub use play_login::{LoginLatchReason, SlotArm};
use play_slots::SlotFrame;
pub use play_slots::SlotFrameInput;
#[cfg(all(test, feature = "js"))]
use play_slots::{end_slot_session, sync_script_login};
#[cfg(test)]
use play_slots::{observe_slot_catalog_and_paired, reset_slot_session_work};
#[cfg(test)]
use play_status::{
    apply_startup_phase, mark_login_started, publish_session_boundary_status,
    publish_startup_phase, publish_startup_progress, record_login_error, set_startup_phase,
    startup_phase_after_observation,
};
use play_status::{clear_startup_progress, lock_statuses};
pub use play_status::{
    copy_stream_bytes, owned_terminal_startup_error, player_here_tile, player_world_tile,
    SlotStatus, StartupPhase, WorkerTerminal,
};
#[cfg(test)]
use play_wires::dispatch_wires;
pub use play_wires::{CheatRefusal, WireCmd};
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

#[cfg(test)]
use script::ScriptCtx;
use script::SlotScript;
use vault::Profile;

/// The fat Client's inventory `(obj_id, count)` slots, zipped from the
/// TYPE_INV iface's linked obj ids/numbers (the server's `UPDATE_INV_FULL`
/// fills them each frame). The iface stores `obj_id + 1` (0 = empty), so
/// the view carries the real 0-based ids scripts resolve `has_item`
/// against — the same convention as `api::snapshot`'s inv view.
/// Short-lived: rebuilt per observe while the slot script is Running;
/// `None` when the inv tab is not bound yet. Reads the **side-tab-3**
/// inventory (the same lookup the snapshot's inv view uses) — a bare
/// first-TYPE_INV scan grabs whatever inventory component sorts first
/// (a bank/trade widget), which stays empty while the backpack is full.
#[cfg(test)]
fn inventory_from_ifaces(client: &Client) -> Option<Vec<(i32, i32)>> {
    let inv = api::snapshot::tab_inv_component(client, 3).and_then(|id| client.if_(id as usize))?;
    let (Some(ids), Some(counts)) = (&inv.link_obj_type, &inv.link_obj_number) else {
        return None;
    };
    Some(
        ids.iter()
            .zip(counts)
            .filter(|(id, _)| **id > 0)
            .map(|(id, n)| (*id - 1, *n))
            .collect(),
    )
}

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
    handles: HashMap<String, thread::JoinHandle<()>>,
    /// Stop-requested workers awaiting a non-blocking [`JoinHandle::is_finished`]
    /// reap. UI callers never join these while they are live.
    retiring: HashMap<String, thread::JoinHandle<()>>,
    connection: PlayConnection,
    auto_world: Option<u16>,
    /// Generated facts only when the profile cache matches a checked-in asset.
    game_data: Option<Arc<api::game_data::SelectedGameData>>,
    /// Frozen roster resolved once from selected access placements and the
    /// bound walk surface; the selector and isolates share these exact rows.
    named_banks: Arc<api::named_banks::NamedBankFacts>,
    cache: Arc<Cache>,
    /// The shared obj-id → name table every script ctx resolves `has_item`
    /// against (built once from `cache.objs`).
    obj_names: Arc<api::obj_names::ObjNames>,
    /// Dormant unless a visible catalog proof explicitly configures it.
    /// Slot threads feed it from the same snapshot publication used by scripts.
    catalog_core: catalog_core::CoreWatch,
    /// Dormant unless a visible pair proof explicitly configures it.
    paired_core: paired_core::PairWatch,
    quest_pairs: Arc<quest_pair::QuestPairCoordinator>,
    ifaces: Arc<Vec<Option<Box<IfType>>>>,
    ifaces_mut_template: Arc<Vec<Option<Arc<IfTypeMut>>>>,
    queue: SharedLoginQueue,
    per_frame: SlotFrame,
    #[cfg(any(test, feature = "test-support"))]
    post_native_player_info: Option<play_slots::PostFrameObserver>,
    #[cfg(feature = "test-support")]
    post_host_frame: Option<play_slots::PostFrameObserver>,
    spawned: HashSet<String>,
    arms: HashMap<String, Arc<SlotArm>>,
    /// Vault profiles keyed by username (a later spawn/reconnect looks up
    /// the password/uid here).
    profiles: HashMap<String, Profile>,
    /// The slot the panel currently samples (the old channel head). Pure
    /// bookkeeping: every slot is a full `Client` on its own thread.
    focused: Option<String>,
    /// Per-slot compiled scripts: the slot threads drive `on_is_up` /
    /// `on_game_tick` on each drain, the panel arms them via the
    /// [`Play::script_start`] family. Keyed by username (the identity the
    /// status rows and arms use).
    scripts: ScriptWall,
    /// Shared by operator and slot-thread starts; the copy scope owns its token.
    script_start_hold: Arc<Mutex<std::sync::Weak<String>>>,
    #[cfg(all(
        feature = "scenario-luau",
        any(feature = "live-harness", feature = "test-support")
    ))]
    file_scenario: Arc<std::sync::OnceLock<scenario_luau::FileRun>>,
    /// Same-process, same-world BroadcastChannel broker for paired parties.
    #[cfg(feature = "js")]
    channels: script_channels::ChannelBroker,
    /// Per-slot cheat commands the panel queued; each slot thread runs
    /// `api::interact::cheat` on its own Driver and flushes the socket.
    cheats: Arc<Mutex<HashMap<String, VecDeque<String>>>>,
    /// Per-slot wire commands the TUI queued (chat Continue/Answer, WASD
    /// walk); each slot thread runs them through `Interactions` on its own
    /// Driver and flushes the socket.
    wires: Arc<Mutex<HashMap<String, VecDeque<WireCmd>>>>,
    /// Per-uid nav bots: `ctx.walk` stores a route in the uid's bot and
    /// the slot pump polls `Traveller::follow` with it one step per
    /// player-info tick. One struct per bot on the pump — no per-bot nav
    /// thread.
    navs: Arc<SharedMutex<HashMap<String, NavBot>>>,
    /// One last-seen bank per account (design-bank-snapshot §1.2), keyed
    /// by the account's login identity ([`slot_bank_memory::memory_key`]),
    /// not the typed username the arms are keyed by: every spelling the
    /// client logs in as one account shares one memory, as it shares one
    /// hint file. The slot thread is the only writer; the map outlives a
    /// slot so a stop and respawn keeps the memory. The panel/TUI read it
    /// through [`Play::bank_rows`].
    bank_memories: HashMap<String, slot_bank_memory::SharedBankMemory>,
    /// Shared user preference; slot threads read it at the takeover fence.
    pause_script_on_manual_walk_abort: Arc<std::sync::atomic::AtomicBool>,
    /// One coherent global permission snapshot, shared by every slot admission.
    walk_globals: Arc<Mutex<WalkGlobals>>,
    /// The shared preferences the globals are read from at each admission,
    /// when a frontend bound them.
    walk_globals_store: Option<local_state::Preferences>,
    /// Host-scope nav world (collision + transport graph) baked from the
    /// pack at construction (see [`default_pack_path`]); `None` when no
    /// pack loads, and `ctx.walk` then refuses to arm.
    world: Option<Arc<NavWorld>>,
    /// Shared wilderness rules from the loaded pack.
    #[cfg(feature = "js")]
    wilderness_rules: Arc<dyn script::surface::WildernessLevels>,
    /// Per-slot control wake ends: [`SlotWake::wake`] kicks a parked slot
    /// thread (focus/draw/stop/spawn), which re-reads the shared state on
    /// its next tick. Inserted at spawn, removed after `stop_slot` joins.
    wakes: HashMap<String, SlotWake>,
    #[cfg(feature = "render-test-hooks")]
    render_test_controls:
        HashMap<String, Arc<dyn host::render_head::test_hooks::RenderTestControl>>,
    /// Host-capacity registry: each slot thread registers its own record
    /// once and writes only that record per service.
    capacity: Arc<host::CapacityMonitor>,
    /// The process local-state service and the identities this Play's
    /// slots read and write under (T5.2); `None` for the legacy direct
    /// connection, which has no launch profile.
    local_state: Option<Arc<local_state::StateComposition>>,
}

impl Play {
    /// Host-capacity registry the operator session evaluates at UI cadence.
    pub fn capacity(&self) -> &host::CapacityMonitor {
        &self.capacity
    }

    /// Applies to new manual and compiled-native walks; compat wiring is unchanged.
    pub fn set_walk_globals(&self, globals: WalkGlobals) {
        *self.walk_globals.lock().unwrap() = globals;
    }

    /// Bind the cached preferences view shared by every walk admission.
    pub fn set_walk_globals_store(&mut self, preferences: local_state::Preferences) {
        for bot in self.navs.lock().unwrap().values_mut() {
            bot.walk_globals_store = Some(preferences.clone());
        }
        self.walk_globals_store = Some(preferences);
    }

    /// Return the cached worker-built walk preferences, or fail closed if cold or refused.
    pub fn walk_globals(&self) -> WalkGlobals {
        self.walk_globals_store.as_ref().map_or_else(
            || *self.walk_globals.lock().unwrap(),
            |preferences| {
                preferences
                    .walk_globals()
                    .unwrap_or_else(|_| WalkGlobals::fail_closed())
            },
        )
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
        self.pause_script_on_manual_walk_abort
            .store(enabled, std::sync::atomic::Ordering::Relaxed);
    }

    /// Whether the UI should show the most recent manual-cancellation detail.
    pub fn script_walk_cancelled_by_user(&self, name: &str) -> bool {
        self.navs
            .lock()
            .unwrap()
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
            self.bank_memories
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
        self.focused = Some(name.to_string());
        let owner = self.arms.get(name).map(|arm| arm.queue_owner);
        self.queue.lock().set_preferred_owner(owner);
        self.wake(name);
    }

    /// The focused slot's name, `None` when nothing is focused yet.
    pub fn focused(&self) -> Option<String> {
        self.focused.clone()
    }

    /// The shared nav world (collision + transport graph) the slots route
    /// with, cloned from the same `Arc` the picker maps. `None` when no
    /// pack loaded.
    pub fn world(&self) -> Option<Arc<NavWorld>> {
        self.world.clone()
    }

    pub fn game_data(&self) -> Option<Arc<api::game_data::SelectedGameData>> {
        self.game_data.clone()
    }

    pub fn named_banks(&self) -> Arc<api::named_banks::NamedBankFacts> {
        Arc::clone(&self.named_banks)
    }

    /// Kick one slot's parked frame loop. Generic UI/script wakes do not
    /// shorten protocol retry deadlines.
    pub fn wake(&self, name: &str) {
        if let Some(w) = self.wakes.get(name) {
            w.wake();
        }
    }

    /// Observe the real worker's control wake pair without creating or
    /// replacing a channel. Unknown and retired names have no snapshot.
    #[cfg(any(feature = "render-diagnostics", feature = "render-test-hooks"))]
    pub fn slot_wake_snapshot(&self, name: &str) -> Option<host::SlotWakeSnapshot> {
        self.wakes.get(name).map(host::SlotWake::snapshot)
    }

    /// Bind explicit render inputs before the named slot starts.
    #[cfg(feature = "render-test-hooks")]
    pub fn set_render_test_control(
        &mut self,
        name: &str,
        control: Arc<dyn host::render_head::test_hooks::RenderTestControl>,
    ) -> Result<(), host::render::RenderError> {
        if self.spawned.contains(name) || self.retiring.contains_key(name) {
            return Err(host::render::RenderError::ConfigurationLocked);
        }
        self.render_test_controls.insert(name.to_owned(), control);
        Ok(())
    }

    /// Kick every running slot (wall-policy changes like
    /// `only_render_selected` affect every member's draw state).
    pub fn wake_all(&self) {
        for w in self.wakes.values() {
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
        Arc::clone(&self.obj_names)
    }

    /// Shared headed catalog proof handle. It is disabled by default.
    pub fn catalog_core_watch(&self) -> catalog_core::CoreWatch {
        self.catalog_core.clone()
    }

    /// Shared headed pair proof handle. It is disabled by default.
    pub fn paired_core_watch(&self) -> paired_core::PairWatch {
        self.paired_core.clone()
    }

    /// Blocks until every slot thread exits (slot threads run forever, so
    /// this only returns if a slot panicked).
    pub fn join(mut self) {
        for (_, handle) in std::mem::take(&mut self.handles) {
            let _ = handle.join();
        }
    }

    /// The control arm for a running slot, `None` when the name is not
    /// running. The panel flips the arm's flags to login/logout/stop.
    pub fn arm(&self, name: &str) -> Option<Arc<SlotArm>> {
        self.arms.get(name).cloned()
    }

    /// Whether `arm` is the current arm of a slot that has a status row.
    /// Reads the rows in place: nothing is copied or allocated, so a
    /// caller may ask every frame.
    pub fn holds_arm(&self, arm: &Arc<SlotArm>) -> bool {
        lock_statuses(&self.statuses).iter().any(|status| {
            self.arms
                .get(&status.username)
                .is_some_and(|live| Arc::ptr_eq(live, arm))
        })
    }

    /// Keep vault credentials for a later [`Play::spawn_slot`] / reconnect,
    /// and publish handshake-time settings to an already-running slot.
    pub fn remember_profile(&mut self, profile: Profile) {
        self.quest_pairs.remember(&profile.username);
        if let Some(arm) = self.arms.get(&profile.username) {
            sync_profile_arm(arm, &profile);
        }
        self.profiles.insert(profile.username.clone(), profile);
    }

    /// Canonical configured identities only; no credentials leave the vault owner.
    pub fn set_quest_accounts<'a>(&self, names: impl IntoIterator<Item = &'a str>) {
        self.quest_pairs.set_accounts(names);
    }

    /// Immutable sorted identities for the per-account partner picker.
    pub fn quest_accounts(&self) -> Arc<[script::quester::pair::AccountKey]> {
        self.quest_pairs.accounts()
    }

    /// Give `name` focused priority. Existing membership moves to the front;
    /// otherwise the preference is remembered until this worker reaches
    /// Queueing and creates its own place.
    pub fn prefer_login(&self, name: &str) {
        let Some(arm) = self.arms.get(name) else {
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
        let names: Vec<String> = self.handles.keys().cloned().collect();
        for name in &names {
            self.signal_slot_stop(name);
            self.wake(name);
        }
        for name in names {
            self.stop_slot(&name);
        }
        for (_, handle) in self.retiring.drain() {
            let _ = handle.join();
        }
    }
}

#[cfg(feature = "render-diagnostics")]
pub mod render_calibration;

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

#[cfg(test)]
#[path = "combat_live_proof_tests.rs"]
mod combat_live_proof_tests;

#[cfg(all(
    test,
    feature = "js",
    feature = "live-harness",
    feature = "test-support"
))]
mod manual_takeover_compat_live_tests;

#[cfg(test)]
#[path = "walk_guard_live_tests.rs"]
mod walk_guard_live_tests;

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;

#[cfg(all(test, feature = "js"))]
mod api_combat_live_tests;
#[cfg(test)]
mod api_gather_live_tests;
#[cfg(all(test, feature = "js"))]
mod api_gather_tests;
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
#[path = "quester_journal_live_tests.rs"]
mod quester_journal_live_tests;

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
#[cfg(test)]
#[path = "nav_door_toggle_live_settlement_tests.rs"]
mod nav_door_toggle_live_settlement_tests;

#[cfg(all(test, feature = "lock-order"))]
#[path = "lock_order_tests.rs"]
mod lock_order_tests;

#[cfg(test)]
mod t_track_bench;
