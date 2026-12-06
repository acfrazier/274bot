//! Test-support-only observations and mutations for the real Gatherer tick
//! engine harness. The packet observer delegates every callback to the live
//! slot observer; it changes no bytes, cipher state, or authority rules.

use api::interact::server_ordered::{ServerOrderedDispatch, ServerOrderedRequest};
use api::snapshot::{GameSnapshot, LocView, WorldTile};
use client::client::{client::LocalAnimationUpdate, Client};
use client::io::PacketObserver;
use host::SlotInput;
use script::native::{HostAuthority, ScriptStatus};
use script::surface::ServerOrderedEnvelope;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, LazyLock, Mutex, Weak};
use std::time::Duration;

mod dispatch;
mod observation;
pub(crate) use observation::BeforeFrameFlags;

thread_local! {
    static CURRENT_HOOK: RefCell<Option<Arc<TickEngineTestHook>>> = const { RefCell::new(None) };
}

static REGISTERED_HOOKS: LazyLock<Mutex<HashMap<String, Weak<TickEngineTestHook>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// A real transport mutation performed by the loopback test proxy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportMutation {
    /// Hold the encoded request until one host frame after the next observed
    /// PLAYER_INFO edge.
    HoldThroughNextEdge,
    /// Hold encoded bytes until the next real content dispatch begins.
    HoldUntilNextDispatch,
    /// Join bytes from a later real dispatch to a held multi-request gate.
    JoinActiveGate,
    /// Forward the first packet, then hold the remaining stream bytes through
    /// the next observed PLAYER_INFO edge.
    SplitAfterFirstPacket,
    /// Forward the first `packet_count` encoded packets and drop the
    /// remaining bytes at the proxy. The host dispatcher still completes.
    DropSuffixAfterPacket(usize),
}

/// Controls a byte-preserving proxy between the real encrypted Client and the
/// configured loopback engine. Implementations never decode or rewrite bytes.
pub trait OrderedTransportController: Send + Sync {
    /// Begin gating the client-to-engine stream before the real dispatcher emits.
    fn begin_dispatch(
        &self,
        request_id: u64,
        mutation: TransportMutation,
        game_tick: u32,
        host_frame: u64,
    );

    /// Report one packet that the real Client encoded into its outgoing stream.
    fn packet_committed(
        &self,
        request_id: u64,
        packet_index: usize,
        opcode: u8,
        encoded_length: usize,
    );

    /// Advance the release condition using an observed host frame.
    fn observed_frame(&self, game_tick: u32, tick_edge: bool, host_frame: u64);
    /// Finish request-scoped gating when the real dispatcher returns.
    fn end_dispatch(&self, request_id: u64, host_frame: u64);
}

/// A snapshot change authorized only for a named live test case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchMutation {
    /// Remove one real scene loc immediately before the API's normal preflight.
    RemoveLoc { id: i32, tile: WorldTile },
    /// Revoke the real native request after this many packets were encoded.
    CancelAfterPackets(usize),
    /// Gate actual encoded bytes through the installed loopback proxy.
    Transport(TransportMutation),
    /// Hold the next real KnifeArm dispatch through one PLAYER_INFO edge.
    HoldNextKnifeArm,
}

/// Whether a frame was first observed on a PLAYER_INFO edge or a wake poll.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PollKind {
    /// The frame carried a new game tick.
    Edge,
    /// The frame observed a family change without a new game tick.
    Wake,
}

/// One newly first-seen chat line, attributed to its actual host poll.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatObservation {
    /// Monotonic Play script tick when the line was first visible.
    pub game_tick: u32,
    /// Client chat-ring sequence assigned by the real Client.
    pub sequence: i32,
    /// Text from the real snapshot.
    pub text: String,
    /// Poll kind which first observed this sequence.
    pub poll: PollKind,
}

impl ChatObservation {
    /// First possible PLAYER_INFO tick for this first-seen chat row.
    /// Edge rows span [t, t+1]; a wake row belongs to [t+1, t+1].
    pub fn first_attributable_tick(&self) -> u64 {
        u64::from(self.game_tick) + u64::from(self.poll == PollKind::Wake)
    }
}

/// One host observation of the real encrypted Client session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameObservation {
    /// Monotonic host-observation index since this hook was created.
    pub host_frame: u64,
    /// Play's native script tick, shared with completion evidence.
    pub game_tick: u32,
    /// Session-relative Client snapshot tick, reset at a session boundary.
    pub client_tick: u32,
    /// Whether this observation is the PLAYER_INFO edge.
    pub tick_edge: bool,
    /// The Client's actual animation update, including its reception serial.
    pub animation: Option<LocalAnimationUpdate>,
    /// Newly first-seen chat rows on this poll.
    pub chat: Vec<ChatObservation>,
    /// Inventory counts requested by the live test.
    pub inventory_counts: Vec<(i32, i32)>,
    /// Count of the configured log item in the real Client inventory.
    pub log_count: i32,
    /// XP for every skill slot in the real Client snapshot.
    pub skill_xp: Vec<(i32, i32)>,
    /// Real local-player tile from this snapshot, when present.
    pub player_tile: Option<WorldTile>,
    /// The chat modal root visible to the script after test-only filtering.
    pub chat_modal_root: i32,
    /// The original Client chat root before the test-only snapshot filter.
    pub actual_chat_modal_root: i32,
    /// Actual inbound IF_CLOSE packet count for this Client session.
    pub server_if_close_packets: u64,
    /// Actual Client interface-family generation, before snapshot filtering.
    pub iface_generation: u64,
    /// Actual main-modal open observation stamp for this Client session.
    pub main_modal_opened_observation: u64,
    /// Actual main-modal close observation stamp for this Client session.
    pub main_modal_closed_observation: u64,
    /// True only when the test hook suppressed a real IF_OPENCHAT snapshot.
    pub suppressed_openchat: bool,
}

/// A dispatch result captured from the real ServerOrderedInputs dispatcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchObservation {
    /// Native Play/completion tick captured at this real dispatch.
    pub game_tick: u64,
    /// Receipt returned by the real API planner and encrypted Client driver.
    pub receipt: ServerOrderedDispatch,
    /// Debug rendering of the real typed request at dispatch time.
    pub request_debug: Option<String>,
    /// Whether the requested test-only snapshot mutation actually changed it.
    pub mutation_applied: bool,
}
/// One packet emitted by the real encrypted Client during measurement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WireObservation {
    /// Host observation index active when the Client committed the packet.
    pub host_frame: u64,
    /// Play script tick active when the Client committed the packet.
    pub game_tick: u32,
    /// Native request which owned this packet, if it was inside a dispatch.
    pub request_id: Option<u64>,
    /// Revision-specific encrypted packet opcode.
    pub opcode: u8,
    /// Encoded bytes, including opcode and any variable-length prefix.
    pub encoded_length: usize,
}

/// Bounded trace for one real-engine live case.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TickEngineTrace {
    /// Host observations in arrival order.
    pub frames: Vec<FrameObservation>,
    /// Receipts in actual dispatcher completion order.
    pub dispatches: Vec<DispatchObservation>,
    /// Actual encrypted Client packets emitted during measurement.
    pub wire: Vec<WireObservation>,
}

/// Snapshot view scoped to one real dispatcher call.
struct DispatchSnapshot<'a> {
    snapshot: Option<&'a mut GameSnapshot>,
    original_locs: Option<Vec<LocView>>,
    mutation_applied: bool,
}

impl<'a> DispatchSnapshot<'a> {
    fn begin(snapshot: Option<&'a mut GameSnapshot>, remove_loc: Option<(i32, WorldTile)>) -> Self {
        let mut scope = Self {
            snapshot,
            original_locs: None,
            mutation_applied: false,
        };
        let Some((id, tile)) = remove_loc else {
            return scope;
        };
        let Some(snapshot) = scope.snapshot.as_deref_mut() else {
            return scope;
        };
        if !snapshot
            .locs()
            .iter()
            .any(|loc| loc.id == id && loc.tile == tile)
        {
            return scope;
        }

        let original_locs = snapshot.locs().to_vec();
        let kept: Vec<_> = original_locs
            .iter()
            .filter(|loc| !(loc.id == id && loc.tile == tile))
            .cloned()
            .collect();
        snapshot.seed_locs(kept);
        scope.original_locs = Some(original_locs);
        scope.mutation_applied = true;
        scope
    }

    fn snapshot(&self) -> Option<&GameSnapshot> {
        self.snapshot.as_deref()
    }

    fn mutation_applied(&self) -> bool {
        self.mutation_applied
    }

    fn restore(&mut self) {
        if let Some(original_locs) = self.original_locs.take() {
            if let Some(snapshot) = self.snapshot.as_deref_mut() {
                snapshot.seed_locs(original_locs);
            }
        }
    }
}

impl Drop for DispatchSnapshot<'_> {
    fn drop(&mut self) {
        self.restore();
    }
}

struct ActiveDispatch {
    request_id: u64,
    authority: HostAuthority,
    packets: usize,
    cancel_after: Option<usize>,
    transport: Option<TransportMutation>,
}

struct HookState {
    trace: TickEngineTrace,
    pending_frame: Option<FrameObservation>,
    native_statuses: Vec<(u64, u32, Arc<ScriptStatus>)>,
    next_host_frame: u64,
    last_game_tick: u32,
    last_chat_sequence: i32,
    inventory_ids: Vec<i32>,
    log_id: i32,
    measurement_armed: bool,
    pending_mutations: VecDeque<DispatchMutation>,
    active_dispatch: Option<ActiveDispatch>,
    transport: Option<Arc<dyn OrderedTransportController>>,
    observer_session: Option<u64>,
    suppress_openchat_through_tick: Option<u32>,
}

/// A session-local test hook. It is never installed by a product path.
pub struct TickEngineTestHook {
    account: String,
    state: Mutex<HookState>,
    changed: Condvar,
}

impl TickEngineTestHook {
    /// Create a hook scoped to one exact Play slot name.
    pub fn new(account: impl Into<String>) -> Arc<Self> {
        Arc::new(Self {
            account: account.into(),
            state: Mutex::new(HookState {
                trace: TickEngineTrace::default(),
                pending_frame: None,
                native_statuses: Vec::new(),
                next_host_frame: 0,
                last_game_tick: 0,
                last_chat_sequence: 0,
                inventory_ids: Vec::new(),
                log_id: 1511,
                measurement_armed: false,
                pending_mutations: VecDeque::new(),
                active_dispatch: None,
                transport: None,
                observer_session: None,
                suppress_openchat_through_tick: None,
            }),
            changed: Condvar::new(),
        })
    }

    /// Register this hook for the named slot before starting the live Play.
    pub fn install(self: &Arc<Self>) {
        REGISTERED_HOOKS
            .lock()
            .expect("tick-engine hook registry poisoned")
            .insert(self.account.clone(), Arc::downgrade(self));
    }

    /// Remove this exact hook from future slot frames.
    pub fn uninstall(&self) {
        let mut hooks = REGISTERED_HOOKS
            .lock()
            .expect("tick-engine hook registry poisoned");
        if hooks
            .get(&self.account)
            .and_then(Weak::upgrade)
            .is_some_and(|hook| std::ptr::eq(Arc::as_ptr(&hook), self))
        {
            hooks.remove(&self.account);
        }
    }

    /// Bind the current slot worker to its registered live test hook.
    pub(crate) fn bind_current_for_account(account: &str) -> Option<Arc<Self>> {
        let hook = {
            let mut hooks = REGISTERED_HOOKS
                .lock()
                .expect("tick-engine hook registry poisoned");
            let hook = hooks.get(account).and_then(Weak::upgrade);
            if hook.is_none() {
                hooks.remove(account);
            }
            hook
        };
        CURRENT_HOOK.with(|current| {
            (*current.borrow_mut()).clone_from(&hook);
        });
        hook
    }

    /// Bind this hook to the current slot worker and install a packet observer
    /// that preserves the host's real SlotInput accounting.
    pub fn bind_client(
        self: &Arc<Self>,
        client: &mut Client,
        account: &str,
        input: Arc<SlotInput>,
    ) {
        if account != self.account {
            return;
        }
        CURRENT_HOOK.with(|current| {
            *current.borrow_mut() = Some(Arc::clone(self));
        });
        let session = client.gens.session;
        let should_install = {
            let mut state = self.state.lock().expect("tick-engine hook poisoned");
            if state.observer_session == Some(session) {
                false
            } else {
                state.observer_session = Some(session);
                true
            }
        };
        if should_install {
            let observer: Arc<dyn PacketObserver> = Arc::new(ObservedPackets {
                input,
                hook: Arc::downgrade(self),
            });
            client.out.set_observer(Some(observer));
        }
    }

    /// Return the hook bound by the current Play slot worker, if any.
    pub(crate) fn current() -> Option<Arc<Self>> {
        CURRENT_HOOK.with(|current| current.borrow().clone())
    }
}

/// RAII fence for the packet observer's request-specific authority.
pub(crate) struct DispatchGuard<'a> {
    hook: Arc<TickEngineTestHook>,
    request_id: u64,
    snapshot: DispatchSnapshot<'a>,
    request_debug: Option<String>,
}

impl DispatchGuard<'_> {
    /// Whether the requested snapshot edit removed the named live object.
    pub(crate) fn mutation_applied(&self) -> bool {
        self.snapshot.mutation_applied()
    }

    /// Snapshot view presented to the real dispatcher, scoped to this request.
    pub(crate) fn snapshot(&self) -> Option<&GameSnapshot> {
        self.snapshot.snapshot()
    }

    /// Return the real request's typed debug representation.
    pub(crate) fn request_debug(&self) -> Option<&str> {
        self.request_debug.as_deref()
    }
}

impl Drop for DispatchGuard<'_> {
    fn drop(&mut self) {
        self.snapshot.restore();
        self.hook.end_dispatch(self.request_id);
    }
}

struct ObservedPackets {
    input: Arc<SlotInput>,
    hook: Weak<TickEngineTestHook>,
}

impl PacketObserver for ObservedPackets {
    fn packet_body_length(&self, opcode: u8) -> i16 {
        PacketObserver::packet_body_length(self.input.as_ref(), opcode)
    }

    fn packet_committed(&self, opcode: u8, encoded_length: usize) {
        PacketObserver::packet_committed(self.input.as_ref(), opcode, encoded_length);
        if let Some(hook) = self.hook.upgrade() {
            hook.packet_committed(opcode, encoded_length);
        }
    }

    fn observed_tick(&self, tick: u64, session: u64) {
        PacketObserver::observed_tick(self.input.as_ref(), tick, session);
    }

    fn foreign_local_input(&self) {
        PacketObserver::foreign_local_input(self.input.as_ref());
    }

    fn committed_packet_count(&self) -> Option<u64> {
        PacketObserver::committed_packet_count(self.input.as_ref())
    }
}
