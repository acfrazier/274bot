//! The access phases of a bank session: the stand or teller, the bank object,
//! the item table, and the close.

use super::{emit_or_wait, open_generation, BankMachine, Phase, PhaseStep};
use crate::bank::npc;
use crate::bank::ops::{self, CloseBaseline};
use crate::interact::InteractReq;
use crate::native::{ActionContext, ActionError};
use crate::native_bank::deadline::BankDeadline;
use crate::native_bank::request::BankAction;
use crate::native_bank::stand::{AccessKind, BankStandAccess};
use api::named_banks::BankOperation;
use api::snapshot::{LocView, WorldTile};
use std::sync::Arc;
use std::task::Poll;

/// The bank object's radius around its declared access stand.
const BANK_OBJECT_RADIUS: i32 = 4;

/// Which dialogue opened the session: a teller's, or a bank object's chat.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AccessDialogue {
    Teller,
    Object,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ObjectDialogue {
    NotSent,
    Awaiting,
    /// A finished dialogue cannot restart while its modal remains open.
    Finished,
}

/// A catalog object probe's target: the operation, the live row's id and
/// tile, and whether it is the opener clicked before the bank's own object.
type ObjectProbe = (BankOperation, i32, WorldTile, bool);

/// Resolve a catalog object's live row around its declared access stand.
fn catalog_object_loc<'a>(
    cx: &'a ActionContext<'_>,
    stand_tile: WorldTile,
    operation: BankOperation,
) -> Option<&'a LocView> {
    ops::booth_catalog(
        cx.snapshot().locs()?.value,
        stand_tile,
        BANK_OBJECT_RADIUS,
        operation.name,
        operation.op,
    )
}

fn catalog_object_at<'a>(
    cx: &'a ActionContext<'_>,
    id: i32,
    tile: WorldTile,
    operation: BankOperation,
) -> Option<&'a LocView> {
    ops::booth_exact(
        cx.snapshot().locs()?.value,
        tile,
        id,
        operation.name,
        operation.op,
    )
}

/// The stand a transfer verb can re-open its session from: an open request's
/// own access, else the access its caller recorded.
pub(super) fn stand_access(machine: &BankMachine) -> Option<&Arc<BankStandAccess>> {
    match &machine.request.action {
        BankAction::OpenStand { access } => Some(access),
        _ => machine.request.access.as_ref(),
    }
}

/// An open request that adopted an already-open modal and has sent no stand
/// access of its own (every access it emits sets `opened_from`, except the
/// opener's click on a chest lid, which is its own access and is waiting for
/// the lid to open). That modal belongs to an earlier session or to another
/// request, so its missing table says nothing about this request's access,
/// and waiting on it again cannot recover: a soft reconnect (login response
/// 15) keeps the client's modal fields but drops the item table
/// (`client.rs:3735-3758`, `reset_packet_observations`).
pub(super) fn adopted_open_without_access(machine: &BankMachine) -> bool {
    matches!(machine.request.action, BankAction::OpenStand { .. })
        && machine.opened_from.is_none()
        && !matches!(
            machine.phase,
            Phase::AwaitOpen {
                first_target: Some(_)
            }
        )
}

/// Whether the stand is a bank object (or an opener) rather than a booth.
fn object_access(stand: Option<&BankStandAccess>) -> bool {
    let Some(access) = stand else {
        return false;
    };
    access.kind == AccessKind::Booth
        && access
            .bank
            .definition
            .and_then(|definition| definition.open_first.or(definition.object))
            .is_some()
}

/// Whether the bank object's chat modal is up.
fn chat_open(cx: &ActionContext<'_>) -> bool {
    cx.snapshot()
        .chat_modal()
        .is_some_and(|chat| chat.value.root != -1 || chat.value.continue_component_id >= 0)
}

/// The catalog object probe for one stand operation, when its live row exists.
fn probe(
    cx: &ActionContext<'_>,
    stand_tile: WorldTile,
    operation: BankOperation,
    opening_first: bool,
) -> Option<ObjectProbe> {
    catalog_object_loc(cx, stand_tile, operation)
        .map(|candidate| (operation, candidate.id, candidate.tile, opening_first))
}

/// The opener's probe while the stand is still shut at its first stage.
fn opener_probe(
    cx: &ActionContext<'_>,
    access: &BankStandAccess,
    open_stage: u8,
) -> Option<ObjectProbe> {
    if open_stage != 0 {
        return None;
    }
    let operation = access
        .bank
        .definition
        .and_then(|definition| definition.open_first)?;
    probe(cx, access.stand_tile, operation, true)
}

/// The stand's object probe: the bank's own object first, else its opener.
fn object_target(
    cx: &ActionContext<'_>,
    access: &BankStandAccess,
    open_stage: u8,
) -> Option<ObjectProbe> {
    let object = access
        .bank
        .definition
        .and_then(|definition| definition.object);
    object
        .and_then(|operation| probe(cx, access.stand_tile, operation, false))
        .or_else(|| opener_probe(cx, access, open_stage))
}

/// Clicks the stand's object probe. `Ok` carries the opener's target when
/// the opener was the one clicked.
fn click_object(
    cx: &mut ActionContext<'_>,
    access: &BankStandAccess,
    open_stage: u8,
) -> Result<Option<(i32, WorldTile)>, PhaseStep> {
    // Another player can leave the final bank target open. Probe it before
    // the opener, as ObjectOpen does.
    let Some((operation, candidate_id, candidate_tile, opening_first)) =
        object_target(cx, access, open_stage)
    else {
        return Err(PhaseStep::Pending);
    };
    // A player-radius area and strict reachability keep the old
    // `reachable_only` object probe.
    let Some(loc) = crate::quester::families::reach::choose_loc(
        cx,
        Some(candidate_id),
        None,
        Some(operation.op),
        crate::quester::families::reach::Area::new(None, BANK_OBJECT_RADIUS),
        Some(candidate_tile),
        &crate::quester::families::reach::Avoid::default(),
    )
    .reachable() else {
        return Err(PhaseStep::Pending);
    };
    let first_target = opening_first.then_some((loc.id, loc.tile));
    emit_or_wait(
        cx,
        InteractReq::Loc {
            x: loc.tile.x,
            z: loc.tile.z,
            level: loc.tile.level,
            action: operation.op.to_owned(),
            id: Some(loc.id),
        },
    )?;
    Ok(first_target)
}

/// Clicks the stand itself, once its live row and operation are known.
fn click_stand(cx: &mut ActionContext<'_>, access: &BankStandAccess) -> Result<(), PhaseStep> {
    let Some(locs) = cx.snapshot().locs() else {
        return Err(PhaseStep::Pending);
    };
    let Some(loc) = ops::booth_at(locs.value, access.stand_tile, access.name.as_deref()) else {
        return Err(PhaseStep::Pending);
    };
    let stand_op = if access.stand_op > 0 {
        Some(access.stand_op)
    } else {
        ops::op_slot(loc, "Use-quickly", ops::LabelMatch::Folded)
    };
    let Some(stand_op) = stand_op else {
        return Err(PhaseStep::Pending);
    };
    emit_or_wait(
        cx,
        InteractReq::OpenStand {
            x: loc.tile.x,
            z: loc.tile.z,
            level: loc.tile.level,
            kind: access.kind.as_str().to_owned(),
            name: loc.name.as_deref().map(str::to_owned),
            stand_op: Some(stand_op),
            choose: access.choose.as_deref().map(str::to_owned),
        },
    )
}

/// Whether the opener's first target has closed, which moves the stand on
/// to its own object. Pending until the live rows post.
fn opener_closed(
    cx: &ActionContext<'_>,
    stand: Option<&BankStandAccess>,
    open_stage: u8,
    first_target: Option<(i32, WorldTile)>,
) -> bool {
    let open_first = stand
        .and_then(|access| access.bank.definition)
        .and_then(|definition| definition.open_first);
    let (Some(open_first), Some((id, tile)), 0) = (open_first, first_target, open_stage) else {
        return false;
    };
    cx.snapshot().locs().is_some() && catalog_object_at(cx, id, tile, open_first).is_none()
}

/// The dialogue's intent: a teller's declared NPC, or the bank object's
/// empty intent that its chat answers.
fn dialogue_intent(
    dialogue: AccessDialogue,
    access: &BankStandAccess,
) -> Result<npc::Intent<'_>, ActionError> {
    match dialogue {
        AccessDialogue::Teller => npc_intent(access),
        AccessDialogue::Object => Ok(npc::Intent {
            name: "",
            op: npc::NpcOp::Index(-1),
            choose: "",
        }),
    }
}

/// Resumes the session's open after a dialogue left the bank open: the object
/// dialogue (if that was it) is finished and the open waits for the table.
fn await_open_from_dialogue(
    machine: &mut BankMachine,
    dialogue: AccessDialogue,
    first_target: Option<(i32, WorldTile)>,
) -> PhaseStep {
    if dialogue == AccessDialogue::Object {
        machine.object_dialogue = ObjectDialogue::Finished;
    }
    machine.phase = Phase::AwaitOpen { first_target };
    PhaseStep::Continue
}

impl BankMachine {
    pub(super) fn poll_open(&mut self, cx: &mut ActionContext<'_>) -> PhaseStep {
        if matches!(self.request.action, BankAction::Close) {
            return self.poll_close_begin(cx);
        }
        let stand = stand_access(self).cloned();
        let is_open_stand = matches!(self.request.action, BankAction::OpenStand { .. });
        let teller = stand
            .as_ref()
            .is_some_and(|access| access.kind == AccessKind::Teller);
        // A transfer verb re-opening through a teller goes to the dialogue only
        // while the table is down.
        if teller && (is_open_stand || cx.snapshot().bank().is_none()) {
            // The teller attempt counts only once its core sends a request
            // (`NpcAccess` phase below), not when it starts.
            self.opened_from = None;
            self.deadline = None;
            self.phase = Phase::NpcAccess {
                core: npc::NpcAccess::new(),
                dialogue: AccessDialogue::Teller,
                first_target: None,
            };
            return PhaseStep::Continue;
        }
        if cx.snapshot().bank().is_some() {
            self.reopen_pending = false;
            self.enter_act_phase(cx);
            return PhaseStep::Continue;
        }
        if self.deadline_reached(cx.evidence().tick) {
            return PhaseStep::Ready(Err(ActionError::Failed(Arc::from("bank did not open"))));
        }
        if let Some(access) = stand.as_ref() {
            return self.poll_open_stand_access(cx, access);
        }
        self.poll_open_default_booth(cx)
    }

    fn poll_close_begin(&mut self, cx: &mut ActionContext<'_>) -> PhaseStep {
        let Some(session) = cx.snapshot().bank_session().map(|s| s.value) else {
            return PhaseStep::Ready(Ok(self.receipt(true)));
        };
        if ops::close_begin(session.open).is_some() {
            return PhaseStep::Ready(Ok(self.receipt(true)));
        }
        let started_tick = cx.evidence().tick;
        let run = cx.evidence().run;
        if let Err(step) = emit_or_wait(cx, InteractReq::Close) {
            return step;
        }
        self.deadline = Some(BankDeadline::after(
            started_tick,
            ops::TRANSFER_OBSERVED_TICK_LIMIT,
        ));
        self.phase = Phase::AwaitClose {
            baseline: CloseBaseline {
                generation: session.generation,
                side: session.side,
            },
            run,
        };
        PhaseStep::Pending
    }

    fn poll_open_stand_access(
        &mut self,
        cx: &mut ActionContext<'_>,
        access: &BankStandAccess,
    ) -> PhaseStep {
        let definition = access.bank.definition;
        let has_object = definition.is_some_and(|definition| {
            definition.object.is_some() || definition.open_first.is_some()
        });
        let first_target = if has_object {
            let first_target = match click_object(cx, access, self.open_stage) {
                Ok(first_target) => first_target,
                Err(step) => return step,
            };
            self.object_dialogue = ObjectDialogue::Awaiting;
            first_target
        } else {
            match click_stand(cx, access) {
                Ok(()) => None,
                Err(step) => return step,
            }
        };
        // The opener's click (a chest lid) does not open the bank.
        self.opened_from = first_target.is_none().then(|| open_generation(cx));
        self.reopen_pending = false;
        self.phase = Phase::AwaitOpen { first_target };
        PhaseStep::Pending
    }

    fn poll_open_default_booth(&mut self, cx: &mut ActionContext<'_>) -> PhaseStep {
        let Some(bank) = self.request.bank else {
            return PhaseStep::Ready(Err(ActionError::Unavailable(Arc::from(
                "bank open requires a selected stand",
            ))));
        };
        let Some(locs) = cx.snapshot().locs() else {
            return PhaseStep::Pending;
        };
        let wanted = bank.definition.and_then(|definition| definition.object);
        let Some(booth) = ops::booth_nearest_action(
            locs.value,
            bank.tile.level,
            wanted.map_or("Use-quickly", |wanted| wanted.op),
        ) else {
            return PhaseStep::Pending;
        };
        let action = wanted.map(|row| row.op.to_string());
        let name = wanted.map(|row| row.name.to_string());
        if let Err(step) = emit_or_wait(
            cx,
            InteractReq::OpenBooth {
                x: booth.tile.x,
                z: booth.tile.z,
                level: booth.tile.level,
                id: booth.id,
                name,
                action,
            },
        ) {
            return step;
        }
        self.opened_from = Some(open_generation(cx));
        self.reopen_pending = false;
        self.phase = Phase::AwaitOpen { first_target: None };
        PhaseStep::Pending
    }

    pub(super) fn poll_npc_access(
        &mut self,
        cx: &mut ActionContext<'_>,
        mut core: npc::NpcAccess,
        dialogue: AccessDialogue,
        first_target: Option<(i32, WorldTile)>,
    ) -> PhaseStep {
        let Some(access) = stand_access(self).cloned() else {
            unreachable!("bank dialogue needs a stand access");
        };
        let intent = match dialogue_intent(dialogue, &access) {
            Ok(intent) => intent,
            Err(error) => return PhaseStep::Ready(Err(error)),
        };
        let deadline = self.deadline;
        let mut npc_cx = NativeNpcContext {
            cx,
            deadline: &mut self.deadline,
            sent: false,
        };
        let polled = crate::native::defer_budget(core.step(intent, &mut npc_cx));
        // A request that the teller core actually emitted is this machine's
        // open attempt. A wait without a banker or a budget denial sends
        // nothing and records nothing. An object's dialogue follows a click
        // that already recorded (or, for a chest lid, must not record) the
        // attempt.
        if npc_cx.sent && dialogue == AccessDialogue::Teller && self.opened_from.is_none() {
            self.opened_from = Some(open_generation(cx));
        }
        let step = match polled {
            Poll::Pending => {
                self.deadline = deadline;
                return PhaseStep::Pending;
            }
            Poll::Ready(Ok(step)) => step,
            Poll::Ready(Err(error)) => return PhaseStep::Ready(Err(error)),
        };
        self.npc_outcome(cx, core, dialogue, first_target, step)
    }

    /// Settles one dialogue step: keep waiting, leave the open to the table,
    /// or fail the session with the dialogue's own message.
    fn npc_outcome(
        &mut self,
        cx: &mut ActionContext<'_>,
        core: npc::NpcAccess,
        dialogue: AccessDialogue,
        first_target: Option<(i32, WorldTile)>,
        step: npc::Step,
    ) -> PhaseStep {
        let session_open = cx
            .snapshot()
            .bank_session()
            .is_some_and(|session| session.value.open);
        match step {
            npc::Step::Wait => {
                self.phase = Phase::NpcAccess {
                    core,
                    dialogue,
                    first_target,
                };
                PhaseStep::Pending
            }
            npc::Step::Note(npc::Note::NoBanker | npc::Note::NoDialogue | npc::Note::NotOpened) => {
                self.phase = Phase::NpcAccess {
                    core,
                    dialogue,
                    first_target,
                };
                PhaseStep::Continue
            }
            npc::Step::Note(npc::Note::Unloaded) if session_open => {
                await_open_from_dialogue(self, dialogue, first_target)
            }
            npc::Step::Done(false) if session_open => {
                await_open_from_dialogue(self, dialogue, first_target)
            }
            npc::Step::Note(npc::Note::Unloaded) => {
                let message = match dialogue {
                    AccessDialogue::Teller => "bank teller opened without a loaded item list",
                    AccessDialogue::Object => "bank object opened without a loaded item list",
                };
                PhaseStep::Ready(Err(ActionError::Unavailable(Arc::from(message))))
            }
            npc::Step::Done(false) if dialogue == AccessDialogue::Object => {
                self.deadline = Some(BankDeadline::after(
                    cx.evidence().tick,
                    ops::TRANSFER_OBSERVED_TICK_LIMIT,
                ));
                self.object_dialogue = ObjectDialogue::Finished;
                self.phase = Phase::AwaitOpen { first_target };
                PhaseStep::Continue
            }
            npc::Step::Done(false) => PhaseStep::Ready(Err(ActionError::Unavailable(Arc::from(
                "bank teller did not open the bank",
            )))),
            npc::Step::Done(true) => self.npc_settled(cx, dialogue, first_target),
        }
    }

    /// The dialogue finished with its access done: the session is open and
    /// its table is the next thing to wait for.
    fn npc_settled(
        &mut self,
        cx: &mut ActionContext<'_>,
        dialogue: AccessDialogue,
        first_target: Option<(i32, WorldTile)>,
    ) -> PhaseStep {
        let snapshot = cx.snapshot();
        let Some(session) = snapshot.bank_session().filter(|s| s.value.open) else {
            let message = match dialogue {
                AccessDialogue::Teller => "bank teller did not establish an open session",
                AccessDialogue::Object => "bank object did not establish an open session",
            };
            return PhaseStep::Ready(Err(ActionError::Unavailable(Arc::from(message))));
        };
        if snapshot.bank().is_none() {
            self.phase = Phase::AwaitOpen { first_target };
            return PhaseStep::Continue;
        }
        self.session = session.value.generation;
        self.deadline = None;
        self.phase = Phase::Act;
        PhaseStep::Continue
    }

    pub(super) fn poll_await_open(
        &mut self,
        cx: &mut ActionContext<'_>,
        first_target: Option<(i32, WorldTile)>,
    ) -> PhaseStep {
        if cx.snapshot().bank().is_some() {
            self.enter_act_phase(cx);
            return PhaseStep::Continue;
        }
        if self.deadline_reached(cx.evidence().tick) {
            return self.session_lost(cx, "bank item table unavailable");
        }
        let stand = stand_access(self).cloned();
        if self.object_dialogue == ObjectDialogue::Awaiting
            && object_access(stand.as_deref())
            && chat_open(cx)
        {
            self.deadline = None;
            self.phase = Phase::NpcAccess {
                core: npc::NpcAccess::new(),
                dialogue: AccessDialogue::Object,
                first_target,
            };
            return PhaseStep::Continue;
        }
        if !opener_closed(cx, stand.as_deref(), self.open_stage, first_target) {
            return PhaseStep::Pending;
        }
        self.open_stage = 1;
        self.phase = Phase::Open;
        PhaseStep::Continue
    }

    pub(super) fn poll_await_table(
        &mut self,
        cx: &mut ActionContext<'_>,
        bank_open: bool,
    ) -> PhaseStep {
        if cx.snapshot().bank().is_some() {
            self.enter_act_phase(cx);
            return PhaseStep::Continue;
        }
        // The table and the open arrive in one server flush, the table first
        // (`bank.rs2:21-23`, `World.ts:1116-1123`): an open whose session is
        // gone again is a closed bank, not a slow table. After this request's
        // own stand click the close is the engine's close-then-open on that
        // click (`OpLocHandler.ts:53`, `Player.ts:760-814`), so the open wait
        // resumes on its bound; a transfer that sent no click lost its session
        // and re-opens.
        if !bank_open {
            if self.opened_from.is_some() {
                self.phase = Phase::AwaitOpen { first_target: None };
                return PhaseStep::Pending;
            }
            // No access of this request is behind the gone modal (a transfer,
            // or an open that adopted a modal left by an earlier session):
            // access the stand now.
            return self.session_lost(cx, "bank closed before the item table loaded");
        }
        if self.deadline_reached(cx.evidence().tick) {
            // A banker's dialogue is not driven while a bank modal is up
            // (`bank/npc.rs:122`), so a teller open that adopted a modal cannot
            // access its stand again until the modal is gone: it stays terminal
            // for its caller.
            let teller = stand_access(self).is_some_and(|access| access.kind == AccessKind::Teller);
            if teller && adopted_open_without_access(self) {
                return PhaseStep::Ready(Err(ActionError::Failed(Arc::from(
                    "bank item table unavailable",
                ))));
            }
            return self.session_lost(cx, "bank item table unavailable");
        }
        PhaseStep::Pending
    }

    pub(super) fn poll_await_note_mode(
        &mut self,
        cx: &mut ActionContext<'_>,
        request_id: u64,
        evidence: api::quest_progress::EvidenceStamp,
    ) -> PhaseStep {
        let current_evidence = cx.evidence();
        let timed_out = ops::observed_wait_expired(
            evidence.tick,
            current_evidence.tick,
            ops::TRANSFER_OBSERVED_TICK_LIMIT,
        );
        if current_evidence.run != evidence.run || current_evidence.sequence <= evidence.sequence {
            return if timed_out {
                PhaseStep::Ready(Err(ActionError::Failed(Arc::from(
                    "bank item mode dispatch did not settle",
                ))))
            } else {
                PhaseStep::Pending
            };
        }
        let Some(receipt) = cx.interaction_receipt(request_id) else {
            return if timed_out {
                PhaseStep::Ready(Err(ActionError::Failed(Arc::from(
                    "bank item mode dispatch did not settle",
                ))))
            } else {
                PhaseStep::Pending
            };
        };
        if !receipt.accepted
            || receipt.evidence.run != evidence.run
            || receipt.evidence.sequence < evidence.sequence
        {
            return PhaseStep::Ready(Err(ActionError::Failed(Arc::from(
                "bank item mode could not be set to unnoted",
            ))));
        }
        if !self.same_session(cx) {
            return self.session_lost(cx, "bank closed before item mode settled");
        }
        self.item_mode_ensured = true;
        cx.note_bank_item_mode(self.session);
        self.deadline = None;
        self.phase = Phase::Act;
        PhaseStep::Continue
    }

    pub(super) fn poll_await_close(
        &mut self,
        cx: &mut ActionContext<'_>,
        baseline: CloseBaseline,
        run: api::selected::RunKey,
    ) -> PhaseStep {
        let session = cx.snapshot().bank_session().map(|s| s.value);
        // Logged out: no session to read; the replaced login settles it
        // whatever the other facts say.
        let same_login = session.is_some() && cx.evidence().run == run;
        match ops::close_progress(
            session.is_some_and(|s| s.open),
            session.map_or(-1, |s| s.side),
            session.map_or(baseline.generation, |s| s.generation),
            baseline,
            same_login,
            self.deadline_reached(cx.evidence().tick),
        ) {
            ops::CloseScan::Complete | ops::CloseScan::AlreadyShut => {
                PhaseStep::Ready(Ok(self.receipt(true)))
            }
            ops::CloseScan::Waiting | ops::CloseScan::SideHeld => PhaseStep::Pending,
            ops::CloseScan::SessionReplaced => PhaseStep::Ready(Err(ActionError::Failed(
                Arc::from("bank session replaced before the close settled"),
            ))),
            ops::CloseScan::TimedOut => {
                PhaseStep::Ready(Err(ActionError::Failed(Arc::from("bank did not close"))))
            }
        }
    }
}

struct NativeNpcContext<'a, 'frame> {
    cx: &'a mut ActionContext<'frame>,
    deadline: &'a mut Option<BankDeadline>,
    /// The core emitted a request in this step.
    sent: bool,
}

impl npc::Context for NativeNpcContext<'_, '_> {
    type Error = ActionError;

    fn bank_open(&self) -> bool {
        self.cx
            .snapshot()
            .bank_session()
            .is_some_and(|session| session.value.open)
    }

    fn bank_loaded(&self) -> bool {
        self.cx.snapshot().bank().is_some()
    }

    fn chat(&self) -> npc::Chat {
        let snapshot = self.cx.snapshot();
        let tick = self.cx.evidence().tick;
        match snapshot.chat_modal() {
            Some(chat) => npc::Chat {
                tick,
                modal: chat.value.root,
                can_continue: chat.value.continue_component_id >= 0,
            },
            None => npc::Chat {
                tick,
                modal: -1,
                can_continue: false,
            },
        }
    }

    fn banker(&self, name: &str, op: npc::NpcOp<'_>) -> Option<npc::Banker> {
        let snapshot = self.cx.snapshot();
        let here = snapshot.local_player()?.value.player.network;
        let npcs = snapshot.npcs()?;
        let (banker, action) = npc::banker_scan(npcs.value, here, name, op)?;
        Some(npc::Banker {
            name: banker.name.as_ref()?.clone(),
            action: action.to_owned(),
            index: i32::try_from(banker.index).ok()?,
        })
    }

    fn choice(&self, choose: &str) -> Option<i32> {
        self.cx
            .snapshot()
            .chat_options()?
            .value
            .iter()
            .position(|option| npc::option_matches(&option.text, choose))
            .and_then(|index| i32::try_from(index + 1).ok())
    }

    fn arm(&mut self, millis: u64) {
        let ticks = ops::observed_ticks_for_millis(millis);
        *self.deadline = Some(BankDeadline::after(self.cx.evidence().tick, ticks));
    }

    fn expired(&mut self) -> bool {
        (*self.deadline).is_some_and(|deadline| deadline.reached(self.cx.evidence().tick))
    }

    fn emit(&mut self, request: InteractReq) -> Result<(), Self::Error> {
        self.cx.emit(request)?;
        self.sent = true;
        Ok(())
    }
}

fn npc_intent(access: &BankStandAccess) -> Result<npc::Intent<'_>, ActionError> {
    let declared = access.bank.definition.and_then(|definition| definition.npc);
    let name: &str = match declared {
        Some(npc) => npc.name,
        None => access.name.as_deref().unwrap_or(""),
    };
    if name.trim().is_empty() {
        return Err(ActionError::Unavailable(Arc::from(
            "bank teller has no declared or packed NPC name",
        )));
    }
    let op = match declared {
        Some(npc) if !npc.op.trim().is_empty() => npc::NpcOp::Name(npc.op),
        Some(_) => {
            return Err(ActionError::Unavailable(Arc::from(
                "bank teller has no declared NPC operation",
            )));
        }
        None if access.stand_op > 0 => npc::NpcOp::Index(access.stand_op),
        None => {
            return Err(ActionError::Unavailable(Arc::from(
                "bank teller has no packed NPC action index",
            )));
        }
    };
    let choose: &str = match access
        .bank
        .definition
        .and_then(|definition| definition.choose)
    {
        Some(choose) => choose,
        None => access.choose.as_deref().unwrap_or(""),
    };
    Ok(npc::Intent { name, op, choose })
}
