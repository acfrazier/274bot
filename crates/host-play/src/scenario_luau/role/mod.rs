use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, OnceLock,
    },
    time::{Duration, Instant},
};

use api::identity::SessionKey;
use api::lifecycle::{Intent, IntentGeneration};
use api::snapshot::{GameSnapshot, WorldTile};
use client::client::Client;
use parking_lot::{Mutex, MutexGuard};
use scenario::file_scenario::{self as grammar, FileCheck, FileJournal, FileRole};
use script::surface::extension::{
    ExtensionEnd, ExtensionEndCause, ExtensionFault, ExtensionFaultCode, ExtensionFunction,
};
use script::{
    surface::{
        extension::{
            ExtensionCall, ExtensionDock, ExtensionMode, ExtensionPayload, ExtensionValue,
            RunBinding,
        },
        SurfaceStart,
    },
    RunState, SlotScript,
};
use script_luau::{ExtensionRegistry, LuauScenarioExtension, LuauStartCard};
use serde_json::{json, Map, Value};

use super::{FileShotRequest, Run};
use crate::{script_runtime::NavBot, SlotArm};
mod action;
mod calls;
mod checks;
mod extension;
mod owner;
mod preamble;
mod retire;
mod shot;
mod walk;

use extension::*;
use walk::*;

const MAX_RECORDS: usize = 4096;
const LOGOUT_CAP: Duration = Duration::from_secs(30);
const MAINLAND_LANDING: (i32, i32, i32) = (3220, 3220, 0);
const DECODED_LIMIT: usize = 4096;
/// Action root ids stay disjoint from normal walk request ids.
const ACTION_ROOT_BASE: u64 = 1 << 62;

pub(crate) struct Role {
    id: u64,
    name: String,
    account: String,
    options: FileRole,
    dock: Arc<ExtensionDock>,
    boundary: Mutex<()>,
    ready: AtomicBool,
    gameplay_matched: AtomicBool,
    fenced: AtomicBool,
    started: AtomicBool,
    stopped: AtomicBool,
    shot: Mutex<Option<Shot>>,
    result: OnceLock<Value>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    preamble: Preamble,
    binding: Option<RunBinding>,
    subject: Option<script::slot::SlotExecutionRef>,
    session: Option<u64>,
    journal: FileJournal,
    notes: BTreeMap<String, String>,
    records: Vec<Value>,
    queued: Option<ExtensionCall>,
    seed: Option<SeedCall>,
    relog: Option<RelogCall>,
    checks: Vec<Check>,
    active_step: Option<(String, u64)>,
    last_call_tick: Option<u64>,
    gameplay_checks: usize,
    sealed: bool,
    logout: bool,
    logout_started: Option<(Instant, IntentGeneration, SessionKey)>,
    product_phase: bool,
    retirement: Option<script::slot::RetirementTicket>,
    terminal_shot_written: bool,
    /// Functional-profile shots a headless caller recorded as omitted; each
    /// completes on the next owner poll.
    omitted_shots: Vec<u64>,
    witness: Option<Value>,
    root: Option<WalkRoot>,
    action: Option<super::actions::ActionRoot>,
    paired: Vec<super::actions::PairedControl>,
    next_root: u64,
    /// Labelled held-check matches for `order` (LD2 §7.4).
    context: scenario::file_journal::CheckContext,
    /// The exact decoded provider while no fixture owns the client observer.
    packets: Option<super::packets::PacketProvider>,
    packets_attempted: bool,
}

#[derive(Default)]
enum Preamble {
    #[default]
    Begin,
    Mainland {
        session: u64,
        player_info: u64,
    },
    PreRelog {
        session: u64,
        chat: i32,
    },
    Relog {
        intent: IntentGeneration,
        before: SessionKey,
        sent: Instant,
    },
    PostRelog {
        session: u64,
        chat: i32,
    },
    Ready,
}

struct SeedCall {
    sequence: u64,
    pending: FixtureCall,
    observer: api::scenario_observe::ScenarioObserveAdapter,
    events: Box<[Option<api::scenario_observe::AppliedEvent>]>,
}

enum FixtureCall {
    Seed(super::fixtures::PendingSeed),
    Pack(super::plan::seed_pack::PendingPackSeed),
    ServerVar {
        query: super::fixtures::PendingGetvar,
        label: String,
        deadline: u64,
    },
}

struct RelogCall {
    sequence: u64,
    intent: IntentGeneration,
    before: SessionKey,
    snapshot_session: u64,
    sent_at: Instant,
}

struct Shot {
    request: FileShotRequest,
    sequence: Option<u64>,
    result: Option<Result<(u64, std::path::PathBuf), String>>,
    /// False until the tab interaction or the `-later` delay is done.
    visible: bool,
    options: ShotOptions,
    later_from: Option<Instant>,
}

#[derive(Default)]
struct ShotOptions {
    /// Side-tab index selected through the normal SideTab interaction.
    tab: Option<i32>,
    /// Monotonic delay before the separate `-later` capture (LD2 §9.2).
    again_after: Option<Duration>,
}

impl ShotOptions {
    pub(super) fn parse(args: &mut Map<String, Value>) -> Result<Self, String> {
        // Standard side-tab order: stats 1, quests 2, inventory 3, worn 4,
        // prayer 5, magic 6 (the same indices `InteractReq::SideTab` takes).
        let tab = optional_text(args, "tab")?
            .map(|name| match name.as_str() {
                "stats" => Ok(1),
                "quests" => Ok(2),
                "inventory" => Ok(3),
                "worn" => Ok(4),
                "prayer" => Ok(5),
                "magic" => Ok(6),
                _ => Err("shot.tab: expected inventory, worn, stats, quests, prayer or magic"),
            })
            .transpose()?;
        let again_after = take_optional_u64(args, "again_after_s", 1, 60)?.map(Duration::from_secs);
        Ok(Self { tab, again_after })
    }
}

struct Check {
    seq: u64,
    name: String,
    label: String,
    check: CheckKind,
    last_tick: u64,
    /// Admission budget in observed ticks, counted from activation.
    within: u64,
    /// A sequential observer stays inactive until this earlier check of the
    /// role has an outcome (LD2 §7.1 sequential baselines). Named `follows`
    /// because several checks already take an `after` mark.
    follows: Option<u64>,
    probe: bool,
    /// A `watch` returns a handle the dock keeps until it is awaited or the
    /// role retires it after the subject seal.
    handle: bool,
    /// The direct action root last linked to this check. A pre-registered
    /// watch rolls the link forward while active and unresolved.
    root: Option<u64>,
    /// A watch admitted without an open root may link to later action roots.
    link_future_root: bool,
    outcome: Option<ExtensionPayload>,
}

enum CheckKind {
    Proof(FileCheck),
    Signal(String),
}

impl CheckKind {
    pub(super) fn parse(name: &str, mut args: Map<String, Value>) -> Result<Self, String> {
        if name == "signal" {
            let name = grammar::take_string(&mut args, "name")?;
            grammar::empty(&args)?;
            Ok(Self::Signal(name))
        } else {
            FileCheck::parse(name, args).map(Self::Proof)
        }
    }
}

struct WalkRoot {
    request: u64,
    route_pending: bool,
    session: u64,
    target: WorldTile,
    radius: u16,
    send: Option<WalkSend>,
    /// Admitted from a sealed free-running subject (LD2 §10.1).
    subject: bool,
    /// PLAYER_INFO generation that first showed the settled arrival.
    arrived_at: Option<u64>,
    /// Route request id of the product walk that owns the slot's script route.
    route_owner: Option<u64>,
    /// Frames the renderer painted with this root's own script route drawn.
    painted_frames: u64,
}

impl WalkRoot {
    pub(super) fn arrival(&self, snapshot: &GameSnapshot) -> Option<WalkSend> {
        self.send.filter(|send| self.arrived_at(send, snapshot))
    }

    /// Whether the aim tile is reached and the player stands still on it.
    fn arrived_at(&self, send: &WalkSend, snapshot: &GameSnapshot) -> bool {
        !self.route_pending
            && send.door.is_none()
            && self.session == snapshot.gens().session
            && snapshot.gens().player_info > send.raw_player_info
            && snapshot.tile() == Some((send.aim.x, send.aim.z, send.aim.level))
            && snapshot
                .local_player()
                .is_some_and(|p| !p.player.actor.moving)
    }

    /// The arrival closure on a later PLAYER_INFO than the one that first
    /// showed the arrival. The final step's map-zone/zone triggers enqueue
    /// in that cycle's output and run in the next cycle's engine queue
    /// (engine NetworkPlayer.ts:238-281, World.ts:699-717,1101-1110).
    pub(super) fn settled_closure(&mut self, snapshot: &GameSnapshot) -> Option<(WalkSend, u64)> {
        let Some(send) = self.arrival(snapshot) else {
            self.arrived_at = None;
            return None;
        };
        let now = snapshot.gens().player_info;
        let first = *self.arrived_at.get_or_insert(now);
        (now > first).then_some((send, first))
    }

    pub(super) fn closure_record(
        &self,
        send: WalkSend,
        first: u64,
        snapshot: &GameSnapshot,
    ) -> Value {
        json!({"root":self.request,"disposition":"EffectClosed","route":"AdmittedCheckMatched",
            "case":"ground-walk-r289","subject":self.subject,"send_commit":send.commit,"sent_from":send.sent_from,
            "aim":send.aim,"send_player_info":send.raw_player_info,"arrival_player_info":first,
            "terminal_player_info":snapshot.gens().player_info,
            "nav_paint":{"source":"product_script_walk","route_owner":self.route_owner,
                "painted_frames":self.painted_frames}})
    }
}

/// The exact successful normal-owner movement attempt, not a route admission or queue sample.
#[derive(Clone, Copy)]
pub(crate) struct WalkSend {
    pub(crate) nav_request: u64,
    pub(crate) aim: WorldTile,
    pub(crate) sent_from: WorldTile,
    pub(crate) raw_player_info: u64,
    pub(crate) commit: u64,
    /// The contracted door loc this send opened; `None` for a ground walk.
    pub(crate) door: Option<i32>,
}

#[derive(Default)]
pub(crate) struct WalkTrace {
    pub(crate) request: u64,
    pub(crate) send: Option<WalkSend>,
    pub(crate) unsupported_continuation: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct WalkObservation {
    request: u64,
    send: Option<WalkSend>,
    unsupported_continuation: bool,
    outcome: u64,
    failed: bool,
    pending: bool,
    /// The slot's script route belongs to this product walk (ownership,
    /// not proof that a renderer drew it).
    route_owned: bool,
}

impl WalkObservation {
    pub(crate) fn capture(bot: &NavBot) -> Option<Self> {
        let trace = bot.file_walk.as_ref()?;
        Some(Self {
            request: trace.request,
            send: trace.send,
            unsupported_continuation: trace.unsupported_continuation,
            outcome: bot.walk_outcome_request_id,
            failed: bot.walk_outcome_failed || bot.walk_outcome_blocked,
            pending: bot.has_route() || bot.route_work_pending() || bot.bank_fetch.is_some(),
            route_owned: bot.has_route() && bot.route_request_id == trace.request,
        })
    }
}

impl Role {
    pub(super) fn new(id: u64, name: &str, account: &str, options: FileRole) -> Self {
        Self {
            id,
            name: name.into(),
            account: account.into(),
            options,
            dock: Arc::new(ExtensionDock::new()),
            boundary: Mutex::new(()),
            ready: AtomicBool::new(false),
            fenced: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            shot: Mutex::new(None),
            gameplay_matched: AtomicBool::new(false),
            started: AtomicBool::new(false),
            result: OnceLock::new(),
            state: Mutex::new(State::default()),
        }
    }

    pub(crate) fn account(&self) -> &str {
        &self.account
    }
    pub(crate) fn boundary(&self) -> MutexGuard<'_, ()> {
        self.boundary.lock()
    }
    pub(super) fn try_boundary(&self) -> Option<MutexGuard<'_, ()>> {
        self.boundary.try_lock()
    }
    pub(super) fn ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }
    pub(super) fn gameplay_matched(&self) -> bool {
        self.gameplay_matched.load(Ordering::Acquire)
    }
    pub(super) fn not_started(&self) -> bool {
        !self.started.load(Ordering::Acquire)
    }
    pub(super) fn done(&self) -> bool {
        self.result.get().is_some()
    }
    pub(super) fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }
    pub(super) fn resolved(&self) -> bool {
        self.result
            .get()
            .is_some_and(|result| result["resolved"] == true)
    }
    pub(crate) fn fenced(&self) -> bool {
        self.fenced.load(Ordering::Acquire)
    }

    pub(super) fn publish_fence(&self) {
        self.fenced.store(true, Ordering::Release);
        self.dock.publish_fence();
    }

    pub(super) fn revoke(&self) {
        self.fenced.store(true, Ordering::Release);
        self.dock.publish_revocation();
    }

    pub(super) fn receipt(&self) -> Value {
        self.result.get().cloned().unwrap_or_else(|| json!({"role": self.name, "account": self.account, "resolved": false, "fenced": self.fenced()}))
    }

    pub(crate) fn owner_frame(
        &self,
        run: &super::FileRun,
        client: &mut Client,
        snapshot: &GameSnapshot,
        slot: Option<&mut SlotScript>,
        inputs: OwnerInputs<'_>,
    ) {
        let run = &run.0;
        if self.done() {
            return;
        }
        run.check_deadline();
        let mut state = self.state.lock();
        let result = self.owner_poll(run, &mut state, client, snapshot, slot, &inputs);
        if let Err(error) = result {
            let phase = if state.product_phase {
                "product-or-oracle"
            } else {
                "fixture"
            };
            run.fail(format!("{} ({phase}): {error}", self.name));
        }
    }
    pub(super) fn finish_receipt(&self, state: &State, resolved: bool, logout: &str) {
        let _ = self.result.set(json!({"role":self.name,"role_id":self.id,"account":self.account,"resolved":resolved,"gameplay_checks":state.gameplay_checks,
            "gameplay_witness":state.witness,"logout":logout,"records":state.records,"script_notes":state.notes,
            "outcome_class":if state.product_phase {"product_or_oracle"} else {"fixture"},
            "retirement":state.retirement.as_ref().map(|ticket| json!({
                "slot_incarnation":ticket.execution.slot_incarnation,
                "start_serial":ticket.execution.start_serial,
                "before_generation":ticket.execution.runtime_generation,
                "after_generation":ticket.after_generation,
                "plan_id":ticket.authorization.plan_id,
                "step_ordinal":ticket.authorization.step_ordinal,
                "stop_ordinal":ticket.authorization.stop_ordinal
            })),
            "dock_end":self.dock.end().as_ref().map(end_record),"first_fault":self.dock.fault().as_ref().map(fault_record)}));
    }
    pub(super) fn complete(
        &self,
        state: &State,
        seq: u64,
        payload: ExtensionPayload,
    ) -> Result<(), String> {
        self.dock
            .complete(state.binding.ok_or("unbound completion")?, seq, payload)
            .map_err(|err| format!("{err:?}"))
    }
}

pub(crate) struct OwnerInputs<'a> {
    pub(crate) held: bool,
    pub(crate) selected: Option<&'a Arc<api::game_data::SelectedGameData>>,
    pub(crate) named_banks: &'a Arc<api::named_banks::NamedBankFacts>,
    pub(crate) start_hold: &'a std::sync::Mutex<std::sync::Weak<String>>,
    pub(crate) nav: Option<WalkObservation>,
    pub(crate) arm: &'a SlotArm,
    pub(crate) statuses: &'a Arc<std::sync::Mutex<Vec<crate::SlotStatus>>>,
}

impl State {
    pub(super) fn record(&mut self, record: Value) -> Result<(), String> {
        if self.records.len() == MAX_RECORDS {
            return Err("scenario receipt record capacity exhausted".into());
        }
        self.records.push(record);
        Ok(())
    }
}
