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
mod answers;
use answers::*;

mod config;
mod failures;
mod pages;
mod walk;
use {config::*, failures::*, pages::SherlockPages, walk::*};

use crate::{
    combat::{
        begin_clear_owned_prayers, ClearPrayers, Combat, CombatRequest, CombatTables, Hygiene,
        RaisedPrayers,
    },
    native::{
        death::hitpoints_zero, walk::Walk, ActionError, ActionHandle, CompiledCard, ConfigError,
        Interrupt, NativeOutput, NativePhase, NativeTick, PreparedConfig, Script, ScriptFailure,
        ScriptFlow, ScriptStatus, SettingsApply, StatusField, StatusValue, WalkRecovery,
    },
    paint::{host_control_buttons, ScriptPaint},
    registry::CompiledId,
};
use api::{
    selected::RunKey,
    snapshot::{ActorKind, ActorTargetView},
};
use std::{sync::Arc, task::Poll};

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
        self.sync_run(tick);
        if let Some(flow) = self.death_frame(tick) {
            return Ok(flow);
        }
        self.persist_death_state(tick);
        if let Some(flow) = self.gate_frame(tick) {
            return Ok(flow);
        }
        if let Some(flow) = self.walk_and_fight_frame(tick) {
            return Ok(flow);
        }
        if let Some(flow) = self.hygiene_frame(tick) {
            return Ok(flow);
        }
        if let Some(flow) = self.start_pending(tick) {
            return Ok(flow);
        }
        self.tick_frame(tick, false);
        self.publish(tick.output);
        Ok(self.blocked_flow())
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

impl Sherlock {
    /// A reconnect advances the run's session; the clue walk is dropped and the
    /// current key is published again.
    fn sync_run(&mut self, tick: &NativeTick<'_>) {
        let run = tick.cx.run();
        if self.run != Some(run) {
            // The reconnect hook aborts the solver's token; the next clue
            // step must be identified from the new session, not the old goal.
            self.clue_walk = None;
            self.run = Some(run);
            self.dirty = true;
        }
    }

    /// The frame's death checks. A death that lands while a token is live is
    /// held until the token ends; a fresh death aborts combat and reports the
    /// block, and a pending death does the same on every frame until it clears.
    fn death_frame(&mut self, tick: &mut NativeTick<'_>) -> Option<ScriptFlow> {
        if self.death.observe(tick.cx.snapshot()) {
            if self.token.is_some() {
                self.death_pending = true;
            } else {
                // Do not start a new clue on the same frame as a death signal.
                self.cancel_for_death(tick.actions);
                self.persist_death_state(tick);
                self.publish(tick.output);
                return Some(self.blocked_flow());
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
            return Some(self.blocked_flow());
        }
        None
    }

    /// The block the run reports now, or a plain continue when it is not blocked.
    fn blocked_flow(&self) -> ScriptFlow {
        self.blocked
            .clone()
            .map_or(ScriptFlow::Continue, ScriptFlow::Blocked)
    }

    /// The frame's gate: a blocked run reports its block, and an inactive frame
    /// never advances clue or combat work.
    fn gate_frame(&mut self, tick: &mut NativeTick<'_>) -> Option<ScriptFlow> {
        if let Some(failure) = self.blocked.clone() {
            self.publish(tick.output);
            return Some(ScriptFlow::Blocked(failure));
        }
        if Self::frame_active(tick) {
            return None;
        }
        // Inactive, held and HP-zero frames never advance clue/combat work.
        // The latch still observes chat above, so a death while held is
        // consumed by the terminal branch instead of being lost.
        self.publish(tick.output);
        Some(ScriptFlow::Continue)
    }

    /// The clue walk, then the fight: each one that is still pending holds the
    /// frame, and a block raised by either reports it.
    fn walk_and_fight_frame(&mut self, tick: &mut NativeTick<'_>) -> Option<ScriptFlow> {
        if self.poll_clue_walk(tick).is_pending() {
            self.publish(tick.output);
            return Some(ScriptFlow::Continue);
        }
        if self.poll_fight(tick).is_pending() {
            self.publish(tick.output);
            return Some(ScriptFlow::Continue);
        }
        if self.fight.is_some() {
            self.publish(tick.output);
            return Some(ScriptFlow::Continue);
        }
        if let Some(failure) = self.blocked.clone() {
            self.publish(tick.output);
            return Some(ScriptFlow::Blocked(failure));
        }
        None
    }

    /// Prayer hygiene: clear the prayers this run raised before the next need
    /// starts. `None` is a finished or absent hygiene pass.
    fn hygiene_frame(&mut self, tick: &mut NativeTick<'_>) -> Option<ScriptFlow> {
        if !self.hygiene_pending {
            return None;
        }
        let Some(tables) = self.tables.as_ref() else {
            self.publish(tick.output);
            return Some(ScriptFlow::Continue);
        };
        match begin_clear_owned_prayers(tables.selected(), self.hygiene_owned, tick) {
            Hygiene::Clean => {
                self.hygiene_owned = RaisedPrayers::empty();
                self.hygiene_pending = false;
                None
            }
            Hygiene::Started(handle) => {
                self.fight = Some(Fight::ClearPrayers(handle));
                self.publish(tick.output);
                Some(ScriptFlow::Continue)
            }
            Hygiene::Deferred => {
                self.publish(tick.output);
                Some(ScriptFlow::Continue)
            }
            Hygiene::Failed(_) => {
                let failure = ScriptFailure {
                    code: Arc::from("combat-failed"),
                    message: Arc::from("prayer hygiene failed"),
                };
                self.blocked = Some(failure.clone());
                self.publish(tick.output);
                Some(ScriptFlow::Blocked(failure))
            }
        }
    }

    /// The pending combat request: begin it when the run has its tables, hold
    /// it while the actions are busy, and fail its outcome otherwise.
    fn start_pending(&mut self, tick: &mut NativeTick<'_>) -> Option<ScriptFlow> {
        if let Some(failure) = self.blocked.clone() {
            self.publish(tick.output);
            return Some(ScriptFlow::Blocked(failure));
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
                        return Some(ScriptFlow::Continue);
                    }
                    Err(ActionError::Held | ActionError::Busy | ActionError::BudgetExhausted) => {
                        self.pending = Some((id, request));
                        self.publish(tick.output);
                        return Some(ScriptFlow::Continue);
                    }
                    Err(_) => self.outcome = Some(Outcome::failed(id)),
                }
            } else {
                self.outcome = Some(Outcome::failed(id));
            }
        }
        None
    }

    /// Whether this frame is in play: eligible, in game on the scene the clue
    /// arm reads, and with hitpoints left.
    fn frame_active(tick: &NativeTick<'_>) -> bool {
        tick.cx.eligible()
            && tick
                .frame()
                .snapshot()
                .is_some_and(|snapshot| snapshot.ingame() && snapshot.scene_state() == 2)
            && !hitpoints_zero(tick.frame().snapshot().map(|snapshot| snapshot.stats()))
    }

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

    /// A finished fight: its prayers are either cleared or owed a hygiene pass,
    /// and its outcome is kept for the run's answer.
    fn settle_combat(&mut self, result: Result<crate::combat::CombatReport, ActionError>) {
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
    }

    /// A finished prayer sweep: a timed-out sweep owes a hygiene pass and blocks,
    /// and a fight that was pre-empted or stale is simply dropped.
    fn settle_clear_prayers(
        &mut self,
        result: Result<crate::combat::PrayerSweepReport, ActionError>,
    ) {
        match result {
            Ok(report) => {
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
            }
            Err(
                ActionError::Busy
                | ActionError::Held
                | ActionError::Stale
                | ActionError::Cancelled
                | ActionError::BudgetExhausted,
            ) => {
                self.fight = None;
            }
            Err(error) => {
                self.fight = None;
                self.blocked = Some(hygiene_failure(error));
            }
        }
    }

    fn poll_fight(&mut self, tick: &mut NativeTick<'_>) -> Poll<()> {
        if let Some(Fight::Combat(handle)) = self.fight.as_ref() {
            self.hygiene_owned = handle.prayer_cleanup();
        }
        match self.fight.as_ref() {
            Some(Fight::Combat(handle)) => match tick.actions.poll(handle, &mut tick.cx) {
                Poll::Pending => Poll::Pending,
                Poll::Ready(result) => {
                    self.settle_combat(result);
                    Poll::Ready(())
                }
            },
            Some(Fight::ClearPrayers(handle)) => match tick.actions.poll(handle, &mut tick.cx) {
                Poll::Pending => Poll::Pending,
                Poll::Ready(result) => {
                    self.settle_clear_prayers(result);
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
            match self.answer_turn(tick, sink, &answer) {
                Turn::Resume => resume = true,
                Turn::Continue => {}
                Turn::Stop => return,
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
                let status = Self::fight_status(tables, d.npc_type());
                self.set_fight_status(status);
            }
            Err(ActionError::Held | ActionError::Busy | ActionError::BudgetExhausted) => {
                self.pending = Some((d.id(), Arc::new(d.request())));
            }
            Err(_) => self.outcome = Some(Outcome::failed(d.id())),
        }
    }

    /// The status line a fight shows, named by the guardian's display name.
    fn fight_status(tables: &CombatTables, npc_type: i32) -> Arc<str> {
        let name = tables
            .npc(npc_type)
            .and_then(|row| row.display.as_deref())
            .unwrap_or("guardian");
        Arc::<str>::from(format!("Fighting {name}"))
    }

    fn set_fight_status(&mut self, status: Arc<str>) {
        if self.status.as_deref() != Some(status.as_ref()) {
            self.status = Some(status);
            self.dirty = true;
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
