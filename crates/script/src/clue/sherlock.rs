//! Compiled solve-clue card (`Sherlock`): play, identify, dispatch.
//!
//! The clue machine is [`crate::clue`] — the same token / identify / phase /
//! clock machine the frozen JS wrapper calls through `__rs2b0t_clue`, running
//! on this slot's pump thread. This card owns no second solver: no
//! membership table, no trail table, no classify, no phase and no clock of
//! its own. It owns the two things that wrapper owned besides the machine:
//! lending the observed frame to the machine as its
//! [`Pages`](crate::clue::scene::Pages) — the borrowed row views below hand
//! the machine the frame's own npc, loc, ground, pack, worn, shop and board
//! rows, so a pass marshals nothing — and mapping the machine's own verbs
//! onto this slot's interact queue.
//!
//! One [`Script::tick`] is one wrapper `execute()` iteration:
//!
//! * No live session: the `begin` call. A refusal (no held membership, no
//!   clue facts) leaves the card idle and it asks again next tick; a
//!   `token` answer starts the session and this tick keeps iterating.
//! * Live: `next` calls until the machine waits, yields, ends the session or
//!   enqueues one verb — the one verb per tick the wrapper's own
//!   `delayTicks(1)` gives.
//! * `callback.enabled` is the machine's own gate question. The answer is
//!   `true` while this card is started (a compiled card ticks only while the
//!   slot runs it, and there is no settings `enabled` flag); `resume` then
//!   rides exactly the one following call.
//! * `callback.log` and `callback.setStatus` are forwarded to the shared
//!   native output owner without changing the machine's callback ordering.
//! * `grind-ready` continues this tick's iterate: the live-token handback is
//!   not a verb and not a delay, so the collect's own completion — the
//!   pack-full warning, `clue solved`, `grind-ready`, `done` — is reached
//!   inside the one tick that latched it. `supplies-needed` is the named
//!   wait-class: the tick ends there, nothing is fetched, and the token lives
//!   for the pack that posts the tool.
//! * `done`, `dead`, `abandon` and `guardian-lost` are terminal: the session
//!   ends, its token is cleared, and only `done` — the abort a finished
//!   collect dies on — advances the card's local solved count. An `aborted`
//!   answer ends too, on the machine's own reason: `none-held` is the landed
//!   abort and not a finished clue, and it counts nothing.
//! * Native death observation uses the shared `DeathLatch` chat signal. HP
//!   zero alone freezes this card before it can emit work, but does not end
//!   the clue; a newly latched death chat ends the live token without advancing
//!   `solved`, even if HP has already recovered. The shared clue machine's
//!   explicit observation input is supplied only by native callers, so
//!   compatibility callers keep their existing HP-based behavior.
//!
//! Every page is read fail-closed from the observed frame
//! (snapshot, tile and object names through the crate-private host-frame
//! bridge): an absent slot is omitted rather than
//! defaulted, so the machine never reads an invented `-1`, `28` or slot `0`.
//! The `next` page set is the adapter's: required keys always, optional
//! chat / bank / shop / overlay slots only when this frame carried them.
//! Native Sherlock starts a typed `Walk` action for every `walk-near` step, so
//! the clue machine is not pumped again until its destination settles.
//!
//! Out of scope for this card, on purpose: keyboard, the duel `3554` family,
//! honor-SETTINGS and loadout provisioning.
use super::*;

use crate::native::{
    ActionError, ActionHandle, CompiledCard, ConfigError, Interrupt, NativeOutput, NativePhase,
    NativeTick, PrepareContext, PreparedConfig, RetainedMemory, Script, ScriptFailure, ScriptFlow,
    ScriptStatus, SettingsApply, SettingsBag, StartError, StatusField, StatusValue, WalkAttempt,
    WalkEnd, WalkReceipt, WalkRecovery, WalkRecoveryFailure, WalkRecoveryFrame,
};
use api::snapshot::{ActorKind, ActorTargetView, GameSnapshot, SnapshotView, WorldTile};

use std::sync::{Arc, LazyLock};

use crate::card::SettingDef;
use crate::combat::{
    begin_clear_owned_prayers, ClearPrayers, Combat, CombatRequest, CombatTables, Hygiene,
    RaisedPrayers,
};
use crate::native::death::hitpoints_zero;
use crate::native::ledger::AfterHold;
use crate::native::walk::Walk;
use crate::paint::{host_control_buttons, ScriptPaint};
use crate::reach_rules::Target;
use crate::registry::CompiledId;
use api::selected::RunKey;
use std::task::Poll;

static CLUE_LIFECYCLE: crate::native::CardLifecycle = crate::native::CardLifecycle {
    on_stop,
    on_reset,
    on_resume,
    on_pause,
    on_hold,
};

/// The canonical compiled card for the clue machine.
pub const CARD: CompiledCard = CompiledCard {
    id: CompiledId("Sherlock"),
    native_kind: crate::native::request::NativeKind::Clue,
    name: "Sherlock",
    description: "Rust-native clue trail solver — waits for a clue and solves it.",
    category: "Treasure Trails",
    schema_version: 1,
    reads_schema_versions: &[],
    schema: settings_schema,
    per_account_settings: &[],
    prepare,
    create,
    lifecycle: Some(&CLUE_LIFECYCLE),
};

/// The canonical slice installed by hosts that include the clue card.
pub static CARDS: [CompiledCard; 1] = [CARD];

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SherlockSettings {
    // A profile-global value, not a card control. The existing clue adapter
    // does not implement the duel family; its action extraction owns that.
    #[serde(default, rename = "clueDuelPartner")]
    _clue_duel_partner: String,
    #[serde(default, rename = "allow_teleports")]
    _allow_teleports: bool,
    #[serde(default, rename = "allow_wilderness")]
    _allow_wilderness: bool,
    #[serde(default, rename = "allow_danger_zones")]
    _allow_danger_zones: bool,
}

fn settings_schema() -> &'static [SettingDef] {
    static SETTINGS: LazyLock<Vec<SettingDef>> = LazyLock::new(|| {
        [
            ("allow_teleports", "Allow teleports"),
            ("allow_wilderness", "Allow wilderness"),
            ("allow_danger_zones", "Allow danger zones"),
        ]
        .into_iter()
        .map(|(id, label)| SettingDef {
            id: id.into(),
            ty: "boolean".into(),
            default: Some("false".into()),
            label: Some(label.into()),
            min: None,
            max: None,
            step: None,
            options: Vec::new(),
            option_labels: Vec::new(),
            group: Some("Walk permissions".into()),
            show_if: None,
            options_from: None,
            csv_toggle: None,
            help: Some("Allow this script when the global setting is off.".into()),
            item_option_spec: None,
        })
        .collect()
    });
    &SETTINGS
}

fn prepare(
    cx: &mut PrepareContext<'_>,
    revision: u64,
    bag: Arc<SettingsBag>,
) -> Result<Arc<PreparedConfig>, StartError> {
    if cx.selected.trails().is_none()
        || cx.selected.talk_key().is_none()
        || cx.selected.trio_givers().is_none()
    {
        return Err(StartError::Unavailable(
            "Sherlock clue facts unavailable".into(),
        ));
    }
    let _settings = <SherlockSettings as serde::Deserialize>::deserialize(
        serde::de::value::MapDeserializer::new(
            bag.iter().map(|(key, value)| (key.as_str(), value)),
        ),
    )
    .map_err(|e| StartError::Config(ConfigError::new("", "invalid-settings", e.to_string())))?;
    let tables = CombatTables::build(Arc::clone(&cx.selected))
        .map_err(|_| StartError::Unavailable("Sherlock combat tables unavailable".into()))?;
    Ok(PreparedConfig::new(
        CARD.id,
        CARD.schema_version,
        revision,
        bag,
        Prepared { tables },
    ))
}

struct Prepared {
    tables: Arc<CombatTables>,
}

fn validate_config(config: &PreparedConfig) -> Result<(), ConfigError> {
    if config.card() != CARD.id
        || config.schema_version() != CARD.schema_version
        || config.get::<Prepared>().is_none()
    {
        return Err(ConfigError::new(
            "",
            "config-identity",
            "configuration does not belong to Sherlock",
        ));
    }
    Ok(())
}

fn create(
    run: RunKey,
    config: Arc<PreparedConfig>,
    retained: &mut RetainedMemory,
) -> Result<Box<dyn Script>, StartError> {
    validate_config(&config).map_err(StartError::Config)?;
    let tables = config
        .get::<Prepared>()
        .map(|prepared| Arc::clone(&prepared.tables));
    let retained = retained.sherlock();
    Ok(Box::new(Sherlock {
        run: Some(run),
        revision: config.revision(),
        dirty: true,
        hygiene_pending: false,
        death: crate::native::death::DeathLatch::from_watermark(retained.death_seq()),
        death_pending: retained.death_pending(),
        tables,
        ..Default::default()
    }))
}

/// The `generation` every call posts. The machine captures it at `begin` and
/// requires the same value back on every `next`; the compiled session is
/// aborted on its own pump instead ([`crate::slot::SlotScript`]), so the stamp
/// repeats the wrapper's own literal rather than carrying a session identity
/// of its own.
const GENERATION: u64 = 0;

/// The machine's own terminal kind for a finished collect and the one end this
/// card counts locally — the string the `end` predicate reads.
const DONE: &str = "done";

/// How many machine calls one tick may make before it waits for the next one.
/// The machine answers a gate question, a log line and a status line at most
/// once each before it waits, yields or enqueues, and a finished collect's own
/// exit is exactly four handoffs — the pack-full warning, the `clue solved`
/// status, the live-token `grind-ready` continue and the `done` behind it — so
/// four is every callback path; the bound is what keeps a changed machine from
/// parking the pump thread on one observed frame.
const CALLBACK_HANDOFFS: usize = 4;

/// One live native machine. Never both Combat and ClearPrayers.
enum Fight {
    Combat(ActionHandle<Combat>),
    ClearPrayers(ActionHandle<ClearPrayers>),
}

/// The historical ten active minutes, in 600 ms game ticks. This only bounds
/// fresh-plan admission; each Walk owns its independent progress deadline.
const CLUE_WALK_TRIP_TICKS: u64 = 1_000;

struct ClueWalk {
    target: (WorldTile, u16, Option<i32>),
    handle: Option<ActionHandle<Walk>>,
    recovery: WalkRecovery,
    deadline: u64,
}

impl ClueWalk {
    fn suspend(&mut self) {
        self.handle = None;
        self.recovery.suspend_follow();
    }

    fn poll(&mut self, tick: &mut NativeTick<'_>) -> Poll<Result<(), ScriptFailure>> {
        let expired = tick.cx.eligible_ticks() >= self.deadline;
        if let Some(handle) = self.handle.as_ref() {
            let result = std::task::ready!(tick.actions.poll(handle, &mut tick.cx));
            self.handle = None;
            let receipt = match result {
                Ok(receipt) => receipt,
                Err(ActionError::Stale | ActionError::Cancelled) => return Poll::Ready(Ok(())),
                Err(error) => return Poll::Ready(Err(clue_walk_action_failure(error))),
            };
            if let Some(end) =
                self.recovery
                    .observe(receipt, WalkRecoveryFrame::new(&tick.cx), false)
            {
                return Poll::Ready(end.map(|_| ()).map_err(clue_walk_recovery_failure));
            }
            // Fail on this receipt if the trip cannot start another plan.
            // Otherwise the core waits for the next eligible tick.
            return if expired {
                self.finish()
            } else {
                Poll::Pending
            };
        }

        if tick.cx.after_hold() == AfterHold::Settling || !tick.cx.may_begin_this_tick() {
            return Poll::Pending;
        }
        let attempt = std::task::ready!(self.recovery.next(WalkRecoveryFrame::new(&tick.cx)))
            .map_err(clue_walk_recovery_failure)?;
        if expired && attempt == WalkAttempt::Fresh {
            return self.finish();
        }
        let (target, radius, loc_id) = self.target;
        let request = crate::quester::families::reach::walk_request(
            target,
            radius,
            loc_id,
            tick.cx.evidence(),
        );
        match tick.actions.begin::<Walk>(request, &mut tick.cx) {
            Ok(handle) => {
                self.recovery
                    .submitted(attempt, WalkRecoveryFrame::new(&tick.cx), None);
                self.handle = Some(handle);
                Poll::Pending
            }
            Err(ActionError::Held | ActionError::Busy | ActionError::BudgetExhausted) => {
                Poll::Pending
            }
            Err(ActionError::Stale | ActionError::Cancelled) => Poll::Ready(Ok(())),
            Err(error) => Poll::Ready(Err(clue_walk_action_failure(error))),
        }
    }

    fn finish(&mut self) -> Poll<Result<(), ScriptFailure>> {
        self.recovery
            .finish()
            .map(|end| end.map(|_| ()).map_err(clue_walk_recovery_failure))
    }
}

/// The compiled solve-clue card.
#[derive(Default)]
pub struct Sherlock {
    /// The live session token; `None` while there is no session to continue.
    token: Option<u64>,
    /// Clue steps this card finished, advanced by the machine's terminal
    /// `done` and published through the shared status/paint projection.
    solved: u32,
    run: Option<RunKey>,
    revision: u64,
    status: Option<Arc<str>>,
    dirty: bool,
    /// Sequence-aware chat death observation. The slot retains its watermark
    /// across watchdog recreation so a death in the gap is still observed.
    death: crate::native::death::DeathLatch,
    /// A latched death waiting for the interaction sink to become available.
    death_pending: bool,
    fight: Option<Fight>,
    combat_id: Option<u32>,
    pending: Option<(u32, Arc<CombatRequest>)>,
    outcome: Option<Outcome>,
    hygiene_pending: bool,
    hygiene_owned: RaisedPrayers,
    tables: Option<Arc<CombatTables>>,
    blocked: Option<ScriptFailure>,
    block_user_input: bool,
    clue_walk: Option<ClueWalk>,
}

impl Script for Sherlock {
    fn tick(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        // A reconnect advances the run's session; publish the current key.
        let run = tick.cx.run();
        if self.run != Some(run) {
            // The reconnect hook aborts the solver's token; the next clue
            // step must be identified from the new session, not the old goal.
            self.clue_walk = None;
            self.run = Some(run);
            self.dirty = true;
        }
        let death_observed = self.death.observe(tick.cx.snapshot());
        if death_observed {
            if self.token.is_some() {
                self.death_pending = true;
            } else {
                // Do not start a new clue on the same frame as a death signal.
                self.cancel_for_death(tick.actions);
                self.persist_death_state(tick);
                self.publish(tick.output);
                return Ok(self
                    .blocked
                    .clone()
                    .map_or(ScriptFlow::Continue, ScriptFlow::Blocked));
            }
        }
        if self.death_pending {
            // The explicit signal is terminal even on a held/loading frame;
            // do not poll combat or emit any other work before aborting it.
            self.cancel_for_death(tick.actions);
            if self.tick_frame(tick, true) && self.token.is_none() {
                self.death_pending = false;
            }
            self.persist_death_state(tick);
            self.publish(tick.output);
            return Ok(self
                .blocked
                .clone()
                .map_or(ScriptFlow::Continue, ScriptFlow::Blocked));
        }
        self.persist_death_state(tick);
        if let Some(failure) = self.blocked.clone() {
            self.publish(tick.output);
            return Ok(ScriptFlow::Blocked(failure));
        }
        if !tick.cx.eligible()
            || !tick
                .frame()
                .snapshot()
                .is_some_and(|snapshot| snapshot.ingame() && snapshot.scene_state() == 2)
            || hitpoints_zero(tick.frame().snapshot().map(|snapshot| snapshot.stats()))
        {
            // Inactive, held and HP-zero frames never advance clue/combat work.
            // The latch still observes chat above, so a death while held is
            // consumed by the terminal branch instead of being lost.
            self.publish(tick.output);
            return Ok(ScriptFlow::Continue);
        }
        match self.poll_clue_walk(tick) {
            Poll::Pending => {
                self.publish(tick.output);
                return Ok(ScriptFlow::Continue);
            }
            Poll::Ready(()) => {}
        }
        match self.poll_fight(tick) {
            Poll::Pending => {
                self.publish(tick.output);
                return Ok(ScriptFlow::Continue);
            }
            Poll::Ready(()) => {}
        }
        if self.fight.is_some() {
            self.publish(tick.output);
            return Ok(ScriptFlow::Continue);
        }
        if let Some(failure) = self.blocked.clone() {
            self.publish(tick.output);
            return Ok(ScriptFlow::Blocked(failure));
        }
        if self.hygiene_pending {
            let Some(tables) = self.tables.as_ref() else {
                self.publish(tick.output);
                return Ok(ScriptFlow::Continue);
            };
            match begin_clear_owned_prayers(tables.selected(), self.hygiene_owned, tick) {
                Hygiene::Clean => {
                    self.hygiene_owned = RaisedPrayers::empty();
                    self.hygiene_pending = false;
                }
                Hygiene::Started(handle) => {
                    self.fight = Some(Fight::ClearPrayers(handle));
                    self.publish(tick.output);
                    return Ok(ScriptFlow::Continue);
                }
                Hygiene::Deferred => {
                    self.publish(tick.output);
                    return Ok(ScriptFlow::Continue);
                }
                Hygiene::Failed(_) => {
                    let failure = ScriptFailure {
                        code: Arc::from("combat-failed"),
                        message: Arc::from("prayer hygiene failed"),
                    };
                    self.blocked = Some(failure.clone());
                    self.publish(tick.output);
                    return Ok(ScriptFlow::Blocked(failure));
                }
            }
        }
        if let Some(failure) = self.blocked.clone() {
            self.publish(tick.output);
            return Ok(ScriptFlow::Blocked(failure));
        }
        if let Some((id, request)) = self.pending.take() {
            if let Some(tables) = self.tables.as_ref() {
                match tick.actions.begin::<Combat>(
                    (
                        Arc::clone(&request),
                        Arc::clone(tables),
                        tick.pvp_globals
                            .unwrap_or_else(crate::native::PvpGlobals::fail_closed),
                    ),
                    &mut tick.cx,
                ) {
                    Ok(handle) => {
                        self.fight = Some(Fight::Combat(handle));
                        self.combat_id = Some(id);
                        self.publish(tick.output);
                        return Ok(ScriptFlow::Continue);
                    }
                    Err(ActionError::Held | ActionError::Busy | ActionError::BudgetExhausted) => {
                        self.pending = Some((id, request));
                        self.publish(tick.output);
                        return Ok(ScriptFlow::Continue);
                    }
                    Err(_) => self.outcome = Some(Outcome::failed(id)),
                }
            } else {
                self.outcome = Some(Outcome::failed(id));
            }
        }
        self.tick_frame(tick, false);
        self.publish(tick.output);
        if let Some(failure) = self.blocked.clone() {
            return Ok(ScriptFlow::Blocked(failure));
        }
        Ok(ScriptFlow::Continue)
    }

    fn configure(&mut self, next: Arc<PreparedConfig>) -> Result<SettingsApply, ConfigError> {
        validate_config(&next)?;
        self.revision = next.revision();
        if let Some(prepared) = next.get::<Prepared>() {
            self.tables = Some(Arc::clone(&prepared.tables));
        }
        self.dirty = true;
        Ok(SettingsApply::Applied)
    }

    fn interrupt(&mut self, event: Interrupt) {
        if matches!(event, Interrupt::Pause) {
            if let Some(Fight::Combat(handle)) = self.fight.as_ref() {
                self.hygiene_owned = handle.prayer_cleanup();
            }
            if let Some(id) = self.combat_id.take() {
                self.outcome = Some(Outcome::cancelled(id));
            } else if let Some((id, _)) = self.pending.take() {
                self.outcome = Some(Outcome::cancelled(id));
            }
            self.fight = None;
            if let Some(walk) = self.clue_walk.as_mut() {
                walk.suspend();
            }
            self.hygiene_pending = !self.hygiene_owned.is_empty();
        }
    }

    fn prayer_cleanup(&self) -> RaisedPrayers {
        match self.fight.as_ref() {
            Some(Fight::Combat(handle)) => handle.prayer_cleanup(),
            _ => self.hygiene_owned,
        }
    }
}

/// The observed frame as the clue machine's [`Pages`]: every row scan below
/// borrows the snapshot's own rows and hands the machine borrowed views, so
/// one pass marshals nothing. A frame without a snapshot posts no pages at
/// all, exactly the page set the wrapper left absent.
struct SherlockPages<'a> {
    here: Option<(i32, i32, i32)>,
    hold: bool,
    selected: Option<&'a SelectedGameData>,
    snapshot: Option<&'a GameSnapshot>,
    names: Option<&'a api::obj_names::ObjNames>,
    view: SnapshotView<'a>,
}

impl<'a> SherlockPages<'a> {
    /// Lend this tick's observed frame: the borrow below extracts the
    /// frame's own long-lived rows, so the lens never keeps the tick itself
    /// borrowed.
    fn new(tick: &NativeTick<'a>) -> Self {
        let frame = tick.frame();
        Self {
            here: frame.here(),
            hold: frame.compiled().hold,
            selected: frame.compiled().selected,
            snapshot: frame.snapshot(),
            names: frame.obj_names(),
            view: tick.cx.snapshot(),
        }
    }

    /// The frame's own object-name table, when it has one.
    fn name(&self, id: i32) -> Option<&'a str> {
        self.names.and_then(|names| names.name(id))
    }
}

impl Pages for SherlockPages<'_> {
    fn here(&self) -> Option<Tile> {
        self.here.map(|(x, z, level)| Tile { x, z, level })
    }

    fn hold(&self) -> bool {
        self.hold
    }

    fn inv_size(&self) -> Option<i32> {
        Some(self.snapshot?.inventory_size())
    }

    fn self_slot(&self) -> Option<i32> {
        Some(self.snapshot?.self_slot())
    }

    fn main_modal_id(&self) -> Option<i32> {
        Some(self.snapshot?.modals().main)
    }

    fn chat_modal_id(&self) -> Option<i32> {
        Some(self.snapshot?.modals().chat)
    }

    fn chat_continue(&self) -> Option<bool> {
        Some(self.snapshot?.chat_continue_component_id() != -1)
    }

    fn count_dialog_open(&self) -> Option<bool> {
        Some(self.snapshot?.count_dialog_open())
    }

    fn bank_open(&self) -> Option<bool> {
        Some(self.snapshot?.bank_component_id() != -1)
    }

    fn shop_open(&self) -> Option<bool> {
        Some(self.snapshot?.shop().open)
    }

    fn hitpoints_zero(&self) -> bool {
        hitpoints_zero(self.snapshot.map(|snapshot| snapshot.stats()))
    }

    fn nearest_booth(&self) -> Option<BoothRef<'_>> {
        let loc = self.snapshot?.nearest_use_quickly_booth()?;
        let mut booth = BoothRef {
            x: loc.tile.x,
            z: loc.tile.z,
            level: loc.tile.level,
            id: loc.id,
            name: loc.name.as_deref().filter(|name| !name.is_empty()),
            action: loc
                .actions
                .iter()
                .flatten()
                .find(|action| action.eq_ignore_ascii_case("Use-quickly"))
                .map(String::as_str),
            // Native pages always carry the approach projection; the reach
            // flood itself never crosses the lens.
            approach_present: true,
            approach: None,
        };
        if let Some(facts) = Target::loc(loc).stand_facts(self.view) {
            booth.approach = Some(BoothApproach {
                can_operate: facts.ready,
                dest: facts.stand.map(|dest| Tile {
                    x: dest.x,
                    z: dest.z,
                    level: dest.level,
                }),
            });
        }
        Some(booth)
    }

    fn puzzle_board(&self) -> Option<BoardPage> {
        let board = self.snapshot?.puzzle_board();
        Some(BoardPage {
            component_id: board.component_id,
            size: board.size,
            generation: Some(board.generation),
        })
    }

    fn has_held(&self) -> bool {
        true
    }

    fn has_npcs(&self) -> bool {
        true
    }

    fn has_locs(&self) -> bool {
        true
    }

    fn has_ground(&self) -> bool {
        true
    }

    fn has_inv(&self) -> bool {
        true
    }

    fn has_worn(&self) -> bool {
        true
    }

    fn has_chat_options(&self) -> bool {
        self.snapshot.is_some_and(|snapshot| {
            snapshot
                .chat_options()
                .iter()
                .any(|row| !row.text.is_empty())
        })
    }

    fn has_shop_stock(&self) -> bool {
        self.snapshot.is_some_and(|snapshot| snapshot.shop().open)
    }

    fn has_missing_carry(&self) -> bool {
        // The native card never posts the navigator's carry vector: the
        // toll intercept is the compatibility isolate's own.
        false
    }

    fn for_each_held(&self, f: &mut dyn FnMut(i32, i32) -> ControlFlow<()>) {
        let Some(snapshot) = self.snapshot else {
            return;
        };
        for item in snapshot.inventory() {
            if f(item.def.id, item.count).is_break() {
                break;
            }
        }
    }

    fn for_each_npc<'a>(&'a self, f: &mut dyn FnMut(NpcRef<'a>) -> ControlFlow<()>) {
        let Some(snapshot) = self.snapshot else {
            return;
        };
        for npc in snapshot.npcs() {
            let (target_kind, target_index) = wire_target(npc.target);
            let row = NpcRef {
                index: Some(npc.index as i32),
                id: Some(npc.r#type.map_or(-1, |kind| kind as i32)),
                name: npc.name.as_deref(),
                level: Some(npc.network.level),
                network: network_tile(npc.network.x, npc.network.z, npc.network.level, npc.size),
                actions: Actions::Slots(&npc.actions),
                target_kind: Some(target_kind),
                target_index: Some(target_index),
            };
            if f(row).is_break() {
                break;
            }
        }
    }

    fn for_each_loc<'a>(&'a self, f: &mut dyn FnMut(LocRef<'a>) -> ControlFlow<()>) {
        let Some(snapshot) = self.snapshot else {
            return;
        };
        for loc in snapshot.locs() {
            let row = LocRef {
                id: Some(loc.id),
                tile: Some(Tile {
                    x: loc.tile.x,
                    z: loc.tile.z,
                    level: loc.tile.level,
                }),
                actions: Actions::Slots(&loc.actions),
                can_operate_here: self.loc_operable_here(loc),
            };
            if f(row).is_break() {
                break;
            }
        }
    }

    fn for_each_ground<'a>(&'a self, f: &mut dyn FnMut(GroundRef<'a>) -> ControlFlow<()>) {
        let Some(snapshot) = self.snapshot else {
            return;
        };
        for item in snapshot.ground_items() {
            let row = GroundRef {
                id: Some(item.def.id),
                name: self.name(item.def.id),
                tile: Some(Tile {
                    x: item.tile.x,
                    z: item.tile.z,
                    level: item.tile.level,
                }),
                actions: Actions::Slots(&item.actions),
            };
            if f(row).is_break() {
                break;
            }
        }
    }

    fn for_each_inv<'a>(&'a self, f: &mut dyn FnMut(ItemRef<'a>) -> ControlFlow<()>) {
        let Some(snapshot) = self.snapshot else {
            return;
        };
        for item in snapshot.inventory() {
            let row = ItemRef {
                id: Some(item.def.id),
                name: self.name(item.def.id).or(item.def.name.as_deref()),
                count: Some(item.count),
            };
            if f(row).is_break() {
                break;
            }
        }
    }

    fn for_each_worn<'a>(&'a self, f: &mut dyn FnMut(ItemRef<'a>) -> ControlFlow<()>) {
        let Some(snapshot) = self.snapshot else {
            return;
        };
        for item in snapshot.equipment() {
            let row = ItemRef {
                id: Some(item.def.id),
                name: self
                    .name(item.def.id)
                    .or(item.def.name.as_deref())
                    .filter(|name| !name.is_empty()),
                count: Some(item.count),
            };
            if f(row).is_break() {
                break;
            }
        }
    }

    fn for_each_chat_option<'a>(
        &'a self,
        f: &mut dyn FnMut(Option<i32>, &'a str) -> ControlFlow<()>,
    ) {
        let Some(snapshot) = self.snapshot else {
            return;
        };
        for (index, option) in snapshot.chat_options().iter().enumerate() {
            // The empty rows keep the original 1-based slots so a dropped row
            // does not renumber the ones around it.
            if !option.text.is_empty() && f(Some(index as i32 + 1), &option.text).is_break() {
                break;
            }
        }
    }

    fn for_each_shop_stock<'a>(&'a self, f: &mut dyn FnMut(StockRef<'a>) -> ControlFlow<()>) {
        let Some(snapshot) = self.snapshot else {
            return;
        };
        if !snapshot.shop().open {
            return;
        }
        for item in snapshot.shop().stock.iter() {
            let row = StockRef {
                id: Some(item.def.id),
                name: item.def.name.as_deref().filter(|name| !name.is_empty()),
                slot: Some(item.slot),
                component: Some(item.component_id),
            };
            if f(row).is_break() {
                break;
            }
        }
    }

    fn for_each_missing_carry(&self, _f: &mut dyn FnMut(i32, i32) -> ControlFlow<()>) {}

    fn for_each_puzzle_piece(&self, f: &mut dyn FnMut(i32, i32) -> ControlFlow<()>) {
        let Some(snapshot) = self.snapshot else {
            return;
        };
        let board = snapshot.puzzle_board();
        for item in board.items {
            if f(item.slot, item.def.id).is_break() {
                break;
            }
        }
    }

    fn observe_chat_death(&self, _latch: &mut crate::native::death::DeathLatch) -> bool {
        // Native death authority is the typed `death_observed` argument the
        // card passes to `next_native`; the machine never runs the
        // compatibility chat scan on a native call.
        false
    }
}

impl SherlockPages<'_> {
    /// Native-only approach proof for a clue loc near the player: the reach
    /// capability's operate verdict for a footprint loc
    /// (`Target::footprint_operable`). Keep it off distant rows (outside the
    /// clue arrival radius the page is read at) and omit unknown geometry
    /// rather than posting a guessed false.
    fn loc_operable_here(&self, loc: &api::snapshot::LocView) -> Option<bool> {
        let (x, z, level) = self.here?;
        if loc.tile.level != level
            || (i64::from(loc.tile.x) - i64::from(x))
                .abs()
                .max((i64::from(loc.tile.z) - i64::from(z)).abs())
                > i64::from(ARRIVE_RADIUS)
        {
            return None;
        }
        Target::loc(loc).footprint_operable(self.view)
    }
}

impl Sherlock {
    fn persist_death_state(&self, tick: &mut NativeTick<'_>) {
        let retained = tick.cx.retained().sherlock();
        retained.set_death_seq(self.death.watermark());
        retained.set_death_pending(self.death_pending);
    }

    fn poll_clue_walk(&mut self, tick: &mut NativeTick<'_>) -> Poll<()> {
        let Some(walk) = self.clue_walk.as_mut() else {
            return Poll::Ready(());
        };
        let result = std::task::ready!(walk.poll(tick));
        self.clue_walk = None;
        if let Err(failure) = result {
            self.blocked = Some(failure);
        }
        Poll::Ready(())
    }

    fn poll_fight(&mut self, tick: &mut NativeTick<'_>) -> Poll<()> {
        if let Some(Fight::Combat(handle)) = self.fight.as_ref() {
            self.hygiene_owned = handle.prayer_cleanup();
        }
        match self.fight.as_ref() {
            Some(Fight::Combat(handle)) => match tick.actions.poll(handle, &mut tick.cx) {
                Poll::Pending => Poll::Pending,
                Poll::Ready(result) => {
                    let id = self.combat_id.take().unwrap_or(0);
                    self.fight = None;
                    if result.is_err() {
                        self.hygiene_pending = !self.hygiene_owned.is_empty();
                    } else {
                        self.hygiene_owned = RaisedPrayers::empty();
                        self.hygiene_pending = false;
                    }
                    if matches!(result, Err(ActionError::UserInput)) {
                        self.block_user_input = true;
                    }
                    self.outcome = Some(Outcome::from_poll(id, result));
                    Poll::Ready(())
                }
            },
            Some(Fight::ClearPrayers(handle)) => match tick.actions.poll(handle, &mut tick.cx) {
                Poll::Pending => Poll::Pending,
                Poll::Ready(Ok(report)) => {
                    self.fight = None;
                    if report.timed_out != 0 {
                        self.hygiene_pending = !self.hygiene_owned.is_empty();
                        self.blocked = Some(hygiene_failure(ActionError::Blocked(Arc::from(
                            "prayer cleanup timed out",
                        ))));
                    } else {
                        self.hygiene_owned = RaisedPrayers::empty();
                        self.hygiene_pending = false;
                    }
                    Poll::Ready(())
                }
                Poll::Ready(Err(
                    ActionError::Busy
                    | ActionError::Held
                    | ActionError::Stale
                    | ActionError::Cancelled
                    | ActionError::BudgetExhausted,
                )) => {
                    self.fight = None;
                    Poll::Ready(())
                }
                Poll::Ready(Err(error)) => {
                    self.fight = None;
                    self.blocked = Some(hygiene_failure(error));
                    Poll::Ready(())
                }
            },
            None => Poll::Ready(()),
        }
    }

    fn tick_frame(&mut self, tick: &mut NativeTick<'_>, death_observed: bool) -> bool {
        let Some(mut sink) = tick.frame_mut().compiled_mut().interacts.take() else {
            return false;
        };
        let previous = (self.token, self.solved);
        let pages = SherlockPages::new(tick);
        self.pump(tick, &pages, &mut sink, death_observed);
        self.dirty |= previous != (self.token, self.solved);
        tick.frame_mut().compiled_mut().interacts = Some(sink);
        true
    }

    fn publish(&mut self, output: &mut dyn NativeOutput) {
        let Some(run) = self.run else { return };
        if !std::mem::take(&mut self.dirty) {
            return;
        }
        let text = self
            .status
            .clone()
            .unwrap_or_else(|| Arc::from("Waiting for a clue"));
        output.status(ScriptStatus {
            run,
            card: CARD.id,
            phase: if self.token.is_some() {
                NativePhase::Working
            } else {
                NativePhase::Waiting
            },
            active_settings: self.revision,
            pending_settings: None,
            fields: Arc::from([
                StatusField {
                    key: "status",
                    label: "Status",
                    value: StatusValue::Text(text.clone()),
                },
                StatusField {
                    key: "solved",
                    label: "Clues solved",
                    value: StatusValue::Integer(i64::from(self.solved)),
                },
            ]),
            survival: crate::survival::SurvivalReport::default(),
            failure: None,
        });
        output.paint(Arc::new(ScriptPaint {
            title: Some(CARD.name.into()),
            lines: vec![text.to_string(), format!("Clues solved: {}", self.solved)],
            // The host Pause and Stop controls, as a compat helper
            // paint advertises them.
            buttons: host_control_buttons(),
            generation: run.run,
            ..Default::default()
        }));
    }

    /// One pump iteration: the `begin` call while there is no live session,
    /// then one `execute()` iteration over it.
    fn pump(
        &mut self,
        tick: &mut NativeTick<'_>,
        pages: &SherlockPages<'_>,
        sink: &mut Vec<InteractReq>,
        death_observed: bool,
    ) {
        let selected = pages.selected;
        let token = match self.token {
            Some(token) => token,
            None => {
                let begin = dispatch(
                    selected,
                    &json!({ "op": "begin", "generation": GENERATION }),
                    pages,
                );
                let Some(started) = answered_token(&begin) else {
                    return;
                };
                self.token = Some(started);
                started
            }
        };
        let combat = self.outcome.take();
        let page = json!({
            "op": "next",
            "token": token,
            "generation": GENERATION,
            "combat_driver": true,
        });
        self.iterate(tick, pages, page, sink, death_observed, combat);
        if self.block_user_input {
            self.block_user_input = false;
            self.blocked = Some(ScriptFailure {
                code: Arc::from("manual-movement"),
                message: Arc::from("manual movement"),
            });
        }
    }

    fn iterate(
        &mut self,
        tick: &mut NativeTick<'_>,
        pages: &SherlockPages<'_>,
        mut page: Value,
        sink: &mut Vec<InteractReq>,
        death_observed: bool,
        combat: Option<Outcome>,
    ) {
        let selected = pages.selected;
        let mut resume = false;
        for _ in 0..CALLBACK_HANDOFFS {
            let Some(fields) = page.as_object_mut() else {
                return;
            };
            if resume {
                fields.insert("resume".into(), Value::Bool(true));
            } else {
                fields.remove("resume");
            }
            let answer = next_native(
                selected,
                &page,
                pages,
                death_observed,
                tick.cx.evidence().tick,
                combat.as_ref(),
            );
            resume = false;
            let kind = answer.get("kind").and_then(Value::as_str).unwrap_or("");
            match kind {
                "callback.enabled" => resume = true,
                "callback.log" => {
                    if let Some(message) = answer.get("message").and_then(Value::as_str) {
                        tick.output.log(api::hostlog::Level::Info, message);
                    }
                }
                "callback.setStatus" => {
                    if let Some(message) = answer.get("message").and_then(Value::as_str) {
                        if self.status.as_deref() != Some(message) {
                            self.status = Some(Arc::from(message));
                            self.dirty = true;
                        }
                    }
                }
                "wait" | "yield" | "supplies-needed" => return,
                "grind-ready" => {}
                "done" | "dead" | "abandon" | "guardian-lost" => {
                    self.end(kind);
                    return;
                }
                "aborted" => {
                    let reason = answer.get("reason").and_then(Value::as_str).unwrap_or("");
                    self.end(reason);
                    let bank_failure = reason == BANK_APPROACH_FAILED;
                    if reason.starts_with("combat-") || bank_failure {
                        self.blocked = Some(ScriptFailure {
                            code: Arc::from(reason),
                            message: Arc::from(if bank_failure {
                                "bank approach/open did not reach a ready bank before its deadline"
                            } else {
                                reason
                            }),
                        });
                    }
                    return;
                }
                "walk-near" => {
                    self.begin_clue_walk(tick, &answer);
                    return;
                }
                "combat" => {
                    self.begin_combat(tick, &answer);
                    return;
                }
                kind => {
                    enqueue(sink, kind, &answer);
                    return;
                }
            }
        }
    }

    fn begin_combat(&mut self, tick: &mut NativeTick<'_>, answer: &Value) {
        let Some(d) = Delegation::parse(answer) else {
            self.end("clue-combat-verb");
            return;
        };
        let Some(tables) = self.tables.as_ref() else {
            self.outcome = Some(Outcome::failed(d.id()));
            return;
        };
        match tick.actions.begin::<Combat>(
            (
                Arc::new(d.request()),
                Arc::clone(tables),
                tick.pvp_globals
                    .unwrap_or_else(crate::native::PvpGlobals::fail_closed),
            ),
            &mut tick.cx,
        ) {
            Ok(handle) => {
                self.fight = Some(Fight::Combat(handle));
                self.combat_id = Some(d.id());
                let name = tables
                    .npc(d.npc_type())
                    .and_then(|row| row.display.as_deref())
                    .unwrap_or("guardian");
                let status = Arc::<str>::from(format!("Fighting {name}"));
                if self.status.as_deref() != Some(status.as_ref()) {
                    self.status = Some(status);
                    self.dirty = true;
                }
            }
            Err(ActionError::Held | ActionError::Busy | ActionError::BudgetExhausted) => {
                self.pending = Some((d.id(), Arc::new(d.request())));
            }
            Err(_) => self.outcome = Some(Outcome::failed(d.id())),
        }
    }

    /// Own the same clue goal through its initial walk and one fresh plan.
    fn begin_clue_walk(&mut self, tick: &mut NativeTick<'_>, answer: &Value) {
        let Some(target) = clue_walk_target(answer) else {
            self.blocked = Some(ScriptFailure {
                code: Arc::from("clue-walk-invalid"),
                message: Arc::from("clue walk target is malformed"),
            });
            return;
        };
        self.clue_walk = Some(ClueWalk {
            target,
            handle: None,
            recovery: WalkRecovery::default(),
            deadline: tick
                .cx
                .eligible_ticks()
                .saturating_add(CLUE_WALK_TRIP_TICKS),
        });
        let _ = self.poll_clue_walk(tick);
    }

    /// Abort action authorities after the chat latch confirms death. The clue
    /// machine receives the terminal signal separately so this cannot be
    /// mistaken for a combat result or a solved clue.
    fn cancel_for_death(&mut self, actions: &mut crate::native::NativeActions) {
        if let Some(fight) = self.fight.take() {
            match fight {
                Fight::Combat(handle) => actions.cancel(handle),
                Fight::ClearPrayers(handle) => actions.cancel(handle),
            }
        }
        self.clue_walk = None;
        // Death turns prayers off. A later activation belongs to the user,
        // not to the Combat owner that died.
        self.hygiene_owned = RaisedPrayers::empty();
        self.hygiene_pending = false;
        self.combat_id = None;
        self.pending = None;
        self.outcome = None;
        self.block_user_input = false;
    }

    /// End the live session and clear its token. The machine's own `done` —
    /// the abort a finished collect dies on — is the one end this card counts
    /// locally; a `none-held` abort, a terminal `dead`, `abandon` or
    /// `guardian-lost`, and the stale token a stop or a reset leaves just end
    /// it. Nothing is emitted either way: the machine owns completion, and its
    /// `clue solved` line is answered rather than posted on.
    fn end(&mut self, reason: &str) {
        if reason == DONE {
            self.solved = self.solved.saturating_add(1);
        }
        self.token = None;
        self.death_pending = false;
    }
}

fn clue_walk_target(step: &Value) -> Option<(WorldTile, u16, Option<i32>)> {
    if step.get("kind").and_then(Value::as_str) != Some("walk-near") {
        return None;
    }
    let radius = u16::try_from(i32::try_from(step.get("radius")?.as_i64()?).ok()?).ok()?;
    let loc_id = match step.get("loc_id") {
        Some(value) => Some(i32::try_from(value.as_i64()?).ok()?),
        None => None,
    };
    Some((
        WorldTile {
            x: i32::try_from(step.get("x")?.as_i64()?).ok()?,
            z: i32::try_from(step.get("z")?.as_i64()?).ok()?,
            level: i32::try_from(step.get("level")?.as_i64()?).ok()?,
        },
        radius,
        loc_id,
    ))
}

fn clue_walk_recovery_failure(failure: WalkRecoveryFailure) -> ScriptFailure {
    match failure {
        WalkRecoveryFailure::Receipt(receipt) => clue_walk_receipt_failure(&receipt),
        WalkRecoveryFailure::Interrupted(error) => clue_walk_action_failure(error),
    }
}

fn clue_walk_receipt_failure(receipt: &WalkReceipt) -> ScriptFailure {
    if receipt.end == WalkEnd::UserInput {
        return clue_walk_action_failure(ActionError::UserInput);
    }
    ScriptFailure {
        code: Arc::from("clue-walk-failed"),
        message: receipt
            .failure_detail()
            .unwrap_or_else(|| Arc::from("clue walk ended before arrival")),
    }
}

fn clue_walk_action_failure(error: ActionError) -> ScriptFailure {
    let (code, message) = match error {
        ActionError::UserInput => ("manual-movement", Arc::from("manual movement")),
        ActionError::Failed(message)
        | ActionError::Blocked(message)
        | ActionError::Unavailable(message) => ("clue-walk-failed", message),
        _ => ("clue-walk-failed", Arc::from("clue walk action failed")),
    };
    ScriptFailure {
        code: Arc::from(code),
        message,
    }
}

fn hygiene_failure(error: ActionError) -> ScriptFailure {
    let message = match error {
        ActionError::Failed(message)
        | ActionError::Blocked(message)
        | ActionError::Unavailable(message) => message,
        _ => Arc::from("prayer hygiene failed"),
    };
    ScriptFailure {
        code: Arc::from("combat-failed"),
        message,
    }
}

/// The posted target pair: `1` an npc, `2` a player, and the `(0, -1)` pair
/// neither the machine's `targets_me` nor a posted local npc target matches —
/// the same wire pair the posted scene rows carry.
fn wire_target(target: Option<ActorTargetView>) -> (i32, i32) {
    match target {
        Some(target) => (
            match target.kind {
                ActorKind::Npc => 1,
                ActorKind::Player => 2,
            },
            target.index as i32,
        ),
        None => (0, -1),
    }
}

/// The token a `begin` answer started, when it started one.
fn answered_token(answer: &Value) -> Option<u64> {
    (answer.get("kind").and_then(Value::as_str) == Some("token"))
        .then(|| answer.get("token").and_then(Value::as_u64))
        .flatten()
}

/// Map one machine verb onto this slot's interact queue: the same variants the
/// isolate forwards for the same verbs, one explicit arm per kind.
///
/// The compatibility path maps ordinary `walk-near` verbs to radius walks.
/// A loc-backed `walk-near` is native-only: native Sherlock starts the shared
/// `Walk` action with the explicit loc identity, while `verb_req` rejects that
/// enriched step rather than silently dropping the approach target. Other
/// loc, npc and obj verbs keep the identity the machine posted beside them, so
/// the host matches that row and refuses a stale one.
fn enqueue(sink: &mut Vec<InteractReq>, _kind: &str, step: &Value) {
    if let Some(req) = verb_req(step) {
        sink.push(req);
    }
}
