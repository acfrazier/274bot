use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use api::host_log;
use api::hostlog::{Category, Level};
use client::client::{Client, LoginError};

use super::RandomStatus;

#[cfg(test)]
thread_local! {
    /// Every [`SlotStatus::retire_script_run`] on this thread, as (bot, had
    /// paint, had walk), so a test can count the retirements a path makes.
    pub(crate) static RETIRED_RUNS: std::cell::RefCell<Vec<(String, bool, bool)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Pollable per-slot view; the slot threads update it after each frame.
/// `clone_from` reuses the destination's string buffers, so a poll that
/// copies rows into a retained vector allocates nothing in steady state.
#[derive(Debug)]
pub struct SlotStatus {
    pub username: String,
    /// Active public world number, absent for local profiles.
    pub world: Option<u16>,
    pub startup_phase: StartupPhase,
    /// Monotonic instant at which `startup_phase` began.
    pub startup_phase_started: Instant,
    /// Client asset initialization progress; cleared when initialization ends.
    pub startup_progress_percent: Option<i32>,
    pub startup_progress_message: String,
    /// When the slot's first login handshake started (after its permit).
    pub login_started: Option<Instant>,
    /// Native client session state, independent of scene/player readiness.
    pub connected: bool,
    /// Producer readiness gate for game actions: connected, scene 2, and a
    /// current local-player observation.
    pub ingame: bool,
    pub scene_state: i32,
    /// Detail mode sent by the last successful login handshake. `None`
    /// before this worker lifetime has authenticated.
    pub login_lowmem: Option<bool>,
    /// Last login error (code + message); cleared after a successful login.
    pub error: Option<String>,
    /// Typed terminal server refusal retained while automatic login is held.
    pub login_refusal: Option<api::lifecycle::LoginRefusal>,
    /// Terminal outcome of this worker lifetime. Login errors leave this
    /// `None`; explicit restart replaces the whole status row.
    pub worker_terminal: Option<WorkerTerminal>,
    pub runenergy: i32,
    /// Accepted auto-run sends in the current connected session; reset on
    /// every session boundary.
    pub run_sends: u32,
    /// Local-player tile (filled from `local_player` in observe).
    pub tile_x: i32,
    pub tile_z: i32,
    /// Local-player plane (`Client::minusedlevel` in observe).
    pub tile_level: i32,
    /// Local-player name, empty until `PLAYER_INFO` lands.
    pub player: String,
    /// `Client.main_modal_id` (open modal interface, -1 when none).
    pub main_modal_id: i32,
    /// Host login-readiness: script work is held while the native welcome
    /// modal is open or a bounded dismiss failed.
    pub welcome_hold: bool,
    /// Visible bounded dismiss failure; `None` while idle/settled.
    pub welcome_failure: Option<String>,
    /// Last welcome phase line for panel/TUI logs.
    pub welcome_notice: Option<String>,
    /// Queued walk target tile, -1 when idle (mirrored from the slot's
    /// traveller's route dest by the pump's per-uid nav step each
    /// observe).
    pub walk_x: i32,
    pub walk_z: i32,
    pub walk_level: i32,
    /// Place in the login FIFO while waiting for a permit: 1-based
    /// `position` of `total`; both -1 when not queued (same sentinel as
    /// the `walk_*` fields).
    pub queue_position: i32,
    pub queue_total: i32,
    /// While this slot is the login queue's head: what keeps it from
    /// starting its login, and until when. `None` behind the head (the bots
    /// ahead are the reason) and when not queued.
    pub queue_blocker: Option<host::login_queue::AdmitBlocker>,
    /// Intentional logout latch ([`SlotArm::login_latched`]): the slot is
    /// parked on the title until the operator explicitly arms login again.
    pub login_latched: bool,
    /// Why automatic login is latched. A repeated-unexpected-logout guard is
    /// operator-visible; explicit Log in clears it.
    pub login_latch_reason: Option<super::LoginLatchReason>,
    /// Payload bytes from the current `Client.stream`; reset to zero whenever
    /// the connected session ends.
    pub bytes_in: u64,
    pub bytes_out: u64,
    /// Bumped (wrapping) each time `bytes_in`/`bytes_out` restart at a
    /// session boundary, so a traffic rate never spans two streams.
    pub stream_epoch: u32,
    /// Newest `MESSAGE_GAME` / chat-ring head (`chat_text[0]`). Used to
    /// parse `getvar` replies (`get tutorial: 1000`).
    pub chat_head: String,
    /// Monotonic chat-ring counter (`Client.chat_seq`, bumped on every
    /// `add_chat`, reset to 0 on disconnect/boundary). Lets consumers
    /// distinguish a newly received message whose text equals the prior head
    /// (for example, repeated `"Please finish what you are doing first."`).
    pub chat_seq: u64,
    /// Whether this slot's 289 tutorial pending-text box is present
    /// (`tut_com_message.is_some()`), mirrored from the snapshot's modals
    /// rebuild. A left click is consumed to ack it, so the panel's getvar
    /// drain clicks only while this is true and can never reach the chat
    /// minimenu. Bool copy, no allocation.
    pub tutorial_pending: bool,
    /// The random-event guardian's published status (kind/name/ours/
    /// handling/hold/toggle/claim/cooldown), copied from `Host`'s
    /// `client_frame` return each observe. The chrome contract both the
    /// panel and the TUI bind.
    pub random: RandomStatus,
    /// Complete observed account condition, or a boundary-marked last fact.
    pub condition: api::condition::BotCondition,
    /// Latest native runner's typed survival report.
    pub survival: script::survival::SurvivalReport,
    /// The slot script's latest recorded paint frame (the Load isolate
    /// forwards it after every tick that painted). Disconnect and Pause retain
    /// this shared frame; Stop or slot unload clears it from the lifecycle
    /// owner even when no online observe runs. `None` means no current paint.
    pub script_paint: Option<std::sync::Arc<script::paint::ScriptPaint>>,
}

impl Clone for SlotStatus {
    fn clone(&self) -> Self {
        Self {
            username: self.username.clone(),
            world: self.world,
            startup_phase: self.startup_phase,
            startup_phase_started: self.startup_phase_started,
            startup_progress_percent: self.startup_progress_percent,
            startup_progress_message: self.startup_progress_message.clone(),
            login_started: self.login_started,
            connected: self.connected,
            ingame: self.ingame,
            scene_state: self.scene_state,
            login_lowmem: self.login_lowmem,
            error: self.error.clone(),
            login_refusal: self.login_refusal,
            worker_terminal: self.worker_terminal,
            runenergy: self.runenergy,
            run_sends: self.run_sends,
            tile_x: self.tile_x,
            tile_z: self.tile_z,
            tile_level: self.tile_level,
            player: self.player.clone(),
            main_modal_id: self.main_modal_id,
            welcome_hold: self.welcome_hold,
            welcome_failure: self.welcome_failure.clone(),
            welcome_notice: self.welcome_notice.clone(),
            walk_x: self.walk_x,
            walk_z: self.walk_z,
            walk_level: self.walk_level,
            queue_position: self.queue_position,
            queue_total: self.queue_total,
            queue_blocker: self.queue_blocker,
            login_latched: self.login_latched,
            login_latch_reason: self.login_latch_reason,
            bytes_in: self.bytes_in,
            bytes_out: self.bytes_out,
            stream_epoch: self.stream_epoch,
            chat_head: self.chat_head.clone(),
            chat_seq: self.chat_seq,
            tutorial_pending: self.tutorial_pending,
            random: self.random.clone(),
            condition: self.condition,
            survival: self.survival,
            script_paint: self.script_paint.clone(),
        }
    }

    fn clone_from(&mut self, source: &Self) {
        self.username.clone_from(&source.username);
        self.world.clone_from(&source.world);
        self.startup_phase.clone_from(&source.startup_phase);
        self.startup_phase_started
            .clone_from(&source.startup_phase_started);
        self.startup_progress_percent
            .clone_from(&source.startup_progress_percent);
        self.startup_progress_message
            .clone_from(&source.startup_progress_message);
        self.login_started.clone_from(&source.login_started);
        self.connected.clone_from(&source.connected);
        self.ingame.clone_from(&source.ingame);
        self.scene_state.clone_from(&source.scene_state);
        self.login_lowmem = source.login_lowmem;
        self.error.clone_from(&source.error);
        self.login_refusal = source.login_refusal;
        self.worker_terminal.clone_from(&source.worker_terminal);
        self.runenergy.clone_from(&source.runenergy);
        self.run_sends.clone_from(&source.run_sends);
        self.tile_x.clone_from(&source.tile_x);
        self.tile_z.clone_from(&source.tile_z);
        self.tile_level.clone_from(&source.tile_level);
        self.player.clone_from(&source.player);
        self.main_modal_id.clone_from(&source.main_modal_id);
        self.welcome_hold.clone_from(&source.welcome_hold);
        self.welcome_failure.clone_from(&source.welcome_failure);
        self.welcome_notice.clone_from(&source.welcome_notice);
        self.walk_x.clone_from(&source.walk_x);
        self.walk_z.clone_from(&source.walk_z);
        self.walk_level.clone_from(&source.walk_level);
        self.queue_position.clone_from(&source.queue_position);
        self.queue_total.clone_from(&source.queue_total);
        self.queue_blocker = source.queue_blocker;
        self.login_latched.clone_from(&source.login_latched);
        self.login_latch_reason
            .clone_from(&source.login_latch_reason);
        self.bytes_in.clone_from(&source.bytes_in);
        self.bytes_out.clone_from(&source.bytes_out);
        self.stream_epoch = source.stream_epoch;
        self.chat_head.clone_from(&source.chat_head);
        self.chat_seq = source.chat_seq;
        self.tutorial_pending = source.tutorial_pending;
        self.script_paint.clone_from(&source.script_paint);
        self.condition = source.condition;
        self.survival = source.survival;
        // Keep the copy field-by-field to reuse String buffers; the equality
        // test below also checks that a newly added field is not left behind.
        let source_random = &source.random;
        let random = &mut self.random;
        random.kind.clone_from(&source_random.kind);
        random.name.clone_from(&source_random.name);
        random.ours = source_random.ours;
        random.handling = source_random.handling;
        random.hold = source_random.hold;
        random.toggle = source_random.toggle;
        random.claim.clone_from(&source_random.claim);
        random.cooldown = source_random.cooldown;
        random.response = source_random.response;
        random.fight = source_random.fight;
        #[cfg(feature = "live-probe")]
        {
            random.fight_outcome = source_random.fight_outcome;
            random.no_progress_ticks = source_random.no_progress_ticks;
        }
    }
}

/// Status rows are display observations, not a transactional data structure:
/// each update is a sequence of independent field assignments. If a worker
/// unwinds while holding the mutex, the first reader may therefore recover
/// the rows and clear poison while still holding the guard. This prevents one
/// failed slot from cascading through the UI and unrelated workers before its
/// terminal publisher runs.
pub(super) fn lock_statuses(statuses: &Mutex<Vec<SlotStatus>>) -> MutexGuard<'_, Vec<SlotStatus>> {
    match statuses.lock() {
        Ok(rows) => rows,
        Err(poisoned) => {
            let rows = poisoned.into_inner();
            statuses.clear_poison();
            rows
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupPhase {
    Preparing,
    Queueing,
    Connecting,
    LoadingScene,
    Ready,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerTerminal {
    Failed,
    Panicked,
}

impl SlotStatus {
    /// Wall member is online: every slot is a full `Client` now (no lean
    /// special case), so a slot is up when the scene is built.
    pub fn is_up(&self) -> bool {
        self.ingame && self.scene_state == 2
    }

    /// Current producer-authorized routing tile. Disconnected/loading rows,
    /// reset sentinels, and invalid client planes have no usable origin.
    pub fn ready_tile(&self) -> Option<(i32, i32, i32)> {
        (self.ingame
            && self.tile_x >= 0
            && self.tile_z >= 0
            && (self.tile_x != 0 || self.tile_z != 0)
            && (0..=3).contains(&self.tile_level))
        .then_some((self.tile_x, self.tile_z, self.tile_level))
    }

    /// The destination of the published script walk. `walk_*` hold `-1`
    /// while no script walk is published; this is the one reader of that
    /// sentinel for front ends.
    pub fn script_walk(&self) -> Option<(i32, i32, i32)> {
        (self.walk_x != -1).then_some((self.walk_x, self.walk_z, self.walk_level))
    }

    /// Publish the armed script walk's destination. The pump's per-uid nav
    /// step is the only caller; the destination ends through
    /// [`Self::retire_script_walk`].
    pub(crate) fn publish_script_walk(&mut self, destination: Option<api::snapshot::WorldTile>) {
        let (x, z, level) = destination.map_or((-1, -1, -1), |tile| (tile.x, tile.z, tile.level));
        (self.walk_x, self.walk_z, self.walk_level) = (x, z, level);
    }

    /// End the published script walk destination. This is the only place
    /// that clears it. A login boundary ends it with the old session (a
    /// script that holds its work re-arms the walk after the next login);
    /// a run's end ends it through [`Self::retire_script_run`].
    pub(crate) fn retire_script_walk(&mut self) {
        self.publish_script_walk(None);
    }

    /// End everything a script run published on this row: its paint frame and
    /// its walk destination. Every way a run ends reaches it once: an
    /// explicit Stop and a run that ends on its own (`retire_script_run_status`
    /// in `play_scripts.rs`), a worker's terminal outcome
    /// (`publish_worker_terminal`), and an unload, which stops the script,
    /// retires the run and only then removes the row (`take_slot_for_stop`).
    /// A logout or relog resets the walk only ([`Self::retire_script_walk`]):
    /// a paused script keeps its paint frame.
    pub(crate) fn retire_script_run(&mut self) {
        #[cfg(test)]
        RETIRED_RUNS.with(|runs| {
            runs.borrow_mut().push((
                self.username.clone(),
                self.script_paint.is_some(),
                self.script_walk().is_some(),
            ));
        });
        self.script_paint = None;
        self.retire_script_walk();
    }

    /// A preparation failure that is terminal for the current slot lifetime.
    /// Login errors also use `StartupPhase::Error`, but are retryable and do
    /// not carry this producer-owned asset-initialization fact.
    pub fn terminal_startup_error(&self) -> Option<&str> {
        if self.startup_phase != StartupPhase::Error {
            return None;
        }
        self.error.as_deref().filter(|error| {
            self.worker_terminal.is_some()
                || error.starts_with("profile asset initialization failed:")
        })
    }
}

/// Find a terminal asset-init failure among the slots owned by one run.
/// Ownership is explicit so unrelated user slots cannot fail a live watch.
pub fn owned_terminal_startup_error(
    statuses: &[SlotStatus],
    owned_names: &[String],
) -> Option<String> {
    statuses
        .iter()
        .filter(|slot| owned_names.iter().any(|name| name == &slot.username))
        .find_map(|slot| {
            slot.terminal_startup_error()
                .map(|error| format!("{}: {error}", slot.username))
        })
}

/// Absolute world tile from the scene origin plus the local-player route
/// head (`route_x[0]` / `route_z[0]`). Scene pixels (`lp.x` / `lp.z`) are
/// 128× these; WalkTo and the picker need world tiles.
pub fn player_world_tile(
    map_build_base_x: i32,
    map_build_base_z: i32,
    route_x: i32,
    route_z: i32,
) -> (i32, i32) {
    (map_build_base_x + route_x, map_build_base_z + route_z)
}

/// The local player's world tile `(x, z, level)` from the scene origin,
/// route head, and [`Client::minusedlevel`] — the same level
/// [`GameSnapshot::tile`] and [`nav_executor::Traveller::follow`] use.
pub fn player_here_tile(c: &Client) -> Option<(i32, i32, i32)> {
    c.local_player.as_ref().map(|lp| {
        let (tx, tz) = player_world_tile(
            c.map_build_base_x,
            c.map_build_base_z,
            lp.route_x[0],
            lp.route_z[0],
        );
        (tx, tz, c.minusedlevel)
    })
}

/// Defaults match the derived `Default` for every field except the queued
/// walk tile, which starts `-1` (none) instead of `0`.
impl Default for SlotStatus {
    fn default() -> Self {
        Self {
            username: String::new(),
            world: None,
            startup_phase: StartupPhase::Preparing,
            startup_phase_started: Instant::now(),
            startup_progress_percent: None,
            startup_progress_message: String::new(),
            login_started: None,
            connected: false,
            ingame: false,
            scene_state: 0,
            login_lowmem: None,
            error: None,
            login_refusal: None,
            worker_terminal: None,
            runenergy: 0,
            run_sends: 0,
            tile_x: 0,
            tile_z: 0,
            tile_level: 0,
            player: String::new(),
            main_modal_id: 0,
            welcome_hold: false,
            welcome_failure: None,
            welcome_notice: None,
            walk_x: -1,
            walk_z: -1,
            walk_level: -1,
            queue_position: -1,
            queue_total: -1,
            queue_blocker: None,
            login_latched: false,
            login_latch_reason: None,
            bytes_in: 0,
            bytes_out: 0,
            stream_epoch: 0,
            chat_head: String::new(),
            chat_seq: 0,
            tutorial_pending: false,
            random: RandomStatus::default(),
            condition: api::condition::BotCondition::default(),
            survival: script::survival::SurvivalReport::default(),
            script_paint: None,
        }
    }
}

/// Copy the stream byte counters from `Client` onto a `SlotStatus` row. No
/// stream → bytes stay 0.
///
/// The old draw-entry counters and frame timings are gone from `Client`
/// (M2 Task 1): `game_draw_enters`/`title_screen_draw_enters` are
/// unmaintainable through the opaque `Renderer::mainredraw`, and the
/// loop/raster/paint/skip timings are slot-local in `host`'s private
/// `SlotLoop`. The status row keeps only what `Client.stream` still
/// exposes.
pub fn copy_stream_bytes(c: &Client, s: &mut SlotStatus) {
    let (bi, bo) = c
        .stream
        .as_ref()
        .map(|st| (st.bytes_in(), st.bytes_out()))
        .unwrap_or((0, 0));
    s.bytes_in = bi;
    s.bytes_out = bo;
}

pub(super) fn mark_login_started(statuses: &Arc<Mutex<Vec<SlotStatus>>>, name: &str) {
    let mut all = lock_statuses(statuses);
    if let Some(s) = all.iter_mut().find(|s| s.username == name) {
        if s.login_started.is_none() {
            s.login_started = Some(Instant::now());
        }
        s.startup_phase = StartupPhase::Connecting;
        s.startup_phase_started = Instant::now();
        s.error = None;
        s.login_refusal = None;
    }
}

pub(super) fn publish_startup_phase(
    statuses: &Arc<Mutex<Vec<SlotStatus>>>,
    name: &str,
    message: &str,
) {
    let mut all = lock_statuses(statuses);
    if let Some(s) = all.iter_mut().find(|s| s.username == name) {
        s.startup_phase = StartupPhase::Preparing;
        s.startup_phase_started = Instant::now();
        s.startup_progress_percent = None;
        s.startup_progress_message.clear();
        s.startup_progress_message.push_str(message);
    }
}

pub(super) fn publish_startup_progress(
    statuses: &Arc<Mutex<Vec<SlotStatus>>>,
    name: &str,
    message: &str,
    percent: i32,
) {
    let mut all = lock_statuses(statuses);
    if let Some(s) = all.iter_mut().find(|s| s.username == name) {
        s.startup_progress_percent = Some(percent.clamp(0, 100));
        s.startup_progress_message.clear();
        s.startup_progress_message.push_str(message);
    }
}

pub(super) fn clear_startup_progress(statuses: &Arc<Mutex<Vec<SlotStatus>>>, name: &str) {
    let mut all = lock_statuses(statuses);
    if let Some(s) = all.iter_mut().find(|s| s.username == name) {
        s.startup_progress_percent = None;
        s.startup_progress_message.clear();
    }
}

/// Publish the detail mode that the server accepted with a successful login.
/// Failed attempts and operator intent never change this baseline.
pub(super) fn publish_login_lowmem(
    statuses: &Arc<Mutex<Vec<SlotStatus>>>,
    name: &str,
    lowmem: bool,
) {
    let mut all = lock_statuses(statuses);
    if let Some(status) = all.iter_mut().find(|status| status.username == name) {
        status.login_lowmem = Some(lowmem);
    }
}

pub(super) fn set_startup_phase(
    statuses: &Arc<Mutex<Vec<SlotStatus>>>,
    name: &str,
    phase: StartupPhase,
) {
    let mut all = lock_statuses(statuses);
    if let Some(s) = all.iter_mut().find(|s| s.username == name) {
        s.connected = matches!(phase, StartupPhase::LoadingScene | StartupPhase::Ready);
        if s.startup_phase != phase {
            s.startup_phase = phase;
            s.startup_phase_started = Instant::now();
            host_log!(
                phase_category(phase),
                phase_level(phase),
                slot = name,
                "startup phase {phase:?}"
            );
        }
    }
}

/// Scene loads flip LoadingScene/Ready on every region change, so those two
/// phases log at Debug; the login path (Preparing/Queueing/Connecting/Error)
/// stays visible at the default Info filter.
fn phase_level(phase: StartupPhase) -> Level {
    match phase {
        StartupPhase::LoadingScene | StartupPhase::Ready => Level::Debug,
        StartupPhase::Preparing
        | StartupPhase::Queueing
        | StartupPhase::Connecting
        | StartupPhase::Error => Level::Info,
    }
}

/// Category of one startup-phase line. Region loads repeat on every scene
/// change and belong to the slot's host lifecycle; only the login path
/// (Preparing/Queueing/Connecting/Error) is login work.
fn phase_category(phase: StartupPhase) -> Category {
    match phase {
        StartupPhase::LoadingScene | StartupPhase::Ready => Category::Lifecycle,
        StartupPhase::Preparing
        | StartupPhase::Queueing
        | StartupPhase::Connecting
        | StartupPhase::Error => Category::Login,
    }
}

pub(super) fn startup_phase_after_observation(
    current: StartupPhase,
    ready: bool,
    client_ingame: bool,
) -> Option<StartupPhase> {
    if matches!(current, StartupPhase::Preparing | StartupPhase::Error) {
        return None;
    }
    if !client_ingame {
        return Some(StartupPhase::Queueing);
    }
    Some(if ready {
        StartupPhase::Ready
    } else {
        StartupPhase::LoadingScene
    })
}

pub(super) fn apply_startup_phase(
    s: &mut SlotStatus,
    name: &str,
    ready: bool,
    client_ingame: bool,
) {
    s.connected = client_ingame;
    if let Some(next_phase) = startup_phase_after_observation(s.startup_phase, ready, client_ingame)
    {
        if s.startup_phase != next_phase {
            s.startup_phase = next_phase;
            s.startup_phase_started = Instant::now();
            host_log!(
                phase_category(next_phase),
                phase_level(next_phase),
                slot = name,
                "startup phase {next_phase:?}"
            );
        }
    }
}

pub(super) fn record_login_error(
    statuses: &Arc<Mutex<Vec<SlotStatus>>>,
    name: &str,
    e: &LoginError,
    refusal: Option<api::lifecycle::LoginRefusal>,
) {
    let msg = match refusal {
        Some(refusal) => format!(
            "Login stopped (code {}): {} Select Log in to retry.",
            refusal.code(),
            refusal.explanation()
        ),
        None => match &e.transport {
            Some(transport) => format!("{} ({transport})", e.mes2),
            None => format!("code {}: {}", e.code, e.mes2),
        },
    };
    // Code 1 is a transient retry the host owns and never publishes.
    if e.code == 1 {
        host_log!(
            Category::Login,
            Level::Info,
            slot = name,
            "login {msg}: retrying"
        );
    } else if refusal.is_some() {
        host_log!(Category::Echo, Level::Warn, slot = name, "{msg}");
    } else if let Some(transport) = &e.transport {
        let errno = transport
            .errno
            .map_or(String::new(), |n| format!(" errno={n}"));
        host_log!(
            Category::Echo,
            Level::Warn,
            slot = name,
            "login {msg} [stage={} kind={:?}{errno}]",
            transport.stage,
            transport.kind
        );
    } else {
        host_log!(Category::Echo, Level::Warn, slot = name, "login {msg}");
    }
    // Response 1 is a transient protocol retry owned by this host. Keep the
    // slot in Connecting rather than publishing a terminal-looking Error.
    if e.code == 1 {
        return;
    }
    let mut all = lock_statuses(statuses);
    if let Some(s) = all.iter_mut().find(|s| s.username == name) {
        s.startup_phase = StartupPhase::Error;
        s.startup_phase_started = Instant::now();
        s.error = Some(msg);
        s.login_refusal = refusal;
    }
}

/// Drop producer-gated observation without changing the display phase.
/// A successful login/reconnect (`Pump` session gen) must reset snapshot
/// fields without mislabeling the new session as a queue wait.
pub(super) fn reset_slot_observation(s: &mut SlotStatus) {
    s.connected = false;
    s.ingame = false;
    s.scene_state = 0;
    s.runenergy = 0;
    s.run_sends = 0;
    s.bytes_in = 0;
    s.bytes_out = 0;
    s.stream_epoch = s.stream_epoch.wrapping_add(1);
    s.main_modal_id = -1;
    s.welcome_hold = false;
    s.welcome_failure = None;
    s.welcome_notice = None;
    s.tile_x = -1;
    s.tile_z = -1;
    s.tile_level = -1;
    s.player.clear();
    s.chat_head.clear();
    s.chat_seq = 0;
    // A fresh login clears the client's pending box, so the row must not
    // keep reporting one (else the drain would click a menu).
    s.tutorial_pending = false;
    s.retire_script_walk();
    s.random = RandomStatus::default();
    s.condition.session = api::condition::SessionMark::Boundary;
}

pub(super) fn publish_slot_observation_reset(statuses: &Arc<Mutex<Vec<SlotStatus>>>, name: &str) {
    if let Some(s) = lock_statuses(statuses)
        .iter_mut()
        .find(|s| s.username == name)
    {
        reset_slot_observation(s);
        s.connected = true;
    }
}

/// Close the producer gate before clearing any queued work. Never hold this
/// lock while locking a script: script -> statuses is the established order.
pub(super) fn publish_slot_disconnected(statuses: &Arc<Mutex<Vec<SlotStatus>>>, name: &str) {
    if let Some(s) = lock_statuses(statuses)
        .iter_mut()
        .find(|s| s.username == name)
    {
        reset_slot_observation(s);
        s.login_started = None;
        if s.startup_phase != StartupPhase::Error && s.startup_phase != StartupPhase::Queueing {
            s.startup_phase = StartupPhase::Queueing;
            s.startup_phase_started = Instant::now();
            host_log!(
                Category::Login,
                Level::Info,
                slot = name,
                "startup phase {:?}",
                StartupPhase::Queueing
            );
        }
    }
}

/// Publish a terminal worker outcome after every normal early return or
/// caught unwind. The shared guard recovers poison before mutating this
/// lifetime's row, so UI snapshots and unrelated workers remain live even
/// before terminal publication reaches this boundary.
pub(super) fn publish_worker_terminal(
    statuses: &Arc<Mutex<Vec<SlotStatus>>>,
    name: &str,
    terminal: WorkerTerminal,
    detail: Option<String>,
) {
    let mut rows = lock_statuses(statuses);
    if let Some(status) = rows.iter_mut().find(|status| status.username == name) {
        reset_slot_observation(status);
        status.retire_script_run();
        status.login_started = None;
        status.queue_position = -1;
        status.queue_total = -1;
        status.queue_blocker = None;
        status.startup_phase = StartupPhase::Error;
        status.startup_phase_started = Instant::now();
        status.startup_progress_percent = None;
        status.startup_progress_message.clear();
        status.worker_terminal = Some(terminal);
        if let Some(detail) = detail {
            status.error = Some(detail);
        } else if status.error.is_none() {
            status.error = Some("slot worker exited unexpectedly".to_string());
        }
    }
}

/// `session_changed` is a successful login/reconnect, not a drop. Close the
/// producer gate in both cases; only a native logout returns the banner to
/// queue/connect wait.
pub(super) fn publish_session_boundary_status(
    statuses: &Arc<Mutex<Vec<SlotStatus>>>,
    name: &str,
    session_changed: bool,
    client_ingame: bool,
    snapshot_ingame: bool,
) -> bool {
    let session_boundary = session_changed || (!client_ingame && snapshot_ingame);
    if session_boundary {
        if client_ingame {
            publish_slot_observation_reset(statuses, name);
        } else {
            publish_slot_disconnected(statuses, name);
        }
    }
    session_boundary
}

#[cfg(test)]
mod tests {
    use super::*;
    use api::random::{FightToken, RandomResponse, ResponseReason, ResponseState};

    /// A poll copies rows with `clone_from`, which reuses the destination's
    /// buffers: every field of the Guardian's published status must come
    /// across, the typed response and the fight token included.
    #[test]
    fn a_polled_status_row_carries_every_field_of_the_guardians_status() {
        let mut source = SlotStatus {
            username: "amy".into(),
            ..SlotStatus::default()
        };
        source.random = RandomStatus {
            kind: Some(api::RandomKind::Evade),
            name: Some("river troll".into()),
            ours: true,
            handling: true,
            hold: true,
            toggle: true,
            claim: crate::RandomClaim::Handle,
            cooldown: true,
            response: Some(RandomResponse {
                state: ResponseState::Fleeing,
                reason: Some(ResponseReason::EscapeReserve),
            }),
            fight: Some(FightToken {
                session: 3,
                serial: 4,
            }),
            #[cfg(feature = "live-probe")]
            fight_outcome: Some(api::random::FightOutcome::Pending),
            #[cfg(feature = "live-probe")]
            no_progress_ticks: Some(7),
        };
        // A row retained from an earlier poll, with another answer.
        let mut copy = SlotStatus {
            username: "amy".into(),
            ..SlotStatus::default()
        };
        copy.random.response = Some(RandomResponse {
            state: ResponseState::Fighting,
            reason: None,
        });
        copy.clone_from(&source);
        assert_eq!(copy.random, source.random);
        assert_eq!(copy.random.response, source.random.response);
        assert_eq!(copy.random.fight, source.random.fight);
    }

    /// Both startup-phase log sites route a region load to the host source.
    /// The login preparation phase keeps the login source.
    #[test]
    fn region_load_phase_lines_leave_the_login_source() {
        use api::hostlog::Source;

        let statuses = Arc::new(Mutex::new(vec![SlotStatus {
            username: "alice".into(),
            ..SlotStatus::default()
        }]));
        let mut observed = SlotStatus {
            username: "alice".into(),
            startup_phase: StartupPhase::LoadingScene,
            ..SlotStatus::default()
        };
        let mark = crate::walk_map::test_log::mark();
        // The login phase, then the two region-load lines: set_startup_phase
        // emits LoadingScene; apply_startup_phase emits Ready.
        set_startup_phase(&statuses, "alice", StartupPhase::Connecting);
        set_startup_phase(&statuses, "alice", StartupPhase::LoadingScene);
        apply_startup_phase(&mut observed, "alice", true, true);
        let lines: Vec<(Source, String)> = crate::walk_map::test_log::sourced_records_since(mark)
            .into_iter()
            .filter(|(_, message)| message.starts_with("startup phase "))
            .collect();
        assert_eq!(
            lines,
            [
                (Source::Login, "startup phase Connecting".to_string()),
                (Source::Host, "startup phase LoadingScene".to_string()),
                (Source::Host, "startup phase Ready".to_string()),
            ],
            "login preparation stays on the login source; region loads are host lifecycle"
        );
    }
}
