//! The `talk` step: open an NPC dialogue after an optional approach, or continue an open one.

use super::approach::{begin_approach_walk, settle_approach_walk, ApproachRecovery};
use super::common::{anchor_tile, completed_step, offered, resolve_npc, yielded, AnchorArg};
use super::dialogue;
use super::dialogue_plan::{compile_dialogue_options, DialogueOptionsDocument, LineRuleDocument};
use super::reach;
use crate::combat::{Combat, CombatEnd, CombatRequest, RaisedPrayers, Target};
use crate::dialogue_outcome::DialogueOutcome;
use crate::native::{ActionError, ActionHandle, NativeActions, PvpGlobals};
use crate::quester::compile::{
    CompileContext, CompileError, StepContext, StepOutcome, StepPlan, StepRun,
};
use crate::quester::prereq::walk::PrereqWalk;
use api::WorldTile;
use serde::Deserialize;
use std::sync::Arc;
use std::task::Poll;

/// Maximum unexpected attackers a single `talk` run will clear before surfacing
/// `CombatInterrupted` to the step retry budget.
const MAX_ATTACKER_CLEARS: u8 = 3;
/// Bounded combat-tick budget for clearing one unexpected hostile NPC.
const CLEAR_ATTACKER_BUDGET_TICKS: u16 = 200;
/// Game ticks a talk waits for the health-bar window of a finished or stale fight to drop before
/// it opens or reopens the dialogue. The client keeps the window up for 300 cycles (6 s)
/// after the last hit (`api::snapshot::AttackMarks::fight_going`), and
/// `DialogueOutcome::combat_interrupted` reads it with the slot's own combat target as attacker
/// evidence, so a page change inside the window reads as a new fight. Revision 289 keeps the
/// window up for 300 client cycles (`actor_289.rs:651`) and revision 274 for 400
/// (`client.rs:10590`), at 50 cycles a second: 6 s to 8 s, 20 to 27 ticks at 300 ms a tick.
/// The wait ends as soon as the window drops, so a long bound costs no latency.
const COMBAT_SETTLE_TICKS: u32 = 28;
/// Settle waits one talk run arms before it surfaces `CombatInterrupted`.
const MAX_COMBAT_SETTLES: u8 = 3;

/// Selected NPC dialogue or continuation-only step using shared answer rules.
#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(crate) struct TalkArgs {
    /// Selected NPC config to talk to. Omit this field for continuation-only steps.
    #[serde(default)]
    pub(super) npc: Option<String>,
    /// Continue an existing dialogue without a Talk-to action or approach.
    #[serde(default)]
    pub(super) continue_only: bool,
    /// Optional authored approach anchor and source citation; it guides the player, not NPC
    /// selection.
    #[serde(default)]
    pub(super) anchor: Option<AnchorArg>,
    /// Maximum NPC interaction distance; 0 or omitted means 1 tile.
    #[serde(default)]
    pub(super) leash: u16,
    /// Text fragments to prefer, checked in the given order.
    #[serde(default)]
    pub(super) prefer: Vec<String>,
    /// Optional 1-based dialogue option index.
    #[serde(default)]
    pub(super) choose: Option<i32>,
    /// Page text rules, checked before the general answer preferences.
    #[serde(default)]
    pub(super) line_rules: Vec<LineRuleDocument>,
    /// Refuse missing or ambiguous answer text instead of choosing a fallback.
    /// Adopted pages always require authored answers, even when this is false.
    #[serde(default)]
    pub(super) strict: bool,
    /// Skip a `prefer` entry that already answered a page in this conversation; with this on,
    /// `prefer` holds at most 32 entries.
    #[serde(default)]
    pub(super) answer_once: bool,
    /// Quiet ticks after the chat closes before the conversation counts as over (default 1).
    #[serde(default)]
    pub(super) gap_ticks: Option<u16>,
    /// Exact NPC config which may take over this dialogue through reciprocal combat.
    #[serde(default)]
    pub(super) expect_combat: Option<ExpectedCombatArgs>,
}

/// Selected NPC identity required for an observed dialogue-to-combat handoff.
#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct ExpectedCombatArgs {
    /// Selected NPC config, resolved to one exact NPC type during compilation.
    pub(super) npc: String,
}

/// A dialogue deliberately ceded control to its authored combat opponent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TalkReceipt {
    HandedToCombat { npc_type: i32 },
}

impl crate::quester::compile::FamilyReceipt for TalkReceipt {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

pub(crate) fn compile_talk(
    arg: TalkArgs,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn StepPlan>, CompileError> {
    if arg.continue_only == arg.npc.is_some() {
        return Err(CompileError::code("invalid-talk-target"));
    }
    let tile = anchor_tile(arg.anchor.as_ref())?;
    let target = talk_target(arg.npc, tile, cx)?;
    let options = compile_dialogue_options(DialogueOptionsDocument {
        prefer: arg.prefer,
        choose: arg.choose,
        line_rules: arg.line_rules,
        strict: arg.strict || arg.continue_only,
        answer_once: arg.answer_once,
        gap_ticks: arg.gap_ticks,
    })?;
    let expect_combat = arg
        .expect_combat
        .as_ref()
        .map(|expected| resolve_npc(cx, &expected.npc))
        .transpose()?;
    Ok(Arc::new(TalkPlan {
        target,
        tile,
        leash: arg.leash.max(1),
        options,
        expect_combat,
    }))
}

/// The dialogue target of a talk: the selected NPC, or the continuation of an open page.
fn talk_target(
    npc: Option<String>,
    tile: Option<WorldTile>,
    cx: &CompileContext<'_>,
) -> Result<dialogue::DialogueTarget, CompileError> {
    let Some(npc) = npc else {
        if tile.is_some() {
            return Err(CompileError::code("invalid-talk-target"));
        }
        return Ok(dialogue::DialogueTarget::Continuation);
    };
    let row = cx
        .selected
        .npc_by_config(&npc)
        .ok_or_else(|| CompileError::code("unresolved-npc").with_detail(npc.as_str()))?;
    let id = row.id;
    let observed_menu = cx.selected.revision() == 377 && row.display.is_none();
    if !observed_menu || !row.ops.is_empty() {
        offered(&row.ops, "Talk-to")?;
    }
    let display = match row.display.as_deref() {
        Some(display) => display,
        None if observed_menu => npc.as_str(),
        None => return Err(CompileError::code("unresolved-npc").with_detail(npc.as_str())),
    };
    Ok(dialogue::DialogueTarget::Npc {
        id,
        name: Arc::from(display),
    })
}

pub(super) struct TalkPlan {
    pub(super) target: dialogue::DialogueTarget,
    pub(super) tile: Option<WorldTile>,
    pub(super) leash: u16,
    pub(super) options: dialogue::DialogueOptions,
    pub(super) expect_combat: Option<i32>,
}

impl TalkPlan {
    /// `open_page`: the step's retry found its dialogue page still open; the
    /// run continues that page from the current tile without the anchor walk.
    pub(super) fn run(&self, open_page: bool) -> Result<Box<dyn StepRun>, ActionError> {
        Ok(Box::new(TalkRun {
            target: self.target.clone(),
            tile: self.tile,
            leash: self.leash,
            options: self.options.clone(),
            expect_combat: self.expect_combat,
            walk: None,
            recovery: ApproachRecovery::default(),
            dialogue: None,
            clear_combat: None,
            raised_prayers: RaisedPrayers::empty(),
            attacker_clears: 0,
            pending_clear_attacker: false,
            settle_until: None,
            settle_rounds: 0,
            started: false,
            open_page,
            near_walk: false,
            near_walked: false,
        }))
    }
}

impl StepPlan for TalkPlan {
    fn anchor(&self) -> Option<WorldTile> {
        self.tile
    }

    fn begin(&self, _cx: &mut StepContext<'_, '_>) -> Result<Box<dyn StepRun>, ActionError> {
        self.run(false)
    }

    fn begin_open_page(
        &self,
        cx: &mut StepContext<'_, '_>,
    ) -> Result<Box<dyn StepRun>, ActionError> {
        self.run(dialogue::page_open(&cx.tick.cx))
    }
}

pub(super) struct TalkRun {
    pub(super) target: dialogue::DialogueTarget,
    pub(super) tile: Option<WorldTile>,
    pub(super) leash: u16,
    pub(super) options: dialogue::DialogueOptions,
    pub(super) expect_combat: Option<i32>,
    pub(super) walk: Option<PrereqWalk>,
    pub(super) recovery: ApproachRecovery,
    pub(super) dialogue: Option<ActionHandle<dialogue::Dialogue>>,
    pub(super) clear_combat: Option<Box<ActionHandle<Combat>>>,
    pub(super) raised_prayers: RaisedPrayers,
    pub(super) attacker_clears: u8,
    /// Attacker-clear combat deferred until the next tick after a same-tick budget exhaustion.
    pub(super) pending_clear_attacker: bool,
    /// Tick at which the wait for the health-bar window of a fight ends.
    pub(super) settle_until: Option<u32>,
    pub(super) settle_rounds: u8,
    pub(super) started: bool,
    /// The retry of a step that failed with its dialogue page open: no anchor walk.
    pub(super) open_page: bool,
    /// The anchor walk in flight began inside the leash, to cross a barrier.
    pub(super) near_walk: bool,
    /// A barrier-crossing anchor walk arrived; the dialogue's own approach takes over.
    pub(super) near_walked: bool,
}
const _: [(); 1] = [(); (std::mem::size_of::<TalkRun>() <= 1072) as usize];
impl TalkRun {
    /// The anchor walk in flight, if any: `Some` while it is pending or when it ends the pass.
    fn poll_anchor_walk(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        let handle = self.walk.as_mut()?;
        match handle.poll(cx.tick.actions, &mut cx.tick.cx, cx.tick.state) {
            Poll::Pending => Some(Poll::Pending),
            Poll::Ready(Err(error)) => Some(Poll::Ready(Err(error))),
            Poll::Ready(Ok(receipt)) => {
                self.walk = None;
                match settle_approach_walk(&mut self.recovery, receipt, &cx.tick.cx) {
                    Poll::Pending => Some(Poll::Pending),
                    Poll::Ready(Err(error)) => Some(Poll::Ready(Err(error))),
                    Poll::Ready(Ok(_)) => {
                        self.near_walked |= self.near_walk;
                        None
                    }
                }
            }
        }
    }

    /// The first pass of an unstarted talk: walk to the anchor when the player cannot reach the
    /// NPC from here, otherwise open the dialogue. `None` lets the same poll drive the dialogue.
    /// Chebyshev distance alone does not skip the walk: a player inside the leash but behind a
    /// closed door or fence makes one Reach walk to the anchor tile itself, so the router crosses
    /// the barrier and a solid (seated) anchor is reached from beside it.
    fn start(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        if self.started {
            return None;
        }
        if let Some(tile) = self.tile {
            let here = cx
                .tick
                .cx
                .snapshot()
                .local_player()
                .map(|player| player.value.player.network);
            let near = here.is_some_and(|here| reach::within(here, tile, i32::from(self.leash)));
            let locally_reachable = matches!(&self.target, dialogue::DialogueTarget::Npc { id, .. }
            if dialogue::locally_reachable(
                &cx.tick.cx,
                *id,
                (tile, i32::from(self.leash)),
            ));
            let on_anchor = here == Some(tile);
            if !locally_reachable && !on_anchor && !self.open_page && !(near && self.near_walked) {
                let mut request = reach::walk_request(tile, 1, None, cx.required_after);
                if !near {
                    request.radius = self.leash;
                    request.arrival = nav_planner::contract::ArrivalKind::Area;
                }
                self.near_walk = near;
                let begun = begin_approach_walk(&mut self.recovery, request, cx);
                return Some(match yielded(begun) {
                    Ok(walk) => {
                        self.walk = Some(walk);
                        Poll::Pending
                    }
                    Err(poll) => poll,
                });
            }
        }
        self.recovery.reset();
        let begun = crate::native::defer_budget(cx.tick.actions.begin::<dialogue::Dialogue>(
            dialogue::DialogueArgs {
                target: self.target.clone(),
                options: dialogue::DialogueOptions {
                    local_approach: true,
                    ..self.options.clone()
                },
            },
            &mut cx.tick.cx,
        ));
        let handle = match yielded(begun) {
            Ok(handle) => handle,
            Err(poll) => return Some(poll),
        };
        self.dialogue = Some(handle);
        self.started = true;
        if cx.tick.cx.may_continue_this_tick() {
            None
        } else {
            Some(Poll::Pending)
        }
    }

    /// Arms a wait for the health-bar window of a fight to drop. `false` once this run has used
    /// its rounds, so a fight that never ends still surfaces `CombatInterrupted`.
    fn arm_combat_settle(&mut self, cx: &crate::native::ActionContext<'_>) -> bool {
        if self.settle_rounds >= MAX_COMBAT_SETTLES {
            return false;
        }
        self.settle_rounds += 1;
        let tick = u32::try_from(cx.evidence().tick).unwrap_or(u32::MAX);
        self.settle_until = Some(tick.saturating_add(COMBAT_SETTLE_TICKS));
        true
    }

    /// Holds the dialogue while the health-bar window of an earlier fight is still up, so its page
    /// changes are not read as a new fight. A run that starts inside the window arms one wait of
    /// its own. An unexpected attacker that shows up meanwhile is cleared; the wait ends when the
    /// window drops or after [`COMBAT_SETTLE_TICKS`].
    fn poll_combat_settle(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        if self.walk.is_some() || self.started || self.dialogue.is_some() {
            return None;
        }
        if self.settle_until.is_none()
            && !self.open_page
            && self.settle_rounds == 0
            && in_combat(&cx.tick.cx)
            && self.arm_combat_settle(&cx.tick.cx)
        {
            return Some(Poll::Pending);
        }
        let until = self.settle_until?;
        let tick = u32::try_from(cx.tick.cx.evidence().tick).unwrap_or(u32::MAX);
        if !in_combat(&cx.tick.cx) || tick >= until {
            self.settle_until = None;
            return None;
        }
        if let Some(poll) = self.try_begin_clear_attacker(cx) {
            return Some(poll);
        }
        Some(Poll::Pending)
    }

    /// Mirrors live prayer-cleanup debt before a poll or cancel can drop the combat machine.
    fn capture_prayer_cleanup(&mut self) {
        if let Some(handle) = self.clear_combat.as_deref() {
            self.raised_prayers = handle.prayer_cleanup();
        }
    }

    /// Polls a defensive clear fight against an unexpected NPC that interrupted the dialogue.
    fn poll_clear_combat(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        self.capture_prayer_cleanup();
        let handle = self.clear_combat.as_deref()?;
        match cx.tick.actions.poll(handle, &mut cx.tick.cx) {
            Poll::Pending => Some(Poll::Pending),
            Poll::Ready(Ok(report)) => {
                self.clear_combat = None;
                self.raised_prayers = RaisedPrayers::empty();
                match report.end {
                    CombatEnd::Killed | CombatEnd::TargetGone | CombatEnd::NoTarget => {
                        self.started = false;
                        self.open_page = false;
                        self.arm_combat_settle(&cx.tick.cx);
                        if cx.tick.cx.may_continue_this_tick() {
                            None
                        } else {
                            Some(Poll::Pending)
                        }
                    }
                    CombatEnd::Aborted(_) | CombatEnd::Budget | CombatEnd::Died => {
                        Some(Poll::Ready(Err(ActionError::CombatInterrupted)))
                    }
                }
            }
            Poll::Ready(Err(_)) => {
                self.clear_combat = None;
                Some(Poll::Ready(Err(ActionError::CombatInterrupted)))
            }
        }
    }

    /// Starts a bounded defensive `Combat` run when an unexpected attackable NPC interrupted the
    /// dialogue. Defers to the next tick if the current tick's action budget was already spent by
    /// the dialogue packet that observed the interruption.
    fn try_begin_clear_attacker(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        if self.attacker_clears >= MAX_ATTACKER_CLEARS {
            return None;
        }
        let partner_type = match &self.target {
            dialogue::DialogueTarget::Npc { id, .. } => Some(*id),
            dialogue::DialogueTarget::Continuation => None,
        };
        if !has_attackable_unexpected_attacker(&cx.tick.cx, partner_type) {
            return None;
        }
        let tables = crate::combat::guard::shared_tables_for(cx.tick.cx.revision())?;
        let request = Arc::new(CombatRequest {
            target: Target::Attacker {
                npcs: true,
                players: false,
            },
            allow: crate::combat::Allowances {
                equipment: false,
                ..crate::combat::Allowances::default()
            },
            budget_ticks: CLEAR_ATTACKER_BUDGET_TICKS,
            ..CombatRequest::default()
        });
        let pvp = cx.tick.pvp_globals.unwrap_or_else(PvpGlobals::fail_closed);
        self.dialogue = None;
        self.walk = None;
        match cx
            .tick
            .actions
            .begin::<Combat>((request, tables, pvp), &mut cx.tick.cx)
        {
            Ok(handle) => {
                self.pending_clear_attacker = false;
                self.clear_combat = Some(Box::new(handle));
                self.attacker_clears = self.attacker_clears.saturating_add(1);
                Some(self.poll_clear_combat(cx).unwrap_or(Poll::Pending))
            }
            Err(ActionError::BudgetExhausted | ActionError::Busy | ActionError::Held) => {
                self.pending_clear_attacker = true;
                Some(Poll::Pending)
            }
            Err(_) => None,
        }
    }

    /// The dialogue this run drives, polled once. An expected combat interruption hands control
    /// over only when the authored opponent is the one attacking; an unexpected attackable NPC
    /// is cleared first so retries do not loop into its 4-tick melee cycle.
    fn poll_dialogue(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        let Some(handle) = &self.dialogue else {
            return Poll::Ready(Ok(completed_step(&cx.tick.cx)));
        };
        match cx.tick.actions.poll(handle, &mut cx.tick.cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Ok(DialogueOutcome::Failed)) => {
                Poll::Ready(Err(ActionError::Failed(Arc::from("dialogue failed"))))
            }
            Poll::Ready(Err(error @ ActionError::CombatInterrupted)) => {
                if let Some(npc_type) = self
                    .expect_combat
                    .and_then(|npc_type| expected_combat_target(&cx.tick.cx, npc_type))
                {
                    return Poll::Ready(Ok(StepOutcome {
                        progress: None,
                        evidence: cx.tick.cx.evidence(),
                        receipt: Some(Arc::new(TalkReceipt::HandedToCombat { npc_type })),
                    }));
                }
                if let Some(poll) = self.try_begin_clear_attacker(cx) {
                    return poll;
                }
                if in_combat(&cx.tick.cx) && self.arm_combat_settle(&cx.tick.cx) {
                    self.dialogue = None;
                    self.started = false;
                    self.open_page = false;
                    return Poll::Pending;
                }
                Poll::Ready(Err(error))
            }
            Poll::Ready(Ok(DialogueOutcome::Completed)) => {
                Poll::Ready(Ok(completed_step(&cx.tick.cx)))
            }
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
        }
    }
}

impl StepRun for TalkRun {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        let held = if self.pending_clear_attacker {
            self.pending_clear_attacker = false;
            Some(
                self.try_begin_clear_attacker(cx)
                    .unwrap_or(Poll::Ready(Err(ActionError::CombatInterrupted))),
            )
        } else {
            self.poll_clear_combat(cx)
        };
        if let Some(poll) = held {
            return poll;
        }
        if let Some(poll) = self.poll_anchor_walk(cx) {
            return poll;
        }
        if let Some(poll) = self.poll_combat_settle(cx) {
            return poll;
        }
        if let Some(poll) = self.start(cx) {
            return poll;
        }
        self.poll_dialogue(cx)
    }

    fn cancel(&mut self, _actions: &mut NativeActions) {
        self.capture_prayer_cleanup();
        self.walk = None;
        self.dialogue = None;
        self.clear_combat = None;
    }

    fn prayer_cleanup(&self) -> RaisedPrayers {
        self.clear_combat
            .as_deref()
            .map_or(self.raised_prayers, ActionHandle::prayer_cleanup)
    }
}

/// The authored opponent of an expected combat handoff: an NPC of the expected type that attacks
/// the local player while the player does not target another player. A bystander, or an NPC that
/// only faces the player, is not the opponent; the partner itself can be if it attacks.
pub(super) fn expected_combat_target(
    cx: &crate::native::ActionContext<'_>,
    npc_type: i32,
) -> Option<i32> {
    let snapshot = cx.snapshot();
    let local = snapshot.local_player()?.value;
    let combat = snapshot.in_combat()?.value;
    if !combat.in_combat {
        return None;
    }
    if combat
        .target
        .is_some_and(|target| target.kind != api::snapshot::ActorKind::Npc)
    {
        return None;
    }
    let local_target = api::snapshot::ActorTargetView {
        kind: api::snapshot::ActorKind::Player,
        index: local.player.index,
    };
    snapshot
        .npcs()?
        .value
        .iter()
        .any(|npc| {
            npc.r#type == Some(npc_type as usize)
                && dialogue::npc_actor(npc, local_target, -1).attacks()
        })
        .then_some(npc_type)
}

/// Whether an attackable NPC (not the conversation partner) is actively targeting
/// or attacking the local player. Unattackable hazards (such as invisible ghasts)
/// return `false` so the talk retries without opening a fight.
fn has_attackable_unexpected_attacker(
    cx: &crate::native::ActionContext<'_>,
    partner_type: Option<i32>,
) -> bool {
    let snapshot = cx.snapshot();
    let Some(local) = snapshot.local_player().map(|player| player.value) else {
        return false;
    };
    let local_target = api::snapshot::ActorTargetView {
        kind: api::snapshot::ActorKind::Player,
        index: local.player.index,
    };
    let in_combat = snapshot
        .in_combat()
        .is_some_and(|combat| combat.value.in_combat);
    let Some(npcs) = snapshot.npcs() else {
        return false;
    };
    npcs.value
        .iter()
        .any(|npc| is_unexpected_attacker(npc, partner_type, local_target, in_combat))
}

fn npc_has_attack_op(npc: &api::snapshot::NpcView) -> bool {
    npc.actions
        .iter()
        .flatten()
        .any(|op| op.eq_ignore_ascii_case("Attack"))
}

fn is_unexpected_attacker(
    npc: &api::snapshot::NpcView,
    partner_type: Option<i32>,
    local_target: api::snapshot::ActorTargetView,
    in_combat: bool,
) -> bool {
    if partner_type.is_some_and(|id| npc.r#type == Some(id as usize)) {
        return false;
    }
    npc_has_attack_op(npc)
        && (dialogue::npc_actor(npc, local_target, -1).attacks()
            || (in_combat && npc.target == Some(local_target)))
}

/// Whether the client's health-bar window is up: a fight is going on or ended within 300 cycles.
fn in_combat(cx: &crate::native::ActionContext<'_>) -> bool {
    cx.snapshot()
        .in_combat()
        .is_some_and(|combat| combat.value.in_combat)
}
