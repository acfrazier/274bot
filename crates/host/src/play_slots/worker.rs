use std::collections::{HashMap, VecDeque};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread;

use crate::{prepare_client, SlotInput, SlotRender};
use api::host_log;
use api::hostlog::{Category, Level};
use client_adapter::config::{Cache, IfType, IfTypeMut};
use client_adapter::Client;
use vault::Profile;

#[cfg(feature = "memory-profile")]
use crate::memory;
use crate::play_bootstrap::PlayConnection;
use crate::play_login::SharedLoginQueue;
use crate::play_status::{
    clear_startup_progress, lock_statuses, publish_startup_phase, publish_startup_progress,
    publish_worker_terminal, set_startup_phase, SlotStatus, StartupPhase, WorkerTerminal,
};
use crate::play_wires::WireCmd;
use crate::public_worlds;
use crate::script_runtime::{NavCell, ScriptWall};
#[cfg(any(
    test,
    feature = "live-harness",
    feature = "test-support",
    feature = "memory-profile"
))]
use crate::{catalog_core, paired_core};

#[cfg(any(test, feature = "test-support"))]
use super::frame::PostFrameObserver;
use super::frame::SlotFrame;
use super::handshake::{HandshakeOutcome, SlotLoginState};
use super::random::ScriptRandomClaims;
use super::runner::SlotFrameRunner;
use super::session::SessionWork;

/// Slot thread stack: 1 MiB (the Java client thread default).
const THREAD_STACK: usize = 1024 * 1024;
#[cfg(all(
    feature = "scenario-luau",
    any(feature = "live-harness", feature = "test-support")
))]
pub(super) struct FileSlotData {
    pub(super) selected: Option<Arc<api::game_data::SelectedGameData>>,
    pub(super) named_banks: Arc<api::named_banks::NamedBankFacts>,
    pub(super) start_hold: Arc<Mutex<std::sync::Weak<String>>>,
}

#[cfg(feature = "neural-combat")]
pub(super) struct NeuralSlotData {
    pub(super) hub: Arc<crate::neural_combat::NeuralCombatHub>,
    pub(super) friendly: Arc<crate::friendly::FriendlyRegistry>,
    pub(super) preferences: Option<crate::local_state::Preferences>,
    pub(super) game_data: Option<Arc<api::game_data::SelectedGameData>>,
}

/// Handles and configuration moved into a spawned slot thread.
pub(super) struct SlotThreadArgs {
    pub(super) connection: PlayConnection,
    pub(super) profile: Profile,
    pub(super) world_round: Option<public_worlds::WorldRound>,
    pub(super) slot_input: Arc<SlotInput>,
    pub(super) slot_render: Option<SlotRender>,
    pub(super) park: Option<Arc<crate::SlotPark>>,
    pub(super) slot_wake: crate::SlotWake,
    pub(super) arm: Arc<crate::play_login::SlotArm>,
    pub(super) slot_cache: Arc<Cache>,
    pub(super) ifaces_template: Arc<Vec<Option<Box<IfType>>>>,
    pub(super) ifaces_mut_template: Arc<Vec<Option<Arc<IfTypeMut>>>>,
    pub(super) slot_queue: SharedLoginQueue,
    pub(super) slot_statuses: Arc<Mutex<Vec<SlotStatus>>>,
    pub(super) slot_scripts: ScriptWall,
    pub(super) slot_teams: Arc<script::team::TeamHub>,
    #[cfg(feature = "neural-combat")]
    pub(super) slot_neural: NeuralSlotData,
    #[cfg(all(
        feature = "scenario-luau",
        any(feature = "live-harness", feature = "test-support")
    ))]
    pub(super) file_scenario: Arc<std::sync::OnceLock<crate::scenario_luau::FileRun>>,
    #[cfg(all(
        feature = "scenario-luau",
        any(feature = "live-harness", feature = "test-support")
    ))]
    pub(super) file_data: FileSlotData,
    #[cfg(feature = "js")]
    pub(super) slot_channels: crate::script_channels::SlotChannels,
    pub(super) slot_cheats: Arc<Mutex<HashMap<String, VecDeque<String>>>>,
    pub(super) slot_wires: Arc<Mutex<HashMap<String, VecDeque<WireCmd>>>>,
    pub(super) slot_wire_refusals: Arc<Mutex<HashMap<String, VecDeque<String>>>>,
    /// The slot's own nav cell, held for the thread's life: hot paths lock it
    /// directly and never touch the wall.
    pub(super) slot_nav: Arc<NavCell>,
    /// The slot thread's one handle on the account's bank memory and hint
    /// file: moved in here, never cloned.
    pub(super) slot_bank: crate::slot_bank_memory::SlotBankMemory,
    pub(super) slot_manual_abort_pause: Arc<std::sync::atomic::AtomicBool>,
    pub(super) slot_world: Option<Arc<nav_planner::world::NavWorld>>,
    pub(super) slot_obj_names: Arc<api::obj_names::ObjNames>,
    #[cfg(any(
        test,
        feature = "live-harness",
        feature = "test-support",
        feature = "memory-profile"
    ))]
    pub(super) slot_catalog_core: catalog_core::CoreWatch,
    #[cfg(any(
        test,
        feature = "live-harness",
        feature = "test-support",
        feature = "memory-profile"
    ))]
    pub(super) slot_paired_core: paired_core::PairWatch,
    pub(super) slot_frame: SlotFrame,
    #[cfg(any(test, feature = "test-support"))]
    pub(super) post_native_player_info: Option<PostFrameObserver>,
    #[cfg(feature = "test-support")]
    pub(super) post_host_frame: Option<PostFrameObserver>,
    pub(super) slot_capacity: Arc<crate::CapacityMonitor>,
}

/// Every profile spawns one slot thread; shared handles are threaded through
/// via [`SlotThreadArgs`].
pub(super) fn spawn_slot_thread(
    args: SlotThreadArgs,
    handles: &mut HashMap<String, thread::JoinHandle<()>>,
) {
    let username = args.profile.username.clone();
    handles.insert(
        username.clone(),
        thread::Builder::new()
            .name(username)
            .stack_size(THREAD_STACK)
            .spawn(move || run_slot_thread(args))
            .expect("failed to spawn slot thread"),
    );
}

fn run_slot_thread(mut args: SlotThreadArgs) {
    let username = args.profile.username.clone();
    let world_round = args.world_round.take();
    api::hostlog::bind_slot(&username);
    crate::bind_capacity(&args.slot_capacity);
    let worker_outcome = catch_unwind(AssertUnwindSafe(|| {
        run_slot_worker(&args, world_round, &username)
    }));
    crate::unbind_capacity();
    retire_slot_worker(&args, &username, worker_outcome);
}

fn retire_slot_worker(
    args: &SlotThreadArgs,
    username: &str,
    worker_outcome: std::thread::Result<()>,
) {
    crate::script_team::retire(&args.slot_teams, &args.arm, username);
    #[cfg(feature = "js")]
    if args.slot_channels.tracks() {
        crate::script_runtime::deliver_channel_events(
            &args.slot_scripts,
            args.slot_channels.leave(),
        );
    }
    if !args.arm.stop.load(Ordering::Relaxed) {
        match worker_outcome {
            Ok(()) => {
                publish_worker_terminal(&args.slot_statuses, username, WorkerTerminal::Failed, None)
            }
            Err(payload) => {
                let detail = payload
                    .downcast_ref::<&str>()
                    .map(|message| (*message).to_string())
                    .or_else(|| payload.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "unknown panic payload".to_string());
                publish_worker_terminal(
                    &args.slot_statuses,
                    username,
                    WorkerTerminal::Panicked,
                    Some(format!("slot worker panicked: {detail}")),
                );
            }
        }
    }
}

fn run_slot_worker(
    args: &SlotThreadArgs,
    world_round: Option<public_worlds::WorldRound>,
    username: &str,
) {
    #[cfg(test)]
    let startup_entries_published = args.arm.wait_worker_start_for_test();
    let _queue_retirement = crate::play_login::QueuePlaceRetirement {
        queue: &args.slot_queue,
        statuses: &args.slot_statuses,
        username,
        arm: &args.arm,
    };
    #[cfg(feature = "memory-profile")]
    let _duel_retirement = memory::DuelReportRetirement { name: username };
    let _bank_exit_save = crate::slot_bank_memory::ExitSave(&args.slot_bank);
    #[cfg(test)]
    if let Some(published) = startup_entries_published {
        published.send(()).unwrap();
    }
    publish_startup_phase(&args.slot_statuses, username, "Preparing client");
    let park = args.park.clone();
    let Some(mut client) = prepare_slot_client(args, username) else {
        return;
    };
    let mut login = SlotLoginState {
        backoff: crate::login_queue::LoginBackoff::new(),
        world_dirty: world_round.is_some(),
        world_round,
        refresh_key: false,
        key_refreshed: false,
        last_relog_park: None,
        title_wait: None,
    };
    let mut script_tick: u64 = 0;
    let mut run_policy = crate::ScriptRunPolicy::default();
    loop {
        if args.arm.stop.load(Ordering::Relaxed) {
            return;
        }
        let left_pump_to_log_in =
            match login.step_offline_and_handshake(args, username, &mut client) {
                HandshakeOutcome::Proceed {
                    left_pump_to_log_in,
                } => left_pump_to_log_in,
                HandshakeOutcome::Continue => continue,
                HandshakeOutcome::Stop => return,
            };
        let pump_had_session = settle_login_attempt(args, &mut client, left_pump_to_log_in);
        let knock = start_random_claims(args, username);
        let mut runner =
            SlotFrameRunner::new(args, username, &mut script_tick, &mut login.last_relog_park);
        let probe_arm = Arc::clone(&args.arm);
        let ifaces_template = Arc::clone(&args.ifaces_template);
        let observe =
            move |c: &mut Client,
                  _ignored: &str,
                  run_sends: u32,
                  status: &crate::RandomStatus,
                  run_policy: &mut crate::ScriptRunPolicy,
                  frame: (&mut api::snapshot::GameSnapshot, crate::DrainResult, bool)| {
                runner.observe_frame(c, run_sends, status, run_policy, frame)
            };

        let probe = move |c: &mut Client| {
            super::title::slot_client_pump_should_exit(c, &ifaces_template, &probe_arm)
        };
        run_policy = crate::Host::run_client_with_event_policies(
            &mut client,
            crate::ClientRun {
                username: username.to_owned(),
                settings: args.profile.settings.clone(),
                random_events: Arc::clone(&args.arm.random_events),
                lamp_auto: Arc::clone(&args.arm.lamp_auto),
                lamp_skill: Arc::clone(&args.arm.lamp_skill),
                input: Some(Arc::clone(&args.slot_input)),
                render: args.slot_render.clone(),
                ctl: park.clone(),
                run_policy,
                observe,
                probe,
                knock,
            },
            crate::EventPolicyWiring {
                random_event_policies: Arc::clone(&args.arm.random_event_policies),
                game_data: slot_game_data(args),
            },
        );
        if pump_had_session {
            finish_pumped_session(args, username);
        }
        if args.arm.stop.load(Ordering::Relaxed) {
            return;
        }
    }
}

/// The profile's selected game data, resolved on the worker thread.
fn slot_game_data(args: &SlotThreadArgs) -> Option<Arc<api::game_data::SelectedGameData>> {
    args.connection
        .profile()
        .and_then(|profile| profile.game_data())
}

/// A pumped session that ended on a boundary: disconnect the row, retire the
/// session work, and save the slot's bank observations.
fn finish_pumped_session(args: &SlotThreadArgs, username: &str) {
    if !args.arm.session_boundary_pending() {
        return;
    }
    crate::play_status::publish_slot_disconnected(&args.slot_statuses, username);
    super::session::end_slot_session(SessionWork {
        name: username,
        arm: &args.arm,
        scripts: &args.slot_scripts,
        cheats: &args.slot_cheats,
        wires: &args.slot_wires,
        nav: &args.slot_nav,
        #[cfg(feature = "js")]
        channels: &args.slot_channels,
    });
    args.slot_bank.session_ended();
}

fn settle_login_attempt(
    args: &SlotThreadArgs,
    client: &mut Client,
    left_pump_to_log_in: bool,
) -> bool {
    if left_pump_to_log_in && !client.ingame() {
        reset_title_after_login_attempt(args, client);
    }
    client.ingame()
}

fn prepare_slot_client(args: &SlotThreadArgs, username: &str) -> Option<Client> {
    let mut client = match &args.connection {
        PlayConnection::Direct(options) => prepare_client(
            crate::play_bootstrap::bot_client_config(options, &args.profile),
            args.profile.uid,
            Arc::clone(&args.slot_cache),
            args.ifaces_template.clone(),
            args.ifaces_mut_template.clone(),
        ),
        PlayConnection::Bound { template, .. } => {
            match template.prepare_client(args.profile.uid, args.profile.settings.lowmem) {
                Ok(client) => client,
                Err(error) => {
                    mark_startup_error(&args.slot_statuses, username, error);
                    return None;
                }
            }
        }
    };
    if let PlayConnection::Direct(options) = &args.connection {
        client.set_transport(options.transport);
        client.set_cheat_admission(match args.connection.profile_class() {
            crate::ProfileClass::Local => client_adapter::CheatAdmission::Granted,
            crate::ProfileClass::Remote => {
                client_adapter::CheatAdmission::Remote(options.transport)
            }
        });
    }
    client.set_external_reconnect_owner(true);
    host_log!(Category::Lifecycle, Level::Info, "thread up");
    run_startup_prefetch(args, username, &mut client);
    if client.error_loading() && args.connection.profile().is_some() {
        mark_startup_error(
            &args.slot_statuses,
            username,
            format!(
                "profile asset initialization failed: {}",
                client.last_progress_message()
            ),
        );
        return None;
    }
    clear_startup_progress(&args.slot_statuses, username);
    set_startup_phase(&args.slot_statuses, username, StartupPhase::Queueing);
    if client.error_loading() {
        host_log!(Category::Lifecycle, Level::Error, "maininit failed");
    }
    Some(client)
}

pub(super) fn sync_offline_title_state(args: &SlotThreadArgs, username: &str) {
    super::session::sync_script_login(&args.arm, &args.slot_scripts, username);
    if !crate::script_runtime::script_active(&args.slot_scripts, username) {
        crate::script_team::retire(&args.slot_teams, &args.arm, username);
    }
    super::session::apply_offline_logout_reset(SessionWork {
        name: username,
        arm: &args.arm,
        scripts: &args.slot_scripts,
        cheats: &args.slot_cheats,
        wires: &args.slot_wires,
        nav: &args.slot_nav,
        #[cfg(feature = "js")]
        channels: &args.slot_channels,
    });
}

fn reset_title_after_login_attempt(args: &SlotThreadArgs, client: &mut Client) {
    args.slot_input.discard_user(client.input_shell_mut());
    if args.arm.login_refusal().is_none() {
        super::title::show_title_message(client, "", "");
    }
}

fn start_random_claims(args: &SlotThreadArgs, username: &str) -> ScriptRandomClaims {
    let mut knock = ScriptRandomClaims::new(Arc::clone(&args.slot_scripts), username.to_owned());
    let slot_game_data = slot_game_data(args);
    if let Some(game_data) = slot_game_data {
        knock = knock.with_fight(super::random::FightService::new(
            Arc::clone(&args.arm),
            game_data,
        ));
    }
    knock
}

fn run_startup_prefetch(args: &SlotThreadArgs, username: &str, client: &mut Client) {
    #[cfg(any(test, feature = "test-support"))]
    let bypass_asset_startup = args.arm.bypass_asset_startup.load(Ordering::Relaxed);
    #[cfg(not(any(test, feature = "test-support")))]
    let bypass_asset_startup = false;
    if !bypass_asset_startup {
        client.maininit_with_progress(|message, percent| {
            if args.arm.stop.load(Ordering::Relaxed) {
                return false;
            }
            publish_startup_progress(&args.slot_statuses, username, message, percent);
            true
        });
    }
}

pub(super) fn mark_startup_error(
    statuses: &Arc<Mutex<Vec<SlotStatus>>>,
    username: &str,
    error: String,
) {
    if let Some(row) = lock_statuses(statuses)
        .iter_mut()
        .find(|s| s.username == username)
    {
        row.enter_startup_phase(StartupPhase::Error);
        row.error = Some(error);
    }
    clear_startup_progress(statuses, username);
}
