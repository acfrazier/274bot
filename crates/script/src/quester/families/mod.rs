//! Step families and predicate plans.

pub mod cast;
pub mod combat;
pub mod dialogue;
pub mod gather;
mod herd;
pub mod item_arg;
mod npc_area;
pub mod partner;
pub mod progress_predicates;
pub mod prompt;
pub mod reach;
pub mod s2;
mod seek;
pub mod setting;
pub mod thieve;
pub mod timed_ground;

pub(crate) use s2::begin_survival_loadout;

use super::compile::{
    AcquisitionTraceOutcome, CompileContext, CompileError, PredicateContext, PredicatePlan,
    StepContext, StepGoal, StepOutcome, StepPlan, StepRun, StepTraceEvent,
};
use super::path::PredicateDocument;
use crate::combat::{begin_clear_owned_prayers, ClearPrayers, Hygiene, RaisedPrayers};
use crate::dialogue_outcome::DialogueOutcome;
use crate::interact::InteractReq;
use crate::native::{
    ActionError, ActionHandle, NativeActions, WalkAttempt, WalkEnd, WalkOptions, WalkReceipt,
    WalkRecovery, WalkRecoveryFailure, WalkRecoveryFrame,
};
use crate::quester::prereq::{reach::PrereqReach, walk::PrereqWalk};
use crate::reach_rules::{self, Serve, Target};
use api::selected::{FactKey, Truth};
use api::snapshot::{ChatLineView, QuestListStatus};
use api::WorldTile;
use serde::Deserialize;
use std::collections::VecDeque;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct NoArgs {}
pub(super) const MANUAL_MOVEMENT_MESSAGE: &str = "cancelled by user input";
/// Shared idle bound for one attempt inside a finite inventory-count loop.
/// Active primary animations keep the current attempt alive.
const ACTION_ROUND_MS: u64 = 8_000;

pub(super) fn manual_movement_message() -> Arc<str> {
    static REASON: std::sync::LazyLock<Arc<str>> =
        std::sync::LazyLock::new(|| Arc::from(MANUAL_MOVEMENT_MESSAGE));
    Arc::clone(&REASON)
}

/// How a Quester walk owner's recovery ended. A failed approach parks its step until the owner
/// retries, with the host's own detail, and a typed refusal keeps its reason in that detail.
/// Manual input, quest-evidence and prerequisite gates, and server relocations keep their own
/// errors for the runner and the prerequisite owner.
pub(crate) fn walk_failure(failure: WalkRecoveryFailure) -> ActionError {
    match failure.into_action_error() {
        ActionError::WalkRefused(denial) => ActionError::Blocked(Arc::from(denial.to_string())),
        ActionError::Prerequisite(refusal) => ActionError::Blocked(Arc::from(refusal.to_string())),
        error => error,
    }
}

/// The attempt `recovery` permits now: the first for a new episode, then one fresh plan on a later
/// observed tick. `Pending` while the episode waits for that tick and while the slot is paused or
/// held; waiting spends nothing.
pub(crate) fn walk_attempt(
    recovery: &mut WalkRecovery,
    cx: &crate::native::ActionContext<'_>,
) -> Poll<Result<WalkAttempt, ActionError>> {
    recovery
        .next(WalkRecoveryFrame::new(cx, None))
        .map_err(walk_failure)
}

/// How many times a step's recovery may restart for another approach: the one plan and two replans
/// of the shared walk policy (`native::QUEST_WALK_MAX_ATTEMPTS`), counted in approaches.
const APPROACH_RETARGETS: u8 = crate::native::QUEST_WALK_MAX_ATTEMPTS - 1;

/// What makes one approach a different target from another: where it goes, how its arrival is
/// judged, and whether it has a wall tile to probe. The evidence and the options a request carries
/// do not.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Aim {
    target: WorldTile,
    radius: u16,
    loc_id: Option<i32>,
    arrival: nav_planner::contract::ArrivalKind,
    wall: bool,
}

impl Aim {
    fn new(request: &crate::native::WalkRequest, wall: Option<WorldTile>) -> Self {
        Self {
            target: request.target,
            radius: request.radius,
            loc_id: request.loc_id,
            arrival: request.arrival,
            wall: wall.is_some(),
        }
    }
}

/// A Quester approach owner's walk recovery: the [`WalkRecovery`] episode of the approach the
/// owner is making now.
///
/// The episode's allowance belongs to its approach. A fresh plan is a second try at the same
/// target, and a `NoPath` or a risk refusal withholds it until the player has moved or the risk
/// has changed. A step that chooses another approach while its episode recovers (the loc that
/// appears after the anchor walk failed, the next loc of its kind) is not retrying the old target:
/// its request is the first of a new episode, with the wall tile of its own as the one alternative.
/// Each such restart spends one of [`APPROACH_RETARGETS`]; a step that keeps choosing new approaches
/// then ends with the last failure.
#[derive(Default)]
pub(crate) struct ApproachRecovery {
    episode: WalkRecovery,
    aim: Option<Aim>,
    retargets: u8,
}

impl ApproachRecovery {
    /// The recovery of an approach whose first request, to `request`'s target, is about to be sent
    /// by its owner (which then registers it with [`Self::submitted`]).
    fn toward(request: &crate::native::WalkRequest) -> Self {
        Self {
            aim: Some(Aim::new(request, None)),
            ..Self::default()
        }
    }

    /// The approach is over or abandoned: the next one begins a new episode with the full
    /// allowance.
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    /// The most recent real failure of the approach, even across re-issues.
    pub(crate) fn last_receipt(&self) -> Option<&WalkReceipt> {
        self.episode.last_receipt()
    }

    /// Register a request that was sent as `attempt`; only the owner that sent it calls this.
    fn submitted(&mut self, attempt: WalkAttempt, cx: &crate::native::ActionContext<'_>) {
        self.episode
            .submitted(attempt, WalkRecoveryFrame::new(cx, None), None);
    }

    /// The attempt the episode permits for the approach to `request` now, and the wall tile to send
    /// it to when that attempt is the wall probe. `wall` is this approach's own wall tile, if it
    /// has one.
    fn next(
        &mut self,
        request: &crate::native::WalkRequest,
        wall: Option<WorldTile>,
        cx: &crate::native::ActionContext<'_>,
    ) -> Poll<Result<(WalkAttempt, Option<WorldTile>), ActionError>> {
        self.retarget(Aim::new(request, wall));
        loop {
            let attempt = std::task::ready!(walk_attempt(&mut self.episode, cx))?;
            match (attempt, wall) {
                // A new episode: its one alternative is this approach's own wall tile, if it has one.
                (WalkAttempt::Initial, _) => {
                    self.episode = WalkRecovery::new(usize::from(wall.is_some()));
                    return Poll::Ready(Ok((attempt, None)));
                }
                (WalkAttempt::Alternative(_), Some(tile))
                    if self
                        .episode
                        .last_receipt()
                        .is_some_and(reach_rules::loc_wall_route_failed) =>
                {
                    return Poll::Ready(Ok((attempt, Some(tile))));
                }
                // No route failure entitles the approach to the probe, or the wall is no longer its
                // own: no other target remains, so the episode ends with its last failure.
                (WalkAttempt::Alternative(_), _) => self.episode.alternatives_exhausted(),
                _ => return Poll::Ready(Ok((attempt, None))),
            }
        }
    }

    /// Note the approach the owner asks for now. Another one than the episode recovers from is
    /// a new episode while the restarts last; afterwards the old episode's rules decide.
    fn retarget(&mut self, aim: Aim) {
        let changed = self.aim.replace(aim).is_some_and(|before| before != aim);
        if changed && self.episode.recovering() && self.retargets < APPROACH_RETARGETS {
            self.retargets += 1;
            self.episode.reset();
        }
    }
}

/// Begin one approach walk as the next attempt of `recovery`'s episode: the first request of an
/// approach, or the one fresh plan that follows its failure on a later observed tick. Only a
/// request that was sent spends the allowance: a begin that finds the tick's event spent tries the
/// same attempt again on the next tick.
pub(crate) fn begin_approach_walk(
    recovery: &mut ApproachRecovery,
    request: crate::native::WalkRequest,
    cx: &mut StepContext<'_, '_>,
) -> Poll<Result<PrereqWalk, ActionError>> {
    begin_wall_approach_walk(recovery, request, None, cx)
}

/// [`begin_approach_walk`] for a wall approach, with the wall's own tile as the episode's one
/// ranked alternative. A straight wall whose facing-tile route found no path is entitled to one
/// probe from the wall tile (`reach_rules::loc_wall_fallback_tile`): `NoPath`, and a search that
/// ended incomplete, keep that meaning (`reach_rules::loc_wall_route_failed`); no other failure
/// sends the probe.
pub(crate) fn begin_wall_approach_walk(
    recovery: &mut ApproachRecovery,
    request: crate::native::WalkRequest,
    wall: Option<WorldTile>,
    cx: &mut StepContext<'_, '_>,
) -> Poll<Result<PrereqWalk, ActionError>> {
    let (attempt, probe) = std::task::ready!(recovery.next(&request, wall, &cx.tick.cx))?;
    let request = match probe {
        Some(tile) => reach_rules::loc_wall_fallback_request(tile, cx.required_after),
        None => request,
    };
    let handle = std::task::ready!(crate::native::defer_budget(PrereqWalk::begin(
        request,
        cx.tick.actions,
        &mut cx.tick.cx,
    )))?;
    recovery.submitted(attempt, &cx.tick.cx);
    Poll::Ready(Ok(handle))
}

/// Judge a terminal receipt of a walk by its episode. `Pending`: the episode recovers and sends its
/// next attempt on a later observed tick. `Ready(Ok)`: the arrival's evidence, with the episode
/// over. `Ready(Err)`: the Quester's terminal.
pub(crate) fn settle_walk(
    recovery: &mut WalkRecovery,
    receipt: WalkReceipt,
    cx: &crate::native::ActionContext<'_>,
) -> Poll<Result<api::quest_progress::EvidenceStamp, ActionError>> {
    // The goal belonged to the old position: the runner reselects the step from the new one
    // (`Quester::step_relocated`), which a fresh plan to the old goal would bypass.
    if matches!(receipt.end, WalkEnd::Relocated(_)) {
        recovery.reset();
        return Poll::Ready(receipt.into_arrival());
    }
    match recovery.observe(receipt, WalkRecoveryFrame::new(cx, None), false) {
        None => {
            if let Some(failed) = recovery.last_receipt() {
                api::host_log!(
                    api::hostlog::Category::NavTrace,
                    api::hostlog::Level::Debug,
                    "walk-approach-retry tick={} end={:?} detail={:?}",
                    cx.evidence().tick,
                    failed.end,
                    failed.failure_detail(),
                );
            }
            Poll::Pending
        }
        Some(Ok(arrived)) => {
            recovery.reset();
            Poll::Ready(Ok(arrived.evidence))
        }
        Some(Err(failure)) => Poll::Ready(Err(walk_failure(failure))),
    }
}

/// [`settle_walk`] for an approach owner. `Pending`: the episode recovers and sends its next
/// attempt, through [`begin_approach_walk`], on a later observed tick. `Ready(Ok)`: the approach is
/// over, and so it is when the server moved the player: the owner's next approach is a new one.
pub(crate) fn settle_approach_walk(
    recovery: &mut ApproachRecovery,
    receipt: WalkReceipt,
    cx: &crate::native::ActionContext<'_>,
) -> Poll<Result<api::quest_progress::EvidenceStamp, ActionError>> {
    let settled = settle_walk(&mut recovery.episode, receipt, cx);
    if matches!(settled, Poll::Ready(Ok(_) | Err(ActionError::Relocated(_)))) {
        recovery.reset();
    }
    settled
}

/// [`settle_approach_walk`] for a wall approach with `wall` as its probe tile.
pub(crate) fn settle_wall_approach_walk(
    recovery: &mut ApproachRecovery,
    mut receipt: WalkReceipt,
    wall: Option<WorldTile>,
    cx: &crate::native::ActionContext<'_>,
) -> Poll<Result<api::quest_progress::EvidenceStamp, ActionError>> {
    // An incomplete search entitles the approach to the same probe as no path
    // (`reach_rules::loc_wall_route_failed`), so the episode sees one kind of route failure.
    if wall.is_some()
        && receipt.end == WalkEnd::Refused
        && reach_rules::loc_wall_route_failed(&receipt)
    {
        receipt.end = WalkEnd::NoPath;
    }
    settle_approach_walk(recovery, receipt, cx)
}

fn loc_needs_approach(
    cx: &crate::native::ActionContext<'_>,
    loc: &api::snapshot::LocView,
    locally_reachable: bool,
    settle: Duration,
) -> bool {
    let target = Target::loc(loc);
    if target.operable(cx.snapshot()) {
        return false;
    }
    if !locally_reachable {
        return true;
    }
    // Preserve the native client's short-approach policy: one 600 ms tile per
    // tick plus dispatch, leaving at least half of the settlement window.
    let Some(max_steps) = u32::try_from((settle / 2).as_millis() / 600)
        .unwrap_or(u32::MAX)
        .checked_sub(1)
        .map(|steps| steps.min(reach::RETARGET_STEPS))
    else {
        return true;
    };
    !target.client_approach_ready(cx.snapshot(), max_steps)
}

pub fn handlers() -> &'static [super::compile::StepHandler] {
    static HANDLERS: &[super::compile::StepHandler] = &[
        super::compile::StepHandler {
            kind: "walk",
            version: 1,
            advance: super::compile::AdvanceClass::Default,
            args_schema: super::schema::args_schema::<WalkArgs>(),
            compile: compile_walk,
        },
        super::compile::step!("seek", 1, Default, seek::Args, seek::compile),
        super::compile::step!("talk", 1, Explicit, TalkArgs, compile_talk),
        super::compile::step!("interact", 1, Explicit, InteractArgs, compile_interact),
        super::compile::step!("herd", 1, Explicit, herd::Args, herd::compile),
        super::compile::step!("use_on", 1, Explicit, UseOnArgs, compile_use_on),
        super::compile::step!("cast", 1, Explicit, cast::CastArgs, cast::compile_cast),
        super::compile::step!("acquire", 1, Default, AcquireArgs, compile_acquire),
        super::compile::step!("wait", 1, Default, WaitArgs, compile_wait),
        super::compile::step!("bank", 1, Default, s2::BankArgs, s2::compile_bank),
        super::compile::step!("buy", 1, Default, s2::BuyArgs, s2::compile_buy),
        super::compile::step!("make", 1, Explicit, s2::MakeArgs, s2::compile_make),
        super::compile::step!("equip", 1, Default, s2::EquipArgs, s2::compile_equip),
        super::compile::step!("unequip", 1, Default, s2::EquipArgs, s2::compile_unequip),
        super::compile::step!("loadout", 1, Default, s2::LoadoutArgs, s2::compile_loadout),
        super::compile::step!(
            "setting",
            1,
            Default,
            setting::SettingArgs,
            setting::compile_setting
        ),
        super::compile::step!("combat", 1, Explicit, combat::CombatArgs, combat::compile),
        super::compile::step!("partner", 1, Default, partner::Args, partner::compile),
        super::compile::step!("gather", 1, Explicit, gather::Args, gather::compile),
        super::compile::step!("thieve", 1, Explicit, thieve::Args, thieve::compile),
        super::compile::step!(
            "answer_count",
            1,
            Explicit,
            prompt::AnswerCountArgs,
            prompt::compile_answer_count
        ),
        super::compile::step!(
            "if_button",
            1,
            Explicit,
            prompt::IfButtonArgs,
            prompt::compile_if_button
        ),
    ];
    HANDLERS
}

pub fn predicate_handlers() -> &'static [super::compile::PredicateHandler] {
    static HANDLERS: &[super::compile::PredicateHandler] = &[
        super::compile::fact!(
            "has_item",
            1,
            super::compile::ProgressRead::None,
            ObjArg,
            compile_has_item
        ),
        super::compile::fact!(
            "near",
            1,
            super::compile::ProgressRead::None,
            NearArg,
            compile_near
        ),
        super::compile::fact!(
            "message",
            1,
            super::compile::ProgressRead::None,
            MessageArg,
            compile_message
        ),
        super::compile::fact!(
            "message_state",
            1,
            super::compile::ProgressRead::None,
            MessageStateArg,
            compile_message_state
        ),
        super::compile::fact!(
            "quest_colour",
            1,
            super::compile::ProgressRead::Colour,
            ColourArg,
            compile_quest_colour
        ),
        super::compile::fact!(
            "in_combat",
            1,
            super::compile::ProgressRead::None,
            NoArgs,
            compile_in_combat
        ),
        super::compile::fact!(
            "npc_present",
            1,
            super::compile::ProgressRead::None,
            NpcArg,
            compile_npc_present
        ),
        super::compile::fact!(
            "npc_near",
            1,
            super::compile::ProgressRead::None,
            NpcNearArg,
            compile_npc_near
        ),
        super::compile::fact!(
            "npc_in_area",
            1,
            super::compile::ProgressRead::None,
            npc_area::Args,
            npc_area::compile
        ),
        super::compile::fact!(
            "loc_present",
            1,
            super::compile::ProgressRead::None,
            LocArg,
            compile_loc_present
        ),
        super::compile::fact!(
            "ground_item_near",
            1,
            super::compile::ProgressRead::None,
            GroundArg,
            compile_ground_item_near
        ),
        super::compile::fact!(
            "modal_open",
            1,
            super::compile::ProgressRead::None,
            NoArgs,
            compile_modal_open
        ),
        super::compile::fact!(
            "members_world",
            1,
            super::compile::ProgressRead::None,
            NoArgs,
            compile_members_world
        ),
        super::compile::fact!(
            "item_count_at_least",
            1,
            super::compile::ProgressRead::None,
            CountArg,
            compile_item_count_at_least
        ),
        super::compile::fact!(
            "worn",
            1,
            super::compile::ProgressRead::None,
            ObjArg,
            compile_worn
        ),
        super::compile::fact!(
            "on_level",
            1,
            super::compile::ProgressRead::None,
            LevelArg,
            compile_on_level
        ),
        super::compile::fact!(
            "in_area",
            1,
            super::compile::ProgressRead::None,
            AreaArg,
            compile_in_area
        ),
        super::compile::fact!(
            "npc_absent",
            1,
            super::compile::ProgressRead::None,
            NpcArg,
            compile_npc_absent
        ),
        super::compile::fact!(
            "skill_at_least",
            1,
            super::compile::ProgressRead::None,
            SkillArg,
            compile_skill_at_least
        ),
        super::compile::fact!(
            "hp_fraction_below",
            1,
            super::compile::ProgressRead::None,
            FractionArg,
            compile_hp_fraction_below
        ),
        super::compile::fact!(
            "prayer_points_at_least",
            1,
            super::compile::ProgressRead::None,
            LevelArg,
            compile_prayer_points
        ),
        super::compile::fact!(
            "combat_end",
            1,
            super::compile::ProgressRead::None,
            combat::CombatEndArgs,
            combat::compile_end_predicate
        ),
        super::compile::fact!(
            "stage_in",
            1,
            super::compile::ProgressRead::Journal,
            progress_predicates::StageInArgs,
            progress_predicates::compile_stage_in
        ),
        super::compile::fact!(
            "flag",
            1,
            super::compile::ProgressRead::Journal,
            progress_predicates::FlagArgs,
            progress_predicates::compile_flag
        ),
        super::compile::fact!(
            "bank_known",
            1,
            super::compile::ProgressRead::None,
            NoArgs,
            s2::compile_bank_known
        ),
        super::compile::fact!(
            "bank_has",
            1,
            super::compile::ProgressRead::None,
            s2::BankHasArgs,
            s2::compile_bank_has
        ),
        super::compile::fact!(
            "loadout_ready",
            1,
            super::compile::ProgressRead::None,
            s2::LoadoutArgs,
            s2::compile_loadout_ready
        ),
        super::compile::fact!(
            "retaliate",
            1,
            super::compile::ProgressRead::None,
            setting::SettingArgs,
            setting::compile_predicate
        ),
        super::compile::fact!(
            "equipment_only",
            1,
            super::compile::ProgressRead::None,
            s2::EquipmentOnlyArgs,
            s2::compile_equipment_only
        ),
        super::compile::fact!(
            "pack_only",
            1,
            super::compile::ProgressRead::None,
            s2::PackOnlyArgs,
            s2::compile_pack_only
        ),
        super::compile::fact!(
            "partner_item_count_at_least",
            1,
            super::compile::ProgressRead::None,
            partner::PartnerItemCountArgs,
            partner::compile_partner_item_count
        ),
    ];
    HANDLERS
}

pub fn compile_predicate(
    document: &PredicateDocument,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    match document {
        PredicateDocument::All(items) => Ok(Arc::new(AllPlan {
            items: compile_each(items, cx)?,
        })),
        PredicateDocument::Any(items) => Ok(Arc::new(AnyPlan {
            items: compile_each(items, cx)?,
        })),
        PredicateDocument::Not(inner) => Ok(Arc::new(NotPlan {
            inner: compile_predicate(inner, cx)?,
        })),
        PredicateDocument::Fact {
            kind,
            version,
            args,
        } => {
            let handler = super::compile::predicate_handlers()
                .find(|handler| handler.kind == kind && handler.version == *version)
                .ok_or_else(|| CompileError::code("unknown-predicate"))?;
            (handler.compile)(args, cx)
        }
    }
}

fn compile_each(
    items: &[PredicateDocument],
    cx: &CompileContext<'_>,
) -> Result<Vec<Arc<dyn PredicatePlan>>, CompileError> {
    items
        .iter()
        .map(|item| compile_predicate(item, cx))
        .collect()
}

struct AllPlan {
    items: Vec<Arc<dyn PredicatePlan>>,
}
impl PredicatePlan for AllPlan {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        Truth::all(self.items.iter().map(|item| item.evaluate(cx)))
    }
    fn requires_bank(&self) -> bool {
        self.items.iter().any(|item| item.requires_bank())
    }
}
struct AnyPlan {
    items: Vec<Arc<dyn PredicatePlan>>,
}
impl PredicatePlan for AnyPlan {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        Truth::any(self.items.iter().map(|item| item.evaluate(cx)))
    }
    fn requires_bank(&self) -> bool {
        self.items.iter().any(|item| item.requires_bank())
    }
}
struct NotPlan {
    inner: Arc<dyn PredicatePlan>,
}
impl PredicatePlan for NotPlan {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        !self.inner.evaluate(cx)
    }
    fn requires_bank(&self) -> bool {
        self.inner.requires_bank()
    }
}

fn resolve_obj(cx: &CompileContext<'_>, alias: &str) -> Result<i32, CompileError> {
    cx.selected
        .item_by_alias(alias)
        .map(|item| item.id)
        .ok_or_else(|| CompileError::code("unresolved-obj").with_detail(alias))
}

fn resolve_npc(cx: &CompileContext<'_>, alias: &str) -> Result<i32, CompileError> {
    cx.selected
        .npc_by_config(alias)
        .map(|row| row.id)
        .ok_or_else(|| CompileError::code("unresolved-npc").with_detail(alias))
}

fn resolve_loc(cx: &CompileContext<'_>, alias: &str) -> Result<i32, CompileError> {
    cx.selected
        .loc_by_config(alias)
        .map(|row| row.id)
        .ok_or_else(|| CompileError::code("unresolved-loc").with_detail(alias))
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct ObjArg {
    /// Symbolic object config name resolved in selected game data.
    obj: String,
}

fn compile_has_item(
    arg: ObjArg,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    Ok(Arc::new(HasItem {
        id: resolve_obj(cx, &arg.obj)?,
    }))
}

struct HasItem {
    id: i32,
}
impl PredicatePlan for HasItem {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        match cx.cx.snapshot().inventory() {
            None => Truth::Unknown,
            Some(inv) => truth(
                inv.value
                    .iter()
                    .any(|item| item.def.id == self.id && item.count > 0),
            ),
        }
    }
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct NearArg {
    /// Observed target tile as x, z, level.
    tile: [i32; 3],
    /// Maximum distance in tiles.
    radius: i32,
}

fn compile_near(
    arg: NearArg,
    _cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    validate_tile_coordinates(arg.tile)?;
    Ok(Arc::new(Near {
        tile: WorldTile {
            x: arg.tile[0],
            z: arg.tile[1],
            level: arg.tile[2],
        },
        radius: arg.radius,
    }))
}

struct Near {
    tile: WorldTile,
    radius: i32,
}
impl PredicatePlan for Near {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        match cx.cx.snapshot().local_player() {
            None => Truth::Unknown,
            Some(player) => truth(reach::within(
                player.value.player.network,
                self.tile,
                self.radius,
            )),
        }
    }
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct MessageArg {
    /// Case-insensitive chat substrings; any one match is true.
    any: Vec<String>,
}

fn compile_message(
    arg: MessageArg,
    _cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    if arg.any.iter().any(|needle| needle.trim().is_empty()) {
        return Err(CompileError::code("invalid-args"));
    }
    Ok(Arc::new(Message {
        needles: arg
            .any
            .into_iter()
            .map(|n| n.to_ascii_lowercase())
            .collect(),
    }))
}

struct Message {
    needles: Vec<String>,
}
impl PredicatePlan for Message {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        let snapshot = cx.cx.snapshot();
        let Some(lines) = snapshot.chat_lines(cx.chat_since) else {
            return Truth::Unknown;
        };
        let hit = lines
            .value
            .iter()
            .any(|line| contains_any(line, &self.needles));
        truth(hit)
    }
}

fn contains_any(line: &ChatLineView, needles: &[String]) -> bool {
    line.username.is_none()
        && line.type_ == 0
        && needles.iter().any(|needle| {
            !needle.is_empty()
                && line
                    .text
                    .as_bytes()
                    .windows(needle.len())
                    .any(|part| part.eq_ignore_ascii_case(needle.as_bytes()))
        })
}

/// A recoverable observed state; the newest matching event wins, and a clearing event blocks replay.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct MessageStateArg {
    /// Events which set the observed state.
    set: Vec<String>,
    /// Events which clear the observed state.
    clear: Vec<String>,
}
fn compile_message_state(
    arg: MessageStateArg,
    _cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    if arg
        .set
        .iter()
        .chain(&arg.clear)
        .any(|needle| needle.trim().is_empty())
    {
        return Err(CompileError::code("invalid-args"));
    }
    Ok(Arc::new(MessageState {
        set: arg
            .set
            .into_iter()
            .map(|n| n.to_ascii_lowercase())
            .collect(),
        clear: arg
            .clear
            .into_iter()
            .map(|n| n.to_ascii_lowercase())
            .collect(),
    }))
}
struct MessageState {
    set: Vec<String>,
    clear: Vec<String>,
}
impl PredicatePlan for MessageState {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        let snapshot = cx.cx.snapshot();
        let Some(lines) = snapshot.chat_lines(-1) else {
            return Truth::Unknown;
        };
        let mut latest = (-1, false);
        for line in lines.value.iter() {
            let clear = contains_any(line, &self.clear);
            let set = contains_any(line, &self.set);
            if (clear || set) && line.sequence >= latest.0 {
                latest = (line.sequence, set && !clear);
            }
        }
        truth(latest.1)
    }
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct ColourArg {
    /// Symbolic quest config name.
    quest: String,
    /// Desired tab colour state.
    is: ColourIs,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
enum ColourIs {
    NotStarted,
    InProgress,
    Complete,
}

fn compile_quest_colour(
    arg: ColourArg,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    let facts = cx
        .quests
        .quest(&arg.quest)
        .map_err(|_| CompileError::code("unresolved-quest"))?;
    let want = match arg.is {
        ColourIs::NotStarted => QuestListStatus::NotStarted,
        ColourIs::InProgress => QuestListStatus::InProgress,
        ColourIs::Complete => QuestListStatus::Complete,
    };
    Ok(Arc::new(QuestColour {
        display: Arc::clone(&facts.display),
        want,
    }))
}

struct QuestColour {
    display: Arc<str>,
    want: QuestListStatus,
}
impl PredicatePlan for QuestColour {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        let snapshot = cx.cx.snapshot();
        let Some(rows) = snapshot.quest_statuses() else {
            return Truth::Unknown;
        };
        match rows
            .value
            .iter()
            .find(|row| row.name.eq_ignore_ascii_case(&self.display))
        {
            None => Truth::Unknown,
            Some(row) => truth(row.status() == self.want),
        }
    }
}

fn compile_in_combat(
    _args: NoArgs,
    _cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    Ok(Arc::new(InCombat))
}
struct InCombat;
impl PredicatePlan for InCombat {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        match cx.cx.snapshot().in_combat() {
            None => Truth::Unknown,
            Some(obs) => truth(obs.value.in_combat),
        }
    }
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct NpcArg {
    /// Symbolic NPC config name.
    npc: String,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct NpcNearArg {
    /// Symbolic NPC config name.
    npc: String,
    /// Inclusive Chebyshev radius from the player, on the same level.
    #[cfg_attr(feature = "path-schema", schemars(range(min = 0)))]
    radius: i32,
}

fn compile_npc_near(
    arg: NpcNearArg,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    if arg.radius < 0 {
        return Err(CompileError::code("invalid-args"));
    }
    Ok(Arc::new(NpcPresent {
        id: resolve_npc(cx, &arg.npc)?,
        radius: Some(arg.radius),
    }))
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct LocArg {
    /// Symbolic location config name.
    loc: String,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct GroundArg {
    /// Symbolic ground-item object config name.
    obj: String,
    /// Maximum distance in tiles; omitted uses 12.
    #[serde(default)]
    radius: Option<i32>,
    /// Require the selected ground item at this exact world tile.
    #[serde(default)]
    at: Option<[i32; 3]>,
}

fn compile_npc_present(
    arg: NpcArg,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    Ok(Arc::new(NpcPresent {
        id: resolve_npc(cx, &arg.npc)?,
        radius: None,
    }))
}
struct NpcPresent {
    id: i32,
    radius: Option<i32>,
}
impl PredicatePlan for NpcPresent {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        let here = match self.radius {
            Some(_) => match cx.cx.snapshot().local_player() {
                Some(player) => Some(player.value.player.network),
                None => return Truth::Unknown,
            },
            None => None,
        };
        match cx.cx.snapshot().npcs() {
            None => Truth::Unknown,
            Some(npcs) => truth(npcs.value.iter().any(|npc| {
                npc.r#type == Some(self.id as usize)
                    && match (here, self.radius) {
                        (Some(here), Some(radius)) => reach::within(here, npc.network, radius),
                        _ => true,
                    }
            })),
        }
    }
}

fn compile_npc_absent(
    arg: NpcArg,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    Ok(Arc::new(NotPlan {
        inner: Arc::new(NpcPresent {
            id: resolve_npc(cx, &arg.npc)?,
            radius: None,
        }),
    }))
}

fn compile_loc_present(
    arg: LocArg,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    let id = resolve_loc(cx, &arg.loc)?;
    Ok(Arc::new(LocPresent { id }))
}
struct LocPresent {
    id: i32,
}
impl PredicatePlan for LocPresent {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        match cx.cx.snapshot().locs() {
            None => Truth::Unknown,
            Some(locs) => truth(locs.value.iter().any(|loc| loc.id == self.id)),
        }
    }
}

fn compile_ground_item_near(
    arg: GroundArg,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    let at = arg
        .at
        .map(|tile| {
            validate_tile_coordinates(tile)?;
            Ok(WorldTile {
                x: tile[0],
                z: tile[1],
                level: tile[2],
            })
        })
        .transpose()?;
    Ok(Arc::new(GroundNear {
        id: resolve_obj(cx, &arg.obj)?,
        radius: arg.radius.unwrap_or(12),
        at,
    }))
}
struct GroundNear {
    id: i32,
    radius: i32,
    at: Option<WorldTile>,
}
impl PredicatePlan for GroundNear {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        match cx.cx.snapshot().ground_items() {
            None => Truth::Unknown,
            Some(items) => truth(items.value.iter().any(|item| {
                item.def.id == self.id
                    && item.distance <= self.radius
                    && self.at.is_none_or(|tile| item.tile == tile)
            })),
        }
    }
}

fn compile_modal_open(
    _args: NoArgs,
    _cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    Ok(Arc::new(ModalOpen))
}
struct ModalOpen;
impl PredicatePlan for ModalOpen {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        match cx.cx.snapshot().main_modal() {
            None => Truth::Unknown,
            Some(modal) => truth(modal.value.root >= 0),
        }
    }
}

fn compile_members_world(
    _args: NoArgs,
    _cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    Ok(Arc::new(MembersWorld))
}
/// Members-world fact from the host profile: Unknown when none is bound; the account's own flag
/// does not decide it.
struct MembersWorld;
impl PredicatePlan for MembersWorld {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        cx.cx.snapshot().world_members()
    }
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct CountArg {
    /// Symbolic object config name counted in the inventory.
    obj: String,
    /// Required quantity; omitted uses 1. A progress quantity reads the latest journal count.
    #[serde(default)]
    qty: Option<s2::QuantityDocument>,
}

fn compile_item_count_at_least(
    arg: CountArg,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    Ok(Arc::new(CountAtLeast {
        id: resolve_obj(cx, &arg.obj)?,
        qty: s2::compile_quantity(arg.qty.unwrap_or(s2::QuantityDocument::Fixed(1)), cx)?,
    }))
}
struct CountAtLeast {
    id: i32,
    qty: s2::QuantityPlan,
}
impl PredicatePlan for CountAtLeast {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        let Some(qty) = self.qty.evaluate(cx) else {
            return Truth::Unknown;
        };
        match cx.cx.snapshot().inventory() {
            None => Truth::Unknown,
            Some(inv) => {
                let n: i32 = inv
                    .value
                    .iter()
                    .filter(|item| item.def.id == self.id)
                    .map(|item| item.count)
                    .sum();
                truth(n >= qty)
            }
        }
    }
}

fn compile_worn(
    arg: ObjArg,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    Ok(Arc::new(Worn {
        id: resolve_obj(cx, &arg.obj)?,
    }))
}
struct Worn {
    id: i32,
}
impl PredicatePlan for Worn {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        match cx.cx.snapshot().equipment() {
            None => Truth::Unknown,
            Some(eq) => truth(eq.value.iter().any(|item| item.def.id == self.id)),
        }
    }
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct LevelArg {
    /// Skill or floor level to test.
    level: i32,
}

fn compile_on_level(
    arg: LevelArg,
    _cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    Ok(Arc::new(OnLevel { level: arg.level }))
}
struct OnLevel {
    level: i32,
}
impl PredicatePlan for OnLevel {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        match cx.cx.snapshot().local_player() {
            None => Truth::Unknown,
            Some(player) => truth(player.value.player.network.level == self.level),
        }
    }
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct AreaArg {
    /// Named Path area whose boxes are tested.
    area: String,
}

fn compile_in_area(
    arg: AreaArg,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    let boxes = cx
        .areas
        .get(&arg.area)
        .cloned()
        .ok_or_else(|| CompileError::code("unresolved-area"))?;
    Ok(Arc::new(InArea { boxes }))
}
struct InArea {
    boxes: Vec<[i32; 5]>,
}
impl PredicatePlan for InArea {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        match cx.cx.snapshot().local_player() {
            None => Truth::Unknown,
            Some(player) => truth(
                self.boxes
                    .iter()
                    .any(|b| super::path::box_contains(*b, player.value.player.network)),
            ),
        }
    }
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct SkillArg {
    /// Case-insensitive skill name.
    skill: String,
    /// Minimum base level required.
    level: i32,
}

fn compile_skill_at_least(
    arg: SkillArg,
    _cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    Ok(Arc::new(SkillAtLeast {
        skill: Arc::from(arg.skill),
        level: arg.level,
    }))
}
struct SkillAtLeast {
    skill: Arc<str>,
    level: i32,
}
impl PredicatePlan for SkillAtLeast {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        match cx.cx.snapshot().stats() {
            None => Truth::Unknown,
            Some(stats) => truth(stats.value.iter().any(|stat| {
                stat.name.eq_ignore_ascii_case(&self.skill) && stat.base >= self.level
            })),
        }
    }
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct FractionArg {
    /// Threshold fraction of current hitpoints divided by base hitpoints.
    below: f32,
}

fn compile_hp_fraction_below(
    arg: FractionArg,
    _cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    Ok(Arc::new(HpBelow { below: arg.below }))
}
struct HpBelow {
    below: f32,
}
impl PredicatePlan for HpBelow {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        match cx.cx.snapshot().stats() {
            None => Truth::Unknown,
            Some(stats) => {
                let Some(hp) = stats
                    .value
                    .iter()
                    .find(|s| s.name.eq_ignore_ascii_case("hitpoints"))
                else {
                    return Truth::Unknown;
                };
                if hp.base <= 0 {
                    return Truth::Unknown;
                }
                truth((hp.effective as f32 / hp.base as f32) < self.below)
            }
        }
    }
}

fn compile_prayer_points(
    arg: LevelArg,
    _cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    Ok(Arc::new(SkillAtLeast {
        skill: Arc::from("prayer"),
        level: arg.level,
    }))
}

fn truth(value: bool) -> Truth {
    if value {
        Truth::True
    } else {
        Truth::False
    }
}

pub(super) fn validate_tile(tile: [i32; 3], source: &str) -> Result<(), CompileError> {
    if source.trim().is_empty() {
        return Err(CompileError::code("tile-source-required"));
    }
    validate_tile_coordinates(tile)
}

fn validate_tile_coordinates(tile: [i32; 3]) -> Result<(), CompileError> {
    if !(0..=16383).contains(&tile[0])
        || !(0..=16383).contains(&tile[1])
        || !(0..=3).contains(&tile[2])
    {
        return Err(CompileError::code("invalid-tile"));
    }
    Ok(())
}

fn anchor_tile(anchor: Option<&AnchorArg>) -> Result<Option<WorldTile>, CompileError> {
    anchor
        .map(|a| {
            validate_tile(a.tile, &a.source)?;
            Ok(WorldTile {
                x: a.tile[0],
                z: a.tile[1],
                level: a.tile[2],
            })
        })
        .transpose()
}

fn offered(ops: &[String], op: &str) -> Result<(), CompileError> {
    if ops.iter().any(|offered| offered.eq_ignore_ascii_case(op)) {
        Ok(())
    } else {
        Err(CompileError::code("unavailable-op"))
    }
}

fn name_matches(cx: &CompileContext<'_>, name: &str, op: &str) -> usize {
    cx.selected.loc_names().map_or(0, |facts| {
        facts
            .rows
            .iter()
            .filter(|row| {
                row.display
                    .as_deref()
                    .is_some_and(|display| display.eq_ignore_ascii_case(name))
                    && row
                        .ops
                        .iter()
                        .any(|offered| offered.eq_ignore_ascii_case(op))
            })
            .count()
    })
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct WalkArgs {
    /// Destination tile as x, z, level.
    tile: [i32; 3],
    /// Source citation for this authored destination.
    #[serde(default)]
    source: String,
    /// Navigation radius in tiles (default 1); an explicit 0 requires the exact tile and refuses a
    /// blocked or unstandable one.
    #[serde(default)]
    radius: Option<u16>,
    /// Named danger zones this movement may cross.
    #[serde(default)]
    cross: Vec<String>,
    /// Optional protected movement mode; currently `protect`.
    #[serde(default)]
    guard: Option<String>,
    /// Override inherited teleport permission for this movement.
    #[serde(default)]
    allow_teleports: Option<bool>,
    /// Override inherited Wilderness permission for this movement.
    #[serde(default)]
    allow_wilderness: Option<bool>,
    /// Additive dialogue permission; false is a request-level Forbid.
    #[serde(default)]
    allow_prereq_dialogue: Option<bool>,
    /// Additive quest-start permission; false is a request-level Forbid.
    #[serde(default)]
    allow_quest_start: Option<bool>,
    /// Choice among the answers of a crossing dialogue on the route.
    /// Only `prefer` applies to a walk.
    #[serde(default)]
    dialogue: Option<DialogueOptionsDocument>,
}

impl WalkArgs {
    fn options(&self) -> WalkOptions {
        WalkOptions {
            allow_teleports: self.allow_teleports.into(),
            allow_wilderness: self.allow_wilderness.into(),
            allow_prereq_dialogue: self.allow_prereq_dialogue.into(),
            allow_quest_start: self.allow_quest_start.into(),
            ..WalkOptions::default()
        }
    }
}

fn compile_walk(
    value: &serde_json::Value,
    _cx: &CompileContext<'_>,
) -> Result<Arc<dyn StepPlan>, CompileError> {
    if value.get("allow_danger_zones").is_some() {
        return Err(CompileError::code("invalid-args").with_detail(
            "walk: `allow_danger_zones` is not supported; declare crossings in the stage-level `cross` field",
        ));
    }
    let arg = super::compile::decode_args::<WalkArgs>(value)?;
    Ok(Arc::new(parse_walk_plan(arg)?))
}
/// A walk can prefer crossing-dialogue options but cannot answer a conversation
/// held by the step itself; unsupported dialogue options are authoring errors.
fn walk_dialogue_prefer(
    dialogue: Option<&DialogueOptionsDocument>,
) -> Result<Option<api::crossing_dialogue::AnswerPreference>, CompileError> {
    let Some(dialogue) = dialogue else {
        return Ok(None);
    };
    if dialogue.choose.is_some()
        || !dialogue.line_rules.is_empty()
        || dialogue.strict
        || dialogue.answer_once
        || dialogue.gap_ticks.is_some()
    {
        return Err(
            CompileError::code("invalid-args").with_detail("walk: `dialogue` takes only `prefer`")
        );
    }
    if dialogue
        .prefer
        .iter()
        .any(|fragment| fragment.trim().is_empty())
    {
        return Err(CompileError::code("invalid-args")
            .with_detail("walk: a `dialogue.prefer` entry names no option text"));
    }
    Ok((!dialogue.prefer.is_empty()).then(|| {
        Arc::new(
            dialogue
                .prefer
                .iter()
                .map(|fragment| Arc::<str>::from(fragment.as_str()))
                .collect(),
        )
    }))
}

fn parse_walk_plan(arg: WalkArgs) -> Result<WalkPlan, CompileError> {
    let protect = match arg.guard.as_deref() {
        None | Some("") => false,
        Some("protect") => true,
        Some(_) => {
            return Err(
                CompileError::code("invalid-args").with_detail("walk: guard must be protect")
            );
        }
    };
    validate_tile(arg.tile, &arg.source)?;
    let dialogue_prefer = walk_dialogue_prefer(arg.dialogue.as_ref())?;
    let options = arg.options();
    let cross: Arc<[Arc<str>]> = arg
        .cross
        .into_iter()
        .map(Arc::<str>::from)
        .collect::<Vec<_>>()
        .into();
    Ok(WalkPlan {
        tile: WorldTile {
            x: arg.tile[0],
            z: arg.tile[1],
            level: arg.tile[2],
        },
        radius: arg.radius.unwrap_or(1),
        options,
        cross,
        protect,
        dialogue_prefer,
    })
}

#[derive(Clone)]
struct WalkPlan {
    tile: WorldTile,
    radius: u16,
    options: WalkOptions,
    cross: Arc<[Arc<str>]>,
    protect: bool,
    dialogue_prefer: Option<api::crossing_dialogue::AnswerPreference>,
}
impl WalkPlan {
    fn request(&self, evidence: api::quest_progress::EvidenceStamp) -> crate::native::WalkRequest {
        let mut request = reach::walk_request(self.tile, self.radius, None, evidence);
        request.cross = self
            .cross
            .iter()
            .cloned()
            .collect::<Vec<_>>()
            .into_boxed_slice();
        request.options = self.options;
        request.protect = self.protect;
        request.dialogue_prefer.clone_from(&self.dialogue_prefer);
        request
    }
}
impl StepPlan for WalkPlan {
    fn begin(&self, cx: &mut StepContext<'_, '_>) -> Result<Box<dyn StepRun>, ActionError> {
        let request = self.request(cx.required_after);
        let mut recovery = ApproachRecovery::toward(&request);
        let handle = PrereqWalk::begin(request, cx.tick.actions, &mut cx.tick.cx)?;
        recovery.submitted(WalkAttempt::Initial, &cx.tick.cx);
        Ok(Box::new(WalkRun {
            plan: self.clone(),
            handle: Some(handle),
            recovery,
            requests: 1,
            warning: None,
            trace_event: None,
        }))
    }
    fn provisioning_anchor(&self) -> Option<WorldTile> {
        Some(self.tile)
    }
    fn walk_target(&self) -> Option<(WorldTile, &[Arc<str>])> {
        Some((self.tile, &self.cross))
    }
    fn provisioning_walk_request(
        &self,
        evidence: api::quest_progress::EvidenceStamp,
    ) -> Option<crate::native::WalkRequest> {
        Some(self.request(evidence))
    }
}
struct WalkRun {
    plan: WalkPlan,
    handle: Option<PrereqWalk>,
    recovery: ApproachRecovery,
    /// Walk requests this step has sent, for the retry trace.
    requests: u8,
    warning: Option<Arc<str>>,
    trace_event: Option<super::compile::StepTraceEvent>,
}
impl StepRun for WalkRun {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        let handle = match self.handle.as_mut() {
            Some(handle) => handle,
            None => {
                // A failed attempt was judged recoverable: the episode sends the next one on a
                // later observed tick.
                let request = self.plan.request(cx.required_after);
                let begun =
                    std::task::ready!(begin_approach_walk(&mut self.recovery, request, cx))?;
                self.requests = self.requests.saturating_add(1);
                self.warning = None;
                self.handle.insert(begun)
            }
        };
        if let Some(native) = handle.walk_handle() {
            while let Some(event) = cx.tick.actions.take_walk_event(native, &mut cx.tick.cx) {
                self.warning = Some(event.detail);
            }
        }
        let receipt = match handle.poll(cx.tick.actions, &mut cx.tick.cx, cx.tick.state) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Ok(receipt)) => receipt,
            Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
        };
        self.handle = None;
        match settle_approach_walk(&mut self.recovery, receipt, &cx.tick.cx) {
            Poll::Pending => {
                self.trace_event = self.recovery.last_receipt().map(|failed| {
                    super::compile::StepTraceEvent::WalkRetry {
                        attempt: self.requests.saturating_add(1),
                        failure_detail: failed.failure_detail_or_fallback(),
                    }
                });
                Poll::Pending
            }
            Poll::Ready(result) => Poll::Ready(result.map(|evidence| StepOutcome {
                progress: None,
                evidence,
                receipt: None,
            })),
        }
    }

    fn cancel(&mut self, _actions: &mut NativeActions) {
        if let Some(handle) = self.handle.as_mut() {
            handle.cancel();
        }
    }

    fn waiting_for(&self) -> Option<(&'static str, &Arc<str>)> {
        self.warning
            .as_ref()
            .map(|warning| ("Walk protection", warning))
    }

    fn take_trace_event(&mut self) -> Option<super::compile::StepTraceEvent> {
        self.trace_event.take()
    }
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(crate) struct AnchorArg {
    /// Authored destination tile as x, z, level.
    pub(crate) tile: [i32; 3],
    /// Source citation for the authored destination; required by compilation.
    #[serde(default)]
    pub(crate) source: String,
}

/// Select an answer when the current dialogue page contains a text fragment.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct LineRuleDocument {
    /// Text fragment that identifies the current dialogue page.
    when_line: String,
    /// Text fragment that identifies the required answer.
    choose: String,
}

/// Answer selection rules shared by talk and operation-started dialogues.
#[derive(Debug, Deserialize, Default)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(crate) struct DialogueOptionsDocument {
    /// Answer text fragments, checked in this order.
    #[serde(default)]
    prefer: Vec<String>,
    /// A fixed, one-based answer index.
    #[serde(default)]
    choose: Option<i32>,
    /// Page text rules, checked before the general answer preferences.
    #[serde(default)]
    line_rules: Vec<LineRuleDocument>,
    /// Refuse missing or ambiguous answer text instead of choosing a fallback.
    #[serde(default)]
    strict: bool,
    /// Skip a `prefer` entry that already answered a page in this conversation; with this on,
    /// `prefer` holds at most 32 entries.
    #[serde(default)]
    answer_once: bool,
    /// Quiet ticks after the chat closes before the conversation counts as over (default 1).
    #[serde(default)]
    gap_ticks: Option<u16>,
}

/// The longest authored end gap: above the longest shipped hole (Harold's
/// Blurberry Special, 10 ticks) with room, short of hiding a stuck page.
const MAX_GAP_TICKS: u16 = 30;

/// Unconfigured continuation policy for an operation-started dialogue.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub(crate) enum DialogueMode {
    /// Drain Continue pages; option menus require explicit answer rules.
    Continue,
    /// Do not start a dialogue driver for this operation.
    None,
}

/// Shared continuation policy or configured answer selection for an operation.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(untagged)]
pub(crate) enum DialogueDocument {
    /// Continue-only or no-driver policy.
    Mode(DialogueMode),
    /// Ordered preferences, fixed choice or current-page text rules.
    Options(DialogueOptionsDocument),
}

fn compile_dialogue_options(
    args: DialogueOptionsDocument,
) -> Result<dialogue::DialogueOptions, CompileError> {
    if args.choose.is_some_and(|choose| choose < 1)
        || args
            .gap_ticks
            .is_some_and(|ticks| !(1..=MAX_GAP_TICKS).contains(&ticks))
        || (args.answer_once && args.prefer.len() > dialogue::ANSWER_ONCE_PREFER_MAX)
        || args
            .line_rules
            .iter()
            .any(|rule| rule.when_line.trim().is_empty() || rule.choose.trim().is_empty())
    {
        return Err(CompileError::code("invalid-dialogue-options"));
    }
    Ok(dialogue::DialogueOptions {
        prefer: args.prefer.into_iter().map(Arc::from).collect(),
        choose: args.choose,
        line_rules: args
            .line_rules
            .into_iter()
            .map(|rule| dialogue::LineRule {
                when_line: Arc::from(rule.when_line),
                choose: Arc::from(rule.choose),
            })
            .collect(),
        strict: args.strict,
        answer_once: args.answer_once,
        chat_only: false,
        gap_ticks: args.gap_ticks,
        first_page_allowance_ticks: None,
        local_approach: false,
    })
}

fn compile_dialogue(
    args: Option<DialogueDocument>,
) -> Result<Option<dialogue::DialogueOptions>, CompileError> {
    match args {
        None | Some(DialogueDocument::Mode(DialogueMode::None)) => Ok(None),
        Some(DialogueDocument::Mode(DialogueMode::Continue)) => {
            Ok(Some(dialogue::DialogueOptions::continue_only()))
        }
        Some(DialogueDocument::Options(args)) => compile_dialogue_options(args).map(Some),
    }
}

fn poll_dialogue_step(
    handle: &ActionHandle<dialogue::Dialogue>,
    cx: &mut StepContext<'_, '_>,
) -> Poll<Result<StepOutcome, ActionError>> {
    let result = cx.tick.actions.poll(handle, &mut cx.tick.cx);
    result.map(|result| {
        result.and_then(|outcome| match outcome {
            DialogueOutcome::Completed => Ok(StepOutcome {
                progress: None,
                evidence: cx.tick.cx.evidence(),
                receipt: None,
            }),
            DialogueOutcome::Failed => Err(ActionError::Failed(Arc::from("dialogue failed"))),
        })
    })
}

/// Selected NPC dialogue or continuation-only step using shared answer rules.
#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(crate) struct TalkArgs {
    /// Selected NPC config to talk to. Omit this field for continuation-only steps.
    #[serde(default)]
    npc: Option<String>,
    /// Continue an existing dialogue without a Talk-to action or approach.
    #[serde(default)]
    continue_only: bool,
    /// Optional authored approach anchor and source citation; it guides the player, not NPC
    /// selection.
    #[serde(default)]
    anchor: Option<AnchorArg>,
    /// Maximum NPC interaction distance; 0 or omitted means 1 tile.
    // The anchor gate measures this leash from the player to the anchor.
    #[serde(default)]
    leash: u16,
    /// Text fragments to prefer, checked in the given order.
    #[serde(default)]
    prefer: Vec<String>,
    /// Optional 1-based dialogue option index.
    #[serde(default)]
    choose: Option<i32>,
    /// Page text rules, checked before the general answer preferences.
    #[serde(default)]
    line_rules: Vec<LineRuleDocument>,
    /// Refuse missing or ambiguous answer text instead of choosing a fallback.
    /// Adopted pages always require authored answers, even when this is false.
    #[serde(default)]
    strict: bool,
    /// Skip a `prefer` entry that already answered a page in this conversation; with this on,
    /// `prefer` holds at most 32 entries.
    #[serde(default)]
    answer_once: bool,
    /// Quiet ticks after the chat closes before the conversation counts as over (default 1).
    #[serde(default)]
    gap_ticks: Option<u16>,
    /// Exact NPC config which may take over this dialogue through reciprocal combat.
    #[serde(default)]
    expect_combat: Option<ExpectedCombatArgs>,
}

/// Selected NPC identity required for an observed dialogue-to-combat handoff.
#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct ExpectedCombatArgs {
    /// Selected NPC config, resolved to one exact NPC type during compilation.
    npc: String,
}

/// A dialogue deliberately ceded control to its authored combat opponent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TalkReceipt {
    HandedToCombat { npc_type: i32 },
}

impl super::compile::FamilyReceipt for TalkReceipt {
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
    let target = if let Some(npc) = arg.npc {
        let row = cx
            .selected
            .npc_by_config(&npc)
            .ok_or_else(|| CompileError::code("unresolved-npc").with_detail(npc.as_str()))?;
        let id = row.id;
        // 377 multinpc roots have no static name but may declare operations; require Talk-to
        // there and observe the current form in nearest_talk (a leaf's capabilities can be null).
        let observed_menu = cx.selected.revision() == 377 && row.display.is_none();
        if !observed_menu || !row.ops.is_empty() {
            offered(&row.ops, "Talk-to")?;
        }
        let display = match row.display.as_deref() {
            Some(display) => display,
            None if observed_menu => npc.as_str(),
            None => return Err(CompileError::code("unresolved-npc").with_detail(npc.as_str())),
        };
        dialogue::DialogueTarget::Npc {
            id,
            name: Arc::from(display),
        }
    } else {
        if tile.is_some() {
            return Err(CompileError::code("invalid-talk-target"));
        }
        dialogue::DialogueTarget::Continuation
    };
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

struct TalkPlan {
    target: dialogue::DialogueTarget,
    tile: Option<WorldTile>,
    leash: u16,
    options: dialogue::DialogueOptions,
    expect_combat: Option<i32>,
}
impl TalkPlan {
    /// `open_page`: the step's retry found its dialogue page still open; the
    /// run continues that page from the current tile without the anchor walk.
    fn run(&self, open_page: bool) -> Result<Box<dyn StepRun>, ActionError> {
        Ok(Box::new(TalkRun {
            target: self.target.clone(),
            tile: self.tile,
            leash: self.leash,
            options: self.options.clone(),
            expect_combat: self.expect_combat,
            walk: None,
            recovery: ApproachRecovery::default(),
            dialogue: None,
            started: false,
            open_page,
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

struct TalkRun {
    target: dialogue::DialogueTarget,
    tile: Option<WorldTile>,
    leash: u16,
    options: dialogue::DialogueOptions,
    expect_combat: Option<i32>,
    walk: Option<PrereqWalk>,
    recovery: ApproachRecovery,
    dialogue: Option<ActionHandle<dialogue::Dialogue>>,
    started: bool,
    /// The retry of a step that failed with its dialogue page open: no anchor walk.
    open_page: bool,
}
// Dialogue, its last-send receipt, PrereqWalk and the walk recovery episode remain inline.
// Measured 1040 B with combat interruption, plus 32 B headroom.
const _: [(); 1] = [(); (std::mem::size_of::<TalkRun>() <= 1072) as usize];
impl StepRun for TalkRun {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        if let Some(handle) = &mut self.walk {
            match handle.poll(cx.tick.actions, &mut cx.tick.cx, cx.tick.state) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
                Poll::Ready(Ok(receipt)) => {
                    self.walk = None;
                    match settle_approach_walk(&mut self.recovery, receipt, &cx.tick.cx) {
                        Poll::Pending => return Poll::Pending,
                        Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
                        Poll::Ready(Ok(_)) => {}
                    }
                }
            }
        }
        if !self.started {
            if let Some(tile) = self.tile {
                let here = cx
                    .tick
                    .cx
                    .snapshot()
                    .local_player()
                    .map(|player| player.value.player.network);
                let near =
                    here.is_some_and(|here| reach::within(here, tile, i32::from(self.leash)));
                // The anchor gates the player's approach, not NPC identity:
                // a visible same-type NPC may serve this talk from elsewhere.
                let locally_reachable = !near
                    && matches!(&self.target, dialogue::DialogueTarget::Npc { id, .. }
                        if dialogue::locally_reachable(&cx.tick.cx, *id));
                if !near && !locally_reachable && !self.open_page {
                    let mut request =
                        reach::walk_request(tile, self.leash, None, cx.required_after);
                    request.arrival = nav_planner::contract::ArrivalKind::Area;
                    self.walk = Some(std::task::ready!(begin_approach_walk(
                        &mut self.recovery,
                        request,
                        cx,
                    ))?);
                    return Poll::Pending;
                }
            }
            self.recovery.reset();
            self.dialogue = Some(std::task::ready!(crate::native::defer_budget(
                cx.tick.actions.begin::<dialogue::Dialogue>(
                    dialogue::DialogueArgs {
                        target: self.target.clone(),
                        options: dialogue::DialogueOptions {
                            local_approach: true,
                            ..self.options.clone()
                        },
                    },
                    &mut cx.tick.cx,
                ),
            ))?);
            self.started = true;
            // Talk-to spent the event; an adopted live page drives now.
            if !cx.tick.cx.may_continue_this_tick() {
                return Poll::Pending;
            }
        }
        if let Some(handle) = &self.dialogue {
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
                    Poll::Ready(Err(error))
                }
                Poll::Ready(Ok(DialogueOutcome::Completed)) => Poll::Ready(Ok(StepOutcome {
                    progress: None,
                    evidence: cx.tick.cx.evidence(),
                    receipt: None,
                })),
                Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            }
        } else {
            Poll::Ready(Ok(StepOutcome {
                progress: None,
                evidence: cx.tick.cx.evidence(),
                receipt: None,
            }))
        }
    }
    fn cancel(&mut self, _actions: &mut NativeActions) {
        self.walk = None;
        self.dialogue = None;
    }
}

/// The authored opponent of an expected combat handoff: an NPC of the expected type that attacks
/// the local player while the player does not target another player. A bystander, or an NPC that
/// only faces the player, is not the opponent; the partner itself can be if it attacks.
fn expected_combat_target(cx: &crate::native::ActionContext<'_>, npc_type: i32) -> Option<i32> {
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

/// Exactly one selected entity plus optional source-pinned loc coordinates.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(crate) struct InteractTarget {
    /// Ground-item config name; exactly one target selector is required.
    #[serde(default)]
    pub(crate) ground: Option<String>,
    /// Location config name; exactly one target selector is required.
    #[serde(default)]
    pub(crate) loc: Option<String>,
    /// NPC config name; exactly one target selector is required.
    #[serde(default)]
    pub(crate) npc: Option<String>,
    /// Display-name location selector; exactly one target selector is required.
    #[serde(default)]
    pub(crate) name: Option<String>,
    /// Selected inventory item config for an operation on its observed slot.
    #[serde(default)]
    pub(crate) held: Option<String>,
    /// Exact loc tile: this specific loc. Without it, any matching loc in the
    /// anchor's area may be chosen. The source field is required with this tile.
    #[serde(default)]
    pub(crate) tile: Option<[i32; 3]>,
    /// Provenance for an explicit loc tile.
    #[serde(default)]
    pub(crate) source: Option<String>,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(crate) struct InteractArgs {
    /// Target selector; exactly one selector field is required.
    pub(crate) target: InteractTarget,
    /// Interaction option offered by the selected target.
    pub(crate) op: String,
    /// Optional approach anchor; a target without an exact tile is chosen inside anchor ±
    /// max(radius, 10), nearest by walking distance, and the step walks there when none is
    /// reachable.
    #[serde(default)]
    pub(crate) anchor: Option<AnchorArg>,
    /// Maximum interaction distance; 0 or omitted means 1 tile.
    #[serde(default)]
    pub(crate) radius: i32,
    /// Wait for a temporarily missing target instead of failing immediately.
    #[serde(default)]
    pub(crate) wait_if_missing: bool,
    /// Optional settle-window override in milliseconds; must be at least 1.
    #[serde(default)]
    #[cfg_attr(feature = "path-schema", schemars(range(min = 1)))]
    pub(crate) settle_ms: Option<u64>,
    /// Total observed game-tick budget for a ground-item Take, including spawn wait.
    /// With this field, the step completes only after the inventory gains the item.
    #[serde(default)]
    #[cfg_attr(feature = "path-schema", schemars(range(min = 1)))]
    pub(crate) max_ticks: Option<u32>,
    /// Dialogue policy. Omitted drains optional chat and scroll/book pages without answering
    /// menus; `until` then completes immediately, and no-page completion needs a fresh idle tick.
    /// `settle_ms` is the inactivity window, renewed by page advances and capped at 120 s. Explicit
    /// forms require a page after each accepted round; the none mode never touches dialogue.
    #[serde(default)]
    pub(crate) dialogue: Option<DialogueDocument>,
    /// Repeat this operation until the observed inventory reaches the required count.
    #[serde(default)]
    pub(crate) until: Option<UseOnUntil>,
    /// Before each operation round, wait for this predicate to be true.
    /// Unknown evidence also waits. The fixed settle deadline bounds this wait.
    #[serde(default)]
    pub(crate) wait_until: Option<PredicateDocument>,
    /// Only choose a loc candidate the live reach view proves reachable.
    #[serde(default)]
    pub(crate) reachable_only: bool,
}

pub(crate) fn compile_interact(
    arg: InteractArgs,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn StepPlan>, CompileError> {
    if [
        arg.target.ground.is_some(),
        arg.target.loc.is_some(),
        arg.target.npc.is_some(),
        arg.target.name.is_some(),
        arg.target.held.is_some(),
    ]
    .into_iter()
    .filter(|set| *set)
    .count()
        != 1
        || arg.settle_ms == Some(0)
    {
        return Err(CompileError::code("invalid-args"));
    }
    if arg.max_ticks.is_some()
        && (arg.max_ticks == Some(0)
            || arg.target.ground.is_none()
            || !arg.op.eq_ignore_ascii_case("Take")
            || arg.settle_ms.is_some()
            || arg.dialogue.is_some()
            || arg.until.is_some()
            || arg.wait_until.is_some()
            || arg.reachable_only
            || arg.target.tile.is_some())
    {
        return Err(CompileError::code("invalid-timed-ground"));
    }
    let tile = anchor_tile(arg.anchor.as_ref())?;
    let ambiguous = arg
        .target
        .name
        .as_deref()
        .is_some_and(|name| name_matches(cx, name, &arg.op) > 1);
    let mut approach = reach::ApproachMode::Never;
    let kind = if let Some(ground) = arg.target.ground {
        let item = cx
            .selected
            .item_by_alias(&ground)
            .ok_or_else(|| CompileError::code("unresolved-obj").with_detail(ground.as_str()))?;
        let name = item.name.clone().unwrap_or(ground);
        reach::ReachKind::Ground {
            id: item.id,
            obj: Arc::from(name),
        }
    } else if let Some(held) = arg.target.held {
        let item = cx
            .selected
            .item_by_alias(&held)
            .ok_or_else(|| CompileError::code("unresolved-obj").with_detail(held.as_str()))?;
        reach::ReachKind::Held {
            id: item.id,
            obj: Arc::from(item.name.as_deref().unwrap_or(&held)),
        }
    } else if let Some(loc) = arg.target.loc {
        let row = cx
            .selected
            .loc_by_config(&loc)
            .ok_or_else(|| CompileError::code("unresolved-loc").with_detail(loc.as_str()))?;
        let id = Some(row.id);
        offered(&row.ops, &arg.op)?;
        // A slot with an `[aploc…]` script is served from the engine's approach range; the click
        // needs no stand (always without `[oploc…]`, and when no stand is reachable with it).
        approach = row.approach_op(&arg.op);
        reach::ReachKind::Loc {
            id,
            name: Some(Arc::from(loc)),
        }
    } else if let Some(npc) = arg.target.npc {
        let row = cx
            .selected
            .npc_by_config(&npc)
            .ok_or_else(|| CompileError::code("unresolved-npc").with_detail(npc.as_str()))?;
        let id = row.id;
        offered(&row.ops, &arg.op)?;
        approach = row.approach_op(&arg.op);
        let display = row
            .display
            .as_deref()
            .ok_or_else(|| CompileError::code("unresolved-npc").with_detail(npc.as_str()))?;
        reach::ReachKind::Npc {
            id,
            name: Arc::from(display),
        }
    } else if let Some(name) = arg.target.name {
        if name_matches(cx, &name, &arg.op) == 0 {
            return Err(CompileError::code("unresolved-name"));
        }
        reach::ReachKind::Name {
            name: Arc::from(name),
        }
    } else {
        return Err(CompileError::code("invalid-args"));
    };
    if let Some(max_ticks) = arg.max_ticks {
        return Ok(timed_ground::plan(kind, tile, arg.radius.max(1), max_ticks));
    }
    let target_tile = if let Some(tile) = arg.target.tile {
        if !matches!(
            kind,
            reach::ReachKind::Loc { .. } | reach::ReachKind::Name { .. }
        ) {
            return Err(CompileError::code("invalid-args"));
        }
        anchor_tile(Some(&AnchorArg {
            tile,
            source: arg.target.source.unwrap_or_default(),
        }))?
    } else {
        None
    };
    if arg.reachable_only
        && !matches!(
            kind,
            reach::ReachKind::Loc { .. } | reach::ReachKind::Name { .. }
        )
    {
        return Err(CompileError::code("invalid-args"));
    }
    // The selected cache supplies the book interface root; its close handler is `book.rs2:1-2`.
    let modal_root =
        if matches!(&kind, reach::ReachKind::Held { .. }) && arg.op.eq_ignore_ascii_case("Read") {
            cx.selected.dialogue_ui().map(|ids| ids.book_root)
        } else {
            None
        };
    Ok(Arc::new(InteractPlan {
        kind,
        op: Arc::from(arg.op),
        modal_root,
        tile,
        radius: arg.radius.max(1),
        wait_if_missing: arg.wait_if_missing,
        settle_ms: arg.settle_ms,
        ambiguous,
        default_dialogue: arg.dialogue.is_none(),
        dialogue_options: compile_dialogue(arg.dialogue)?,
        until: compile_until(arg.until, cx)?,
        wait_until: arg
            .wait_until
            .as_ref()
            .map(|predicate| compile_predicate(predicate, cx))
            .transpose()?,
        target_tile,
        reachable_only: arg.reachable_only,
        approach,
    }))
}

struct InteractPlan {
    kind: reach::ReachKind,
    op: Arc<str>,
    modal_root: Option<i32>,
    tile: Option<WorldTile>,
    radius: i32,
    wait_if_missing: bool,
    settle_ms: Option<u64>,
    ambiguous: bool,
    default_dialogue: bool,
    dialogue_options: Option<dialogue::DialogueOptions>,
    until: Option<(i32, s2::QuantityPlan)>,
    wait_until: Option<Arc<dyn PredicatePlan>>,
    target_tile: Option<WorldTile>,
    reachable_only: bool,
    approach: reach::ApproachMode,
}
impl InteractPlan {
    /// `open_page`: the step's retry found its dialogue page still open; the
    /// run continues that page from the current tile (`InteractRun::poll_round`).
    fn run(
        &self,
        cx: &mut StepContext<'_, '_>,
        open_page: bool,
    ) -> Result<Box<dyn StepRun>, ActionError> {
        let mut run = InteractRun::new(self, begin_until(self.until.as_ref(), cx)?);
        run.open_page = open_page;
        Ok(Box::new(run))
    }
}
impl StepPlan for InteractPlan {
    fn anchor(&self) -> Option<WorldTile> {
        self.tile
    }
    fn append_modal_roots(&self, roots: &mut Vec<i32>) {
        if let Some(root) = self.modal_root {
            roots.push(root);
        }
    }
    fn begin(&self, cx: &mut StepContext<'_, '_>) -> Result<Box<dyn StepRun>, ActionError> {
        self.run(cx, false)
    }
    fn begin_open_page(
        &self,
        cx: &mut StepContext<'_, '_>,
    ) -> Result<Box<dyn StepRun>, ActionError> {
        let drives_dialogue = self.default_dialogue || self.dialogue_options.is_some();
        self.run(cx, drives_dialogue && dialogue::page_open(&cx.tick.cx))
    }
    fn settle_timeout(&self) -> Duration {
        Duration::from_millis(self.settle_ms.unwrap_or(8_000))
    }
    fn compile_warning(&self) -> Option<&'static str> {
        self.ambiguous.then_some("ambiguous-name")
    }
}

pub(crate) struct InteractRun {
    kind: reach::ReachKind,
    op: Arc<str>,
    tile: Option<WorldTile>,
    radius: i32,
    wait_if_missing: bool,
    deadline: Option<Duration>,
    dialogue_cap: Option<Duration>,
    dialogue_page: Option<(i32, bool, u64)>,
    missing_deadline: Option<Duration>,
    waiting: Option<&'static str>,
    settle_duration: Duration,
    walk: Option<PrereqWalk>,
    recovery: ApproachRecovery,
    /// The alternate wall-side tile selected for the approach, retained across retries.
    wall_fallback_tile: Option<WorldTile>,
    reach: Option<PrereqReach>,
    default_dialogue: bool,
    dialogue_options: Option<dialogue::DialogueOptions>,
    dialogue: Option<ActionHandle<dialogue::Dialogue>>,
    dialogue_started: Option<Duration>,
    dialogue_completed: bool,
    accepted_tick: Option<u64>,
    scene_activity_observed: bool,
    /// The accepted click's target was within interaction range when the
    /// click was chosen or when its receipt was read.
    scene_in_range_at_acceptance: bool,
    until: Option<(i32, i32)>,
    until_progress: Option<i32>,
    wait_until: Option<Arc<dyn PredicatePlan>>,
    /// Authored exact loc tile; `None` makes the target fungible.
    target_tile: Option<WorldTile>,
    reachable_only: bool,
    /// Whether the operation's approach trigger (`[aploc…]`, `[apnpc…]`) serves the
    /// click from the engine's approach range instead of from a stand.
    approach: reach::ApproachMode,
    /// The fungible loc chosen for this round's stand approach.
    round_pick: Option<WorldTile>,
    retargets_left: u8,
    round_before: Option<i32>,
    round_deadline: Option<Duration>,
    round_accepted: bool,
    started: bool,
    /// The retry of a step that failed with its dialogue page open: the first
    /// poll continues that page instead of approaching the target.
    open_page: bool,
}

impl InteractRun {
    fn new(plan: &InteractPlan, until: Option<(i32, i32)>) -> Self {
        Self {
            kind: plan.kind.clone(),
            op: Arc::clone(&plan.op),
            tile: plan.tile,
            radius: plan.radius,
            wait_if_missing: plan.wait_if_missing,
            deadline: None,
            dialogue_cap: None,
            dialogue_page: None,
            missing_deadline: None,
            waiting: None,
            settle_duration: Duration::from_millis(plan.settle_ms.unwrap_or(20_000)),
            recovery: ApproachRecovery::default(),
            walk: None,
            wall_fallback_tile: None,
            reach: None,
            default_dialogue: plan.default_dialogue,
            dialogue_options: plan.dialogue_options.clone(),
            dialogue: None,
            dialogue_started: None,
            dialogue_completed: false,
            accepted_tick: None,
            scene_activity_observed: false,
            scene_in_range_at_acceptance: false,
            until,
            until_progress: None,
            wait_until: plan.wait_until.clone(),
            target_tile: plan.target_tile,
            reachable_only: plan.reachable_only,
            approach: plan.approach,
            round_pick: None,
            retargets_left: reach::RETARGET_LIMIT,
            round_before: None,
            round_deadline: None,
            round_accepted: false,
            started: false,
            open_page: false,
        }
    }

    /// One exact prerequisite op; the enclosing runner owns landing/refusal and tick waits.
    pub(crate) fn prereq_probe(
        crossing: &api::prereq_steps::CrossingId,
        loc_tile: WorldTile,
        op: Arc<str>,
    ) -> Self {
        Self::new(
            &InteractPlan {
                kind: reach::ReachKind::Loc {
                    id: Some(crossing.loc_id),
                    name: None,
                },
                op,
                modal_root: None,
                tile: Some(crossing.at),
                radius: 1,
                wait_if_missing: false,
                settle_ms: None,
                ambiguous: false,
                default_dialogue: false,
                dialogue_options: None,
                until: None,
                wait_until: None,
                target_tile: Some(loc_tile),
                reachable_only: true,
                approach: reach::ApproachMode::Never,
            },
            None,
        )
    }

    pub(crate) fn poll_prereq_click(
        &mut self,
        actions: &mut crate::native::NativeActions,
        cx: &mut crate::native::ActionContext<'_>,
    ) -> Poll<Result<(), ActionError>> {
        if self.reach.is_none() {
            self.reach = Some(std::task::ready!(crate::native::defer_budget(
                PrereqReach::begin_unresolved(
                    reach::ReachArgs {
                        kind: self.kind.clone(),
                        op: Arc::clone(&self.op),
                        anchor: self.tile,
                        radius: self.radius,
                        wait_if_missing: false,
                        target_tile: self.target_tile,
                        reachable_only: true,
                        approach: reach::ApproachMode::Never,
                    },
                    actions,
                    cx
                ),
            ))?);
        }
        let handle = self.reach.as_mut().expect("probe has a reach owner");
        // Keep that owner alive while its content acknowledgement is awaited.
        if handle.inspect(reach::Reach::request_id).unwrap_or(0) != 0 {
            return Poll::Ready(Ok(()));
        }
        match handle.poll(actions, cx, None) {
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok(_)) => Poll::Ready(Err(ActionError::Failed(
                "prerequisite op ended before a click".into(),
            ))),
            Poll::Pending => {
                if handle.inspect(reach::Reach::request_id).unwrap_or(0) == 0 {
                    Poll::Pending
                } else {
                    Poll::Ready(Ok(()))
                }
            }
        }
    }

    pub(crate) fn prereq_send(
        &self,
        cx: &mut crate::native::ActionContext<'_>,
    ) -> Option<(u64, Option<crate::native::InteractionReceipt>)> {
        self.reach.as_ref()?.inspect_in(cx, |reach, cx| {
            let id = reach.request_id();
            (id, cx.interaction_receipt(id).copied())
        })
    }

    pub(crate) fn prereq_revoker(&self) -> Option<crate::native::ActionRevoker> {
        self.reach.as_ref()?.current_revoker()
    }

    fn clear_round(&mut self) {
        self.dialogue_page = None;
        self.reach = None;
        self.wall_fallback_tile = None;
        self.started = false;
        self.round_pick = None;
        self.retargets_left = reach::RETARGET_LIMIT;
        self.round_before = None;
        self.round_deadline = None;
        self.round_accepted = false;
        self.dialogue_started = None;
        self.dialogue_completed = false;
        self.accepted_tick = None;
        self.scene_activity_observed = false;
        self.scene_in_range_at_acceptance = false;
        self.recovery.reset();
    }

    /// Only a reachable match may be clicked: authored reachability, or
    /// unanchored inventory repetition.
    fn strict(&self) -> bool {
        self.reachable_only || (self.tile.is_none() && self.until.is_some())
    }

    /// The loc this round is pinned to: the authored tile, else the chosen one.
    fn pinned_tile(&self) -> Option<WorldTile> {
        self.target_tile.or(self.round_pick)
    }

    fn loc_selector(&self) -> Option<(Option<i32>, Option<&str>, i32)> {
        match &self.kind {
            reach::ReachKind::Loc { id, name } => Some((*id, name.as_deref(), reach::PROBE_RADIUS)),
            reach::ReachKind::Name { name } => Some((None, Some(name.as_ref()), self.radius)),
            _ => None,
        }
    }

    /// While an approach walk runs, switch to a reachable match the chooser now ranks first, within
    /// `reach::RETARGET_STEPS`; bounded per round.
    fn retarget_while_walking(&mut self, cx: &crate::native::ActionContext<'_>) -> bool {
        if self.target_tile.is_some() || self.retargets_left == 0 {
            return false;
        }
        let none = reach::Avoid::default();
        let found = if let Some((id, name, radius)) = self.loc_selector() {
            reach::choose_loc(
                cx,
                id,
                name,
                Some(&self.op),
                reach::Area::new(self.tile, radius),
                None,
                &none,
            )
            .reachable()
            .filter(|loc| Some(loc.tile) != self.round_pick)
            .and_then(|loc| {
                let steps = Target::loc(loc).steps(cx.snapshot())?;
                let current = self.round_pick.and_then(|pick| {
                    reach::choose_loc(
                        cx,
                        id,
                        name,
                        Some(&self.op),
                        reach::Area::new(self.tile, radius),
                        Some(pick),
                        &none,
                    )
                    .reachable()
                    .and_then(|loc| Target::loc(loc).steps(cx.snapshot()))
                });
                current
                    .is_none_or(|current| steps < current)
                    .then_some((steps, Some(loc.tile)))
            })
        } else {
            match &self.kind {
                reach::ReachKind::Npc { id, .. } => reach::choose_npc(
                    cx,
                    *id,
                    Some(&self.op),
                    reach::Area::new(self.tile, self.radius),
                    &none,
                )
                .reachable()
                .and_then(|npc| Target::npc(npc).steps(cx.snapshot()))
                .map(|steps| (steps, None)),
                reach::ReachKind::Ground { id, .. } => reach::choose_ground(
                    cx,
                    *id,
                    None,
                    reach::ground_area(self.tile, self.radius),
                    &none,
                )
                .reachable()
                .and_then(|item| item.steps)
                .map(|steps| (steps, None)),
                _ => None,
            }
        };
        let Some((steps, pick)) = found else {
            return false;
        };
        if steps > reach::RETARGET_STEPS {
            return false;
        }
        self.round_pick = pick;
        self.retargets_left -= 1;
        true
    }

    fn note_dialogue_progress(&mut self, cx: &crate::native::ActionContext<'_>) {
        if self.default_dialogue || self.dialogue.is_none() {
            return;
        }
        let now = cx.active_now();
        let Some(deadline) = self.deadline.filter(|deadline| now <= *deadline) else {
            return;
        };
        let Some(chat) = cx.snapshot().chat_modal() else {
            return;
        };
        let chat = chat.value;
        if chat.root == -1 && chat.continue_component_id == -1 {
            return;
        }
        let page = (
            chat.root,
            chat.continue_component_id != -1,
            api::snapshot::chat_page_fingerprint(
                chat.texts,
                chat.options
                    .iter()
                    .map(|option| (option.component_id, option.text.as_str())),
            ),
        );
        if self.dialogue_page != Some(page) {
            self.dialogue_page = Some(page);
            self.deadline = Some(
                deadline
                    .max(now.saturating_add(self.settle_duration))
                    .min(self.dialogue_cap.expect("armed interact deadline")),
            );
        }
    }

    fn note_until_progress(&mut self, cx: &crate::native::ActionContext<'_>) {
        let Some((id, _)) = self.until else {
            return;
        };
        let Some(count) = inventory_count(cx, id) else {
            return;
        };
        match self.until_progress {
            None => self.until_progress = Some(count),
            Some(best) if count > best => {
                self.until_progress = Some(count);
                let now = cx.active_now();
                if self.deadline.is_some_and(|deadline| now < deadline) {
                    self.deadline = Some(now + self.settle_duration);
                }
            }
            Some(_) => {}
        }
    }

    /// One poll; `adopt` allows one same-poll reentry after a Dialogue begins on a live page.
    fn poll_round(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        adopt: bool,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        self.note_dialogue_progress(&cx.tick.cx);
        self.note_until_progress(&cx.tick.cx);
        let deadline = self.deadline;
        let now = cx.tick.cx.active_now();
        let reached = self.reach.is_none() && until_reached(self.until, &cx.tick.cx);
        if deadline.is_some_and(|deadline| now >= deadline) && !(deadline == Some(now) && reached) {
            return Poll::Ready(Err(ActionError::Failed(Arc::from(
                "interact settle timeout",
            ))));
        }
        if self.default_dialogue && reached {
            return Poll::Ready(Ok(StepOutcome {
                progress: None,
                evidence: cx.tick.cx.evidence(),
                receipt: None,
            }));
        }
        if let Some(handle) = &self.dialogue {
            match poll_dialogue_step(handle, cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
                Poll::Ready(Ok(outcome)) => {
                    self.dialogue = None;
                    self.dialogue_completed = true;
                    if self.until.is_none() {
                        return Poll::Ready(Ok(outcome));
                    }
                    let elapsed = cx.tick.cx.active_now().saturating_sub(
                        self.dialogue_started
                            .take()
                            .expect("active dialogue records its start time when begun"),
                    );
                    self.round_deadline = self
                        .round_deadline
                        .map(|deadline| deadline.saturating_add(elapsed));
                }
            }
        }
        if std::mem::take(&mut self.open_page) {
            // The retry's page is still open after content teleported the player; take the step as
            // accepted, drive the page below, and walk or click only if the round continues.
            let now = cx.tick.cx.active_now();
            self.deadline = Some(now + self.settle_duration);
            self.dialogue_cap =
                Some(now.saturating_add(self.settle_duration.max(Duration::from_secs(120))));
            self.round_accepted = true;
            self.accepted_tick = Some(cx.tick.cx.evidence().tick);
            if let Some((id, _)) = self.until {
                self.round_before = inventory_count(&cx.tick.cx, id);
                self.round_deadline = Some(now + Duration::from_millis(ACTION_ROUND_MS));
            }
        }
        if self.round_accepted && !self.dialogue_completed {
            let options = self.dialogue_options.clone().or_else(|| {
                (self.default_dialogue && dialogue::page_open(&cx.tick.cx))
                    .then(dialogue::DialogueOptions::continue_only)
            });
            if let Some(options) = options {
                self.dialogue = Some(std::task::ready!(crate::native::defer_budget(
                    cx.tick.actions.begin::<dialogue::Dialogue>(
                        dialogue::DialogueArgs {
                            target: dialogue::DialogueTarget::Continuation,
                            options,
                        },
                        &mut cx.tick.cx,
                    ),
                ))?);
                self.dialogue_started = Some(cx.tick.cx.active_now());
                return self.poll_adopted(cx, adopt);
            }
        }
        let deadline = self.deadline;
        let now = cx.tick.cx.active_now();
        let reached = self.reach.is_none() && until_reached(self.until, &cx.tick.cx);
        if deadline.is_some_and(|deadline| now >= deadline) && !(deadline == Some(now) && reached) {
            return Poll::Ready(Err(ActionError::Failed(Arc::from(
                "interact settle timeout",
            ))));
        }
        if reached {
            return Poll::Ready(Ok(StepOutcome {
                progress: None,
                evidence: cx.tick.cx.evidence(),
                receipt: None,
            }));
        }
        if self.round_accepted && !self.dialogue_completed && self.default_dialogue {
            let scene_target = matches!(
                &self.kind,
                reach::ReachKind::Loc { .. }
                    | reach::ReachKind::Npc { .. }
                    | reach::ReachKind::Name { .. }
            );
            self.scene_activity_observed |=
                scene_target && player_activity_after(&cx.tick.cx, self.accepted_tick);
            if !fresh_idle_after(&cx.tick.cx, self.accepted_tick)
                || (scene_target
                    && !self.scene_activity_observed
                    && !self.scene_in_range_at_acceptance)
            {
                return Poll::Pending;
            }
        }
        if self.round_accepted && self.until.is_none() {
            return Poll::Ready(Ok(StepOutcome {
                progress: None,
                evidence: cx.tick.cx.evidence(),
                receipt: None,
            }));
        }
        let available = reach::target_available(
            &cx.tick.cx,
            &self.kind,
            &self.op,
            self.radius,
            self.tile,
            self.target_tile,
            self.approach,
        ) && (!matches!(self.kind, reach::ReachKind::Ground { .. })
            || cx.tick.cx.snapshot().inventory().is_some());
        if self.round_accepted {
            let (id, _) = self
                .until
                .expect("accepted round without an until condition returns above");
            let Some(count) = inventory_count(&cx.tick.cx, id) else {
                return Poll::Pending;
            };
            let grew = self.round_before.is_some_and(|before| count > before);
            if grew {
                self.round_deadline =
                    Some(cx.tick.cx.active_now() + Duration::from_millis(ACTION_ROUND_MS));
            }
            if primary_animation_active(&cx.tick.cx) {
                return Poll::Pending;
            }
            if !grew
                && self
                    .round_deadline
                    .is_none_or(|deadline| cx.tick.cx.active_now() < deadline)
            {
                return Poll::Pending;
            }
            self.clear_round();
        }
        if let Some(handle) = &mut self.walk {
            match handle.poll(cx.tick.actions, &mut cx.tick.cx, cx.tick.state) {
                Poll::Pending => {
                    if !self.retarget_while_walking(&cx.tick.cx) {
                        return Poll::Pending;
                    }
                    // Dropping the handle revokes the approach walk.
                    self.walk = None;
                    self.wall_fallback_tile = None;
                    self.recovery.reset();
                }
                Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
                Poll::Ready(Ok(receipt)) => {
                    self.walk = None;
                    // A recoverable end sends the next attempt, a fresh plan or the wall tile's
                    // probe, from the approach below on a later observed tick.
                    std::task::ready!(settle_wall_approach_walk(
                        &mut self.recovery,
                        receipt,
                        self.wall_fallback_tile,
                        &cx.tick.cx,
                    ))?;
                    self.wall_fallback_tile = None;
                }
            }
        }
        if !self.started {
            if let Some(predicate) = &self.wait_until {
                let deadline = *self.deadline.get_or_insert(now + self.settle_duration);
                self.dialogue_cap.get_or_insert(deadline);
                let pred = PredicateContext {
                    cx: &cx.tick.cx,
                    pairs: cx.tick.pairs,
                    quests: cx.quests,
                    progress: cx.progress,
                    required_after: cx.required_after,
                    chat_since: 0,
                    outcome: None,
                };
                if predicate.evaluate(&pred) != Truth::True {
                    return Poll::Pending;
                }
            }
        }
        if !self.started {
            // An approach-trigger loc is clicked from range: walk only outside the engine's
            // approach range. With both an approach and an operate script the stand rule holds.
            let ap_loc = (self.approach != reach::ApproachMode::Never)
                .then(|| self.loc_selector())
                .flatten()
                .and_then(|(id, name, radius)| {
                    let none = reach::Avoid::default();
                    let area =
                        reach::loc_area(self.tile, radius, self.pinned_tile(), self.approach);
                    let choose = |pinned| {
                        reach::choose_loc(
                            &cx.tick.cx,
                            id,
                            name,
                            Some(&self.op),
                            area,
                            pinned,
                            &none,
                        )
                    };
                    let mut pick = choose(self.pinned_tile());
                    if matches!(pick, reach::Pick::None) && self.target_tile.is_none() {
                        pick = choose(None);
                    }
                    let serve =
                        Serve::of(self.approach, !matches!(pick, reach::Pick::Unreachable(_)));
                    pick.any()
                        .filter(|_| matches!(serve, Serve::Range(_)))
                        .map(|loc| {
                            (
                                loc.tile,
                                Target::loc(loc).walk(
                                    cx.tick.cx.snapshot(),
                                    serve,
                                    cx.required_after,
                                ),
                            )
                        })
                });
            if let Some((tile, approach)) = ap_loc {
                if self.target_tile.is_none() {
                    self.round_pick = Some(tile);
                }
                self.wall_fallback_tile = None;
                if let Some(approach) = approach {
                    self.walk = Some(std::task::ready!(begin_approach_walk(
                        &mut self.recovery,
                        approach.request,
                        cx,
                    ))?);
                    return Poll::Pending;
                }
                self.recovery.reset();
            } else if let (Some(anchor), Some((id, name, radius))) =
                (self.tile, self.loc_selector())
            {
                let none = reach::Avoid::default();
                let area = reach::Area::new(Some(anchor), radius);
                let choose = |pinned| {
                    reach::choose_loc(&cx.tick.cx, id, name, Some(&self.op), area, pinned, &none)
                };
                let mut pick = choose(self.pinned_tile());
                if matches!(pick, reach::Pick::None) && self.target_tile.is_none() {
                    // The round's fungible pick is gone: choose again.
                    pick = choose(None);
                }
                let locally_reachable = pick.reachable().is_some();
                let chosen = pick.select(self.reachable_only).map(|loc| {
                    (
                        loc.tile,
                        loc_needs_approach(
                            &cx.tick.cx,
                            loc,
                            locally_reachable,
                            self.settle_duration,
                        )
                        .then(|| {
                            Target::loc(loc).walk(
                                cx.tick.cx.snapshot(),
                                Serve::Stand {
                                    reachable: locally_reachable,
                                },
                                cx.required_after,
                            )
                        })
                        .flatten(),
                    )
                });
                if let Some((tile, approach)) = chosen {
                    if self.target_tile.is_none() {
                        self.round_pick = Some(tile);
                    }
                    if let Some(approach) = approach {
                        self.wall_fallback_tile = approach.wall_fallback;
                        self.walk = Some(std::task::ready!(begin_wall_approach_walk(
                            &mut self.recovery,
                            approach.request,
                            approach.wall_fallback,
                            cx,
                        ))?);
                        return Poll::Pending;
                    }
                    self.wall_fallback_tile = None;
                    self.recovery.reset();
                }
            }
            if let Some(tile) = self
                .tile
                .filter(|_| !available || matches!(self.kind, reach::ReachKind::Held { .. }))
            {
                let here = cx
                    .tick
                    .cx
                    .snapshot()
                    .local_player()
                    .map(|player| player.value.player.network);
                if !here.is_some_and(|here| reach::within(here, tile, self.radius)) {
                    let mut request = reach::walk_request(
                        tile,
                        self.radius.max(1) as u16,
                        None,
                        cx.required_after,
                    );
                    if self.loc_selector().is_some() {
                        // The unseen loc has no interaction geometry yet, so accept any
                        // standable tile in its anchor area before the live approach.
                        request.arrival = nav_planner::contract::ArrivalKind::Area;
                    }
                    self.wall_fallback_tile = None;
                    self.walk = Some(std::task::ready!(begin_approach_walk(
                        &mut self.recovery,
                        request,
                        cx,
                    ))?);
                    return Poll::Pending;
                }
            }
        }
        if self.deadline.is_none() {
            if available || !self.wait_if_missing {
                self.deadline = Some(cx.tick.cx.active_now() + self.settle_duration);
                self.dialogue_cap = Some(
                    cx.tick
                        .cx
                        .active_now()
                        .saturating_add(self.settle_duration.max(Duration::from_secs(120))),
                );
                self.missing_deadline = None;
                self.waiting = None;
            } else {
                self.waiting = Some(match &self.kind {
                    reach::ReachKind::Ground { id, .. } => {
                        match (
                            cx.tick.cx.snapshot().ground_items(),
                            cx.tick.cx.snapshot().inventory(),
                        ) {
                            (Some(rows), Some(_))
                                if !rows.value.iter().any(|row| row.def.id == *id) =>
                            {
                                "Waiting for ground spawn"
                            }
                            (Some(_), Some(_)) => "Waiting for ground target in reach",
                            _ => "Waiting for ground observation",
                        }
                    }
                    _ => "Waiting for target",
                });
                let deadline = self
                    .missing_deadline
                    .get_or_insert(cx.tick.cx.active_now() + Duration::from_secs(120));
                if cx.tick.cx.active_now() >= *deadline {
                    let (reason, name) = self
                        .waiting_for()
                        .map(|(reason, name)| (reason, name.as_ref()))
                        .unwrap_or(("Waiting for target", "target"));
                    return Poll::Ready(Err(ActionError::Unavailable(Arc::from(format!(
                        "{reason}: {name} (120s limit)"
                    )))));
                }
            }
        }
        if !self.started {
            if let Some((id, _)) = self.until {
                let Some(count) = inventory_count(&cx.tick.cx, id) else {
                    return Poll::Pending;
                };
                self.round_before = Some(count);
            }
            self.reach = Some(std::task::ready!(crate::native::defer_budget(
                PrereqReach::begin(
                    reach::ReachArgs {
                        kind: self.kind.clone(),
                        op: Arc::clone(&self.op),
                        anchor: self.tile,
                        radius: self.radius,
                        wait_if_missing: self.wait_if_missing,
                        target_tile: self.pinned_tile(),
                        reachable_only: self.strict(),
                        approach: self.approach,
                    },
                    cx.tick.actions,
                    &mut cx.tick.cx,
                ),
            ))?);
            self.started = true;
            return Poll::Pending;
        }
        if let Some(handle) = &mut self.reach {
            if until_reached(self.until, &cx.tick.cx)
                && handle
                    .inspect_in(&mut cx.tick.cx, |reach, cx| {
                        let id = reach.request_id();
                        id != 0
                            && matches!(
                                cx.interaction_dispatch(id),
                                crate::native::InteractionDispatch::Unsent
                            )
                    })
                    .unwrap_or(false)
            {
                if cx.tick.cx.after_hold() == crate::native::AfterHold::Settling {
                    return Poll::Pending;
                }
                self.reach = None;
                return Poll::Ready(Ok(StepOutcome {
                    progress: None,
                    evidence: cx.tick.cx.evidence(),
                    receipt: None,
                }));
            }
            // An adjacent instant op can transform or teleport before the receipt, so range is also
            // proven on the snapshot that chose the click.
            let in_range_at_click = handle
                .inspect(reach::Reach::in_range_at_click)
                .unwrap_or(false);
            match handle.poll(cx.tick.actions, &mut cx.tick.cx, cx.tick.state) {
                Poll::Pending => Poll::Pending,
                Poll::Ready(Ok(false)) => Poll::Ready(Err(ActionError::Failed(Arc::from(
                    "interact target not reached",
                )))),
                Poll::Ready(Ok(true)) => {
                    self.reach = None;
                    self.round_accepted = true;
                    self.accepted_tick = Some(cx.tick.cx.evidence().tick);
                    self.scene_in_range_at_acceptance = in_range_at_click
                        || scene_target_within_interaction_range(
                            &cx.tick.cx,
                            &self.kind,
                            Some(&self.op),
                            self.radius,
                            self.pinned_tile(),
                            self.strict(),
                        );
                    if self.until.is_some() {
                        self.round_deadline =
                            Some(cx.tick.cx.active_now() + Duration::from_millis(ACTION_ROUND_MS));
                    }
                    if self.default_dialogue && until_reached(self.until, &cx.tick.cx) {
                        return Poll::Ready(Ok(StepOutcome {
                            progress: None,
                            evidence: cx.tick.cx.evidence(),
                            receipt: None,
                        }));
                    }
                    if let Some(options) = &self.dialogue_options {
                        self.dialogue = Some(std::task::ready!(crate::native::defer_budget(
                            cx.tick.actions.begin::<dialogue::Dialogue>(
                                dialogue::DialogueArgs {
                                    target: dialogue::DialogueTarget::Continuation,
                                    options: options.clone(),
                                },
                                &mut cx.tick.cx,
                            ),
                        ))?);
                        self.dialogue_started = Some(cx.tick.cx.active_now());
                        self.poll_adopted(cx, adopt)
                    } else if self.until.is_some() || self.default_dialogue {
                        Poll::Pending
                    } else {
                        Poll::Ready(Ok(StepOutcome {
                            progress: None,
                            evidence: cx.tick.cx.evidence(),
                            receipt: None,
                        }))
                    }
                }
                Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            }
        } else {
            Poll::Ready(Ok(StepOutcome {
                progress: None,
                evidence: cx.tick.cx.evidence(),
                receipt: None,
            }))
        }
    }

    /// A Dialogue just begun on this poll drives a page that is already up
    /// on the same tick unless its begin spent the event.
    fn poll_adopted(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        adopt: bool,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        if adopt && cx.tick.cx.may_continue_this_tick() {
            return self.poll_round(cx, false);
        }
        Poll::Pending
    }
}
impl StepRun for InteractRun {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        self.poll_round(cx, true)
    }
    fn cancel(&mut self, _actions: &mut NativeActions) {
        self.walk = None;
        self.reach = None;
        self.dialogue = None;
    }
    fn waiting_for(&self) -> Option<(&'static str, &Arc<str>)> {
        let name = match &self.kind {
            reach::ReachKind::Ground { obj, .. } | reach::ReachKind::Held { obj, .. } => obj,
            reach::ReachKind::Npc { name, .. } | reach::ReachKind::Name { name } => name,
            reach::ReachKind::Loc { name, .. } => name.as_ref()?,
        };
        Some((self.waiting?, name))
    }
}

/// One placed NPC identity or fungible alternatives, as in combat targets.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(untagged)]
enum UseOnNpc {
    One(String),
    Many(Vec<String>),
}

/// Exactly one selected target for a held-item operation.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct UseOnTarget {
    /// Symbolic NPC config name or alternatives; exactly one selector is required.
    #[serde(default)]
    npc: Option<UseOnNpc>,
    /// Symbolic location config name; exactly one target selector is required.
    #[serde(default)]
    loc: Option<String>,
    /// Symbolic item config name; exactly one target selector is required.
    #[serde(default)]
    item: Option<String>,
    /// Selected ground-item config. This target is distinct from a held item.
    #[serde(default)]
    ground: Option<String>,
    /// Exact target tile (a ground item or one loc); without it a loc is the nearest match within
    /// `radius`. Refused with an NPC or inventory target.
    #[serde(default)]
    tile: Option<[i32; 3]>,
    /// Provenance for an explicit target tile.
    #[serde(default)]
    source: Option<String>,
}

/// Inventory count goal used by interact and use-on repetition.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(crate) struct UseOnUntil {
    /// Symbolic item config name whose count ends repetition.
    obj: String,
    /// Fixed or journal-count-backed quantity to reach.
    qty: s2::QuantityDocument,
}

fn compile_until(
    args: Option<UseOnUntil>,
    cx: &CompileContext<'_>,
) -> Result<Option<(i32, s2::QuantityPlan)>, CompileError> {
    args.map(|until| {
        if matches!(&until.qty, s2::QuantityDocument::Fixed(qty) if *qty < 1) {
            return Err(CompileError::code("invalid-args"));
        }
        Ok((
            resolve_obj(cx, &until.obj)?,
            s2::compile_quantity(until.qty, cx)?,
        ))
    })
    .transpose()
}

fn begin_until(
    until: Option<&(i32, s2::QuantityPlan)>,
    cx: &StepContext<'_, '_>,
) -> Result<Option<(i32, i32)>, ActionError> {
    until
        .map(|(id, qty)| {
            qty.evaluate_step(cx)
                .map(|qty| (*id, qty))
                .ok_or_else(|| ActionError::Unavailable(Arc::from("until quantity unavailable")))
        })
        .transpose()
}

fn inventory_count(cx: &crate::native::ActionContext<'_>, id: i32) -> Option<i32> {
    cx.snapshot().inventory().map(|inventory| {
        inventory
            .value
            .iter()
            .filter(|row| row.def.id == id)
            .fold(0i32, |total, row| total.saturating_add(row.count.max(0)))
    })
}

fn until_reached(until: Option<(i32, i32)>, cx: &crate::native::ActionContext<'_>) -> bool {
    until.is_some_and(|(id, qty)| inventory_count(cx, id).is_some_and(|count| count >= qty))
}

fn primary_animation_active(cx: &crate::native::ActionContext<'_>) -> bool {
    cx.snapshot()
        .local_player()
        .is_some_and(|player| player.value.player.actor.animation >= 0)
}

/// Moving or primary-animation activity observed after acceptance satisfies the
/// scene-effect gate for targets not already within interaction range.
fn player_activity_after(
    cx: &crate::native::ActionContext<'_>,
    accepted_tick: Option<u64>,
) -> bool {
    accepted_tick.is_some_and(|tick| cx.evidence().tick > tick)
        && cx.snapshot().local_player().is_some_and(|player| {
            let actor = &player.value.player.actor;
            actor.moving || actor.animation >= 0
        })
}

fn fresh_idle_after(cx: &crate::native::ActionContext<'_>, accepted_tick: Option<u64>) -> bool {
    accepted_tick.is_some_and(|tick| cx.evidence().tick > tick)
        && cx.snapshot().local_player().is_some_and(|player| {
            let actor = &player.value.player.actor;
            !actor.moving && actor.animation < 0
        })
}
fn loc_within_interaction_range(
    cx: &crate::native::ActionContext<'_>,
    id: Option<i32>,
    name: Option<&str>,
    op: Option<&str>,
    radius: i32,
    target_tile: Option<WorldTile>,
    reachable_only: bool,
) -> bool {
    reach::choose_loc(
        cx,
        id,
        name,
        op,
        reach::Area::new(None, radius),
        target_tile,
        &reach::Avoid::default(),
    )
    .select(reachable_only)
    .is_some_and(|loc| Target::loc(loc).operable(cx.snapshot()))
}

/// The chosen NPC is operable now: beside its footprint, across no wall.
fn npc_within_interaction_range(
    cx: &crate::native::ActionContext<'_>,
    id: i32,
    op: Option<&str>,
    radius: i32,
) -> bool {
    reach::choose_npc(
        cx,
        id,
        op,
        reach::Area::new(None, radius),
        &reach::Avoid::default(),
    )
    .any()
    .is_some_and(|npc| Target::npc(npc).operable(cx.snapshot()))
}

fn scene_target_within_interaction_range(
    cx: &crate::native::ActionContext<'_>,
    kind: &reach::ReachKind,
    op: Option<&str>,
    radius: i32,
    target_tile: Option<WorldTile>,
    reachable_only: bool,
) -> bool {
    match kind {
        reach::ReachKind::Npc { id, .. } => npc_within_interaction_range(cx, *id, op, radius),
        reach::ReachKind::Loc { id, name } => loc_within_interaction_range(
            cx,
            *id,
            name.as_deref(),
            op,
            if id.is_some() {
                reach::PROBE_RADIUS
            } else {
                radius
            },
            target_tile,
            reachable_only,
        ),
        reach::ReachKind::Name { name } => loc_within_interaction_range(
            cx,
            None,
            Some(name),
            op,
            radius,
            target_tile,
            reachable_only,
        ),
        reach::ReachKind::Ground { .. } | reach::ReachKind::Held { .. } => false,
    }
}

fn use_on_target_within_interaction_range(
    cx: &crate::native::ActionContext<'_>,
    kind: &str,
    target_id: i32,
    radius: i32,
    target_tile: Option<WorldTile>,
) -> bool {
    match kind {
        "loc" => loc_within_interaction_range(
            cx,
            Some(target_id),
            None,
            None,
            radius,
            target_tile,
            false,
        ),
        "npc" => npc_within_interaction_range(cx, target_id, None, radius),
        _ => false,
    }
}

/// Use a selected held item on one target, with optional observed settlement.
#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct UseOnArgs {
    /// Symbolic item config name used on the target.
    item: String,
    /// NPC, location, or item target; exactly one is required.
    target: UseOnTarget,
    /// Optional approach anchor; matches are chosen inside anchor ± max(radius, 10), nearest by
    /// walking distance. Reachable NPCs are used directly, unreachable ones are approached with
    /// nav, and "I can't reach that!" re-picks at once.
    #[serde(default)]
    anchor: Option<AnchorArg>,
    /// Maximum interaction distance; 0 or omitted means 1 tile.
    #[serde(default)]
    radius: i32,
    /// Optional symbolic product item expected from the action.
    #[serde(default)]
    product: Option<String>,
    /// Optional settle-window override in milliseconds; must be at least 1.
    #[serde(default)]
    #[cfg_attr(feature = "path-schema", schemars(range(min = 1)))]
    settle_ms: Option<u64>,
    /// Optional repeated-use goal, measured by an item count.
    #[serde(default)]
    until: Option<UseOnUntil>,
    /// Optional predicate that can end the repeated use-on attempt.
    #[serde(default)]
    no_product: Option<PredicateDocument>,
    /// Dialogue policy. Omitted drains optional chat and scroll/book pages without answering menus,
    /// and `until` then completes immediately. `settle_ms` bounds the step while a page is open and
    /// is not extended by draining; explicit forms require a page after each accepted round, and
    /// the none mode never touches dialogue.
    #[serde(default)]
    dialogue: Option<DialogueDocument>,
}

pub(super) fn compile_use_on(
    arg: UseOnArgs,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn StepPlan>, CompileError> {
    if [
        arg.target.npc.is_some(),
        arg.target.loc.is_some(),
        arg.target.item.is_some(),
        arg.target.ground.is_some(),
    ]
    .into_iter()
    .filter(|set| *set)
    .count()
        != 1
        || arg.settle_ms == Some(0)
    {
        return Err(CompileError::code("invalid-args"));
    }
    let target_tile = if let Some(tile) = arg.target.tile {
        if arg.target.ground.is_none() && arg.target.loc.is_none() {
            return Err(CompileError::code("invalid-args"));
        }
        anchor_tile(Some(&AnchorArg {
            tile,
            source: arg.target.source.clone().unwrap_or_default(),
        }))?
    } else {
        None
    };
    let item_id = resolve_obj(cx, &arg.item)?;
    let item_name = cx
        .selected
        .item_by_alias(&arg.item)
        .and_then(|row| row.name.as_deref())
        .ok_or_else(|| CompileError::code("unresolved-obj").with_detail(arg.item.as_str()))?;
    let ResolvedUseOnTarget {
        kind,
        id: target_id,
        name: target_name,
        npc_ids,
    } = resolve_use_on_target(&arg.target, cx)?;
    // An item used on a target with an approach script is served from the approach range, so it
    // needs no stand; alternatives of several NPCs keep the stand rule.
    let approach = match (kind, &arg.target.npc) {
        ("loc", _) => arg
            .target
            .loc
            .as_deref()
            .and_then(|loc| cx.selected.loc_by_config(loc))
            .map(|row| row.approach_use()),
        ("npc", Some(UseOnNpc::One(name))) => cx
            .selected
            .npc_by_config(name)
            .map(|row| row.approach_use()),
        ("npc", Some(UseOnNpc::Many(names))) if npc_ids.is_none() => names
            .first()
            .and_then(|name| cx.selected.npc_by_config(name))
            .map(|row| row.approach_use()),
        _ => None,
    }
    .unwrap_or_default();
    let tile = anchor_tile(arg.anchor.as_ref())?;
    let product = arg
        .product
        .as_deref()
        .map(|name| resolve_obj(cx, name))
        .transpose()?;
    let until = compile_until(arg.until, cx)?;
    let no_product = arg
        .no_product
        .as_ref()
        .map(|predicate| compile_predicate(predicate, cx))
        .transpose()?;
    Ok(Arc::new(UseOnPlan {
        item: Arc::from(item_name),
        item_id,
        kind: Arc::from(kind),
        target_id,
        npc_ids,
        target_name: Some(target_name),
        product,
        until,
        no_product,
        tile,
        radius: arg.radius.max(1),
        settle_ms: arg.settle_ms,
        target_tile,
        default_dialogue: arg.dialogue.is_none(),
        dialogue_options: compile_dialogue(arg.dialogue)?,
        approach,
        cast: None,
    }))
}

/// A compiled `use_on` or `cast` target: its scene or pack kind, config id,
/// display name, and the extra NPC ids of a fungible NPC list.
struct ResolvedUseOnTarget {
    kind: &'static str,
    id: i32,
    name: Arc<str>,
    npc_ids: Option<Arc<[i32]>>,
}

fn resolve_use_on_target(
    target: &UseOnTarget,
    cx: &CompileContext<'_>,
) -> Result<ResolvedUseOnTarget, CompileError> {
    let npc_names = target.npc.as_ref().map(|npc| match npc {
        UseOnNpc::One(name) => std::slice::from_ref(name),
        UseOnNpc::Many(names) => names.as_slice(),
    });
    if npc_names.is_some_and(|names| names.is_empty()) {
        return Err(CompileError::code("invalid-args"));
    }
    let npc_ids = npc_names
        .filter(|names| names.len() > 1)
        .map(|names| {
            names
                .iter()
                .map(|name| resolve_npc(cx, name))
                .collect::<Result<Arc<[i32]>, _>>()
        })
        .transpose()?;
    let (kind, id, name) = if let Some(npc) = npc_names.map(|names| &names[0]) {
        let id = resolve_npc(cx, npc)?;
        let name = cx
            .selected
            .npc_by_config(npc)
            .and_then(|row| row.display.as_deref())
            .ok_or_else(|| CompileError::code("unresolved-npc").with_detail(npc.as_str()))?;
        ("npc", id, Arc::<str>::from(name))
    } else if let Some(loc) = &target.loc {
        let id = resolve_loc(cx, loc)?;
        let name = cx
            .selected
            .loc_by_config(loc)
            .and_then(|row| row.display.as_deref())
            .ok_or_else(|| CompileError::code("unresolved-loc").with_detail(loc.as_str()))?;
        ("loc", id, Arc::<str>::from(name))
    } else if let Some(item) = &target.item {
        let id = resolve_obj(cx, item)?;
        let name = cx
            .selected
            .item_by_alias(item)
            .and_then(|row| row.name.as_deref())
            .ok_or_else(|| CompileError::code("unresolved-obj").with_detail(item.as_str()))?;
        ("item", id, Arc::<str>::from(name))
    } else if let Some(ground) = &target.ground {
        let id = resolve_obj(cx, ground)?;
        let name = cx
            .selected
            .item_by_alias(ground)
            .and_then(|row| row.name.as_deref())
            .ok_or_else(|| CompileError::code("unresolved-obj").with_detail(ground.as_str()))?;
        ("obj", id, Arc::<str>::from(name))
    } else {
        return Err(CompileError::code("invalid-args"));
    };
    Ok(ResolvedUseOnTarget {
        kind,
        id,
        name,
        npc_ids,
    })
}

struct UseOnPlan {
    item: Arc<str>,
    item_id: i32,
    target_id: i32,
    npc_ids: Option<Arc<[i32]>>,
    product: Option<i32>,
    until: Option<(i32, s2::QuantityPlan)>,
    no_product: Option<Arc<dyn PredicatePlan>>,
    kind: Arc<str>,
    target_name: Option<Arc<str>>,
    tile: Option<WorldTile>,
    radius: i32,
    settle_ms: Option<u64>,
    target_tile: Option<WorldTile>,
    default_dialogue: bool,
    dialogue_options: Option<dialogue::DialogueOptions>,
    approach: reach::ApproachMode,
    /// The spell cast onto the target; `None` uses the held `item`.
    cast: Option<Arc<crate::cast::CastSource>>,
}
impl StepPlan for UseOnPlan {
    fn anchor(&self) -> Option<WorldTile> {
        self.tile
    }
    fn begin(&self, cx: &mut StepContext<'_, '_>) -> Result<Box<dyn StepRun>, ActionError> {
        let until = begin_until(self.until.as_ref(), cx)?;
        Ok(Box::new(UseOnRun {
            item: Arc::clone(&self.item),
            item_id: self.item_id,
            target_id: self.target_id,
            npc_ids: self.npc_ids.clone(),
            product: self.product,
            until,
            until_progress: None,
            no_product: self.no_product.clone(),
            kind: Arc::clone(&self.kind),
            target_name: self.target_name.clone(),
            tile: self.tile,
            radius: self.radius,
            deadline: None,
            settle_duration: Duration::from_millis(self.settle_ms.unwrap_or(20_000)),
            walk: None,
            recovery: ApproachRecovery::default(),
            wall_fallback_tile: None,
            interaction: None,
            round_before: None,
            round_deadline: None,
            accepted: false,
            chat_since: 0,
            target_tile: self.target_tile,
            anchored_stand_arrived: false,
            default_dialogue: self.default_dialogue,
            dialogue_options: self.dialogue_options.clone(),
            dialogue: None,
            dialogue_started: None,
            dialogue_completed: false,
            accepted_tick: None,
            scene_activity_observed: false,
            scene_in_range_at_dispatch: false,
            scene_in_range_at_acceptance: false,
            avoid: reach::Avoid::default(),
            chase: None,
            chase_rewalks: CHASE_REWALKS,
            anchor_walk: false,
            retargets_left: reach::RETARGET_LIMIT,
            dispatched: None,
            approach: self.approach,
            approach_dispatched: false,
            cast: self.cast.clone(),
        }))
    }
    fn settle_timeout(&self) -> Duration {
        Duration::from_millis(self.settle_ms.unwrap_or(20_000))
    }
}

struct UseOnRun {
    item: Arc<str>,
    item_id: i32,
    target_id: i32,
    npc_ids: Option<Arc<[i32]>>,
    product: Option<i32>,
    until: Option<(i32, i32)>,
    until_progress: Option<i32>,
    no_product: Option<Arc<dyn PredicatePlan>>,
    kind: Arc<str>,
    target_name: Option<Arc<str>>,
    tile: Option<WorldTile>,
    radius: i32,
    deadline: Option<Duration>,
    settle_duration: Duration,
    walk: Option<PrereqWalk>,
    recovery: ApproachRecovery,
    /// The alternate wall-side tile selected for the approach, retained across retries.
    wall_fallback_tile: Option<WorldTile>,
    interaction: Option<ActionHandle<UseOnAction>>,
    accepted: bool,
    round_before: Option<i32>,
    round_deadline: Option<Duration>,
    chat_since: i32,
    target_tile: Option<WorldTile>,
    /// Retained across retries so only the initial approach can defer the deadline.
    anchored_stand_arrived: bool,
    default_dialogue: bool,
    dialogue_options: Option<dialogue::DialogueOptions>,
    /// The spell cast onto the target; `None` uses the held `item`.
    cast: Option<Arc<crate::cast::CastSource>>,
    dialogue: Option<ActionHandle<dialogue::Dialogue>>,
    dialogue_started: Option<Duration>,
    dialogue_completed: bool,
    accepted_tick: Option<u64>,
    scene_activity_observed: bool,
    scene_in_range_at_dispatch: bool,
    scene_in_range_at_acceptance: bool,
    /// Targets that answered "I can't reach that!", briefly skipped.
    avoid: reach::Avoid,
    /// The chased NPC index and the walk goal.
    chase: Option<(usize, WorldTile)>,
    chase_rewalks: u8,
    /// The current walk is the fallback walk to the authored anchor.
    anchor_walk: bool,
    retargets_left: u8,
    /// The fungible target of the last dispatch, for "I can't reach that!".
    dispatched: Option<reach::AvoidKey>,
    /// Whether the item use's approach trigger serves it from range.
    approach: reach::ApproachMode,
    /// The last dispatch was inside the approach range with line of sight.
    approach_dispatched: bool,
}

/// Re-picks and re-walks allowed before a chase walk must run to completion.
const CHASE_REWALKS: u8 = 6;

impl UseOnRun {
    fn matches_npc(&self, npc: &api::snapshot::NpcView) -> bool {
        npc.r#type.is_some_and(|id| {
            self.npc_ids
                .as_ref()
                .map_or(id == self.target_id as usize, |ids| {
                    ids.contains(&(id as i32))
                })
        })
    }

    fn choose_npc<'a>(
        &self,
        cx: &'a crate::native::ActionContext<'_>,
        avoid: &reach::Avoid,
    ) -> reach::Pick<&'a api::snapshot::NpcView> {
        reach::choose_npc_sticky(cx, self.area(), avoid, |npc| self.matches_npc(npc))
    }

    fn clear_round(&mut self) {
        self.interaction = None;
        self.wall_fallback_tile = None;
        self.accepted = false;
        self.round_before = None;
        self.round_deadline = None;
        self.dialogue = None;
        self.dialogue_started = None;
        self.dialogue_completed = false;
        self.accepted_tick = None;
        self.scene_activity_observed = false;
        self.scene_in_range_at_dispatch = false;
        self.scene_in_range_at_acceptance = false;
        self.recovery.reset();
        self.dispatched = None;
        self.approach_dispatched = false;
    }

    /// The chooser's area; a loc pinned to an exact tile is chosen anywhere within the probe
    /// radius, not only within `radius` of the player.
    fn area(&self) -> reach::Area {
        let radius = if self.kind.as_ref() == "loc" && self.target_tile.is_some() {
            self.radius.max(reach::PROBE_RADIUS)
        } else {
            self.radius
        };
        reach::Area::new(self.tile, radius)
    }

    /// Re-read a chased unreachable NPC each tick; when any match becomes reachable or the chased
    /// NPC leaves, end the walk so the chooser picks again. Re-picks spend `chase_rewalks`.
    fn chase_needs_repick(&mut self, cx: &crate::native::ActionContext<'_>) -> bool {
        let Some((index, goal)) = self.chase else {
            return false;
        };
        let avoid = self.avoid.at(cx.evidence().tick);
        if self.choose_npc(cx, &avoid).reachable().is_some() {
            return true;
        }
        let Some(npcs) = cx.snapshot().npcs() else {
            return false;
        };
        let Some(npc) = npcs
            .value
            .iter()
            .find(|npc| npc.index == index && self.matches_npc(npc))
        else {
            if self.chase_rewalks == 0 {
                return false;
            }
            self.chase_rewalks -= 1;
            return true;
        };
        let needs = !self
            .area()
            .contains(npc.network, reach::npc_distance(cx, npc))
            || !reach::within(npc.network, goal, 1);
        if needs {
            if self.chase_rewalks == 0 {
                return false;
            }
            self.chase_rewalks -= 1;
            return true;
        }
        false
    }

    /// Refresh the settle deadline whenever an `until` loop makes strict
    /// high-water-mark progress toward its target item count.
    fn note_until_progress(&mut self, cx: &crate::native::ActionContext<'_>) {
        let Some((id, _)) = self.until else {
            return;
        };
        let Some(count) = inventory_count(cx, id) else {
            return;
        };
        match self.until_progress {
            None => {
                self.until_progress = Some(count);
            }
            Some(best) if count > best => {
                self.until_progress = Some(count);
                let now = cx.active_now();
                if self.deadline.is_some_and(|deadline| now < deadline) {
                    self.deadline = Some(now + self.settle_duration);
                }
            }
            Some(_) => {}
        }
    }

    /// A reachable fungible match met during the anchor walk replaces it.
    fn retarget_anchor_walk(&mut self, cx: &crate::native::ActionContext<'_>) -> bool {
        if !self.anchor_walk || self.retargets_left == 0 || self.target_tile.is_some() {
            return false;
        }
        let avoid = self.avoid.at(cx.evidence().tick);
        let steps = match self.kind.as_ref() {
            "npc" => self
                .choose_npc(cx, &avoid)
                .reachable()
                .and_then(|npc| Target::npc(npc).steps(cx.snapshot())),
            "obj" => reach::choose_ground(cx, self.target_id, None, self.area(), &avoid)
                .reachable()
                .and_then(|item| item.steps),
            _ => None,
        };
        if steps.is_some_and(|steps| steps <= reach::RETARGET_STEPS) {
            self.retargets_left -= 1;
            return true;
        }
        false
    }
}

impl UseOnRun {
    /// Whether the accepted round's own goal is met: the `until` count is
    /// reached, or the observed item count rose past the round's start.
    fn round_goal_met(&self, cx: &crate::native::ActionContext<'_>) -> bool {
        if until_reached(self.until, cx) {
            return true;
        }
        let observed_id = self.until.map(|(id, _)| id).or(self.product);
        match (observed_id, self.round_before) {
            (Some(id), Some(before)) => inventory_count(cx, id).is_some_and(|count| count > before),
            // Nothing observable to wait for: the round ends on acceptance.
            _ => true,
        }
    }

    /// Whether the step's goal is met with no use of ours behind it; checked when the host dropped
    /// the request unsent. An `until` step needs its count, a product step a count rise.
    fn goal_met_without_a_use(&self, cx: &crate::native::ActionContext<'_>) -> bool {
        if self.until.is_some() {
            return until_reached(self.until, cx);
        }
        match (self.product, self.round_before) {
            (Some(id), Some(before)) => inventory_count(cx, id).is_some_and(|count| count > before),
            _ => false,
        }
    }

    /// An accepted round with no live handle that a guardian hold interrupted: after one observed
    /// tick, and only if the goal is still unmet, the round starts over once (`clear_round`).
    fn resume_after_hold(&mut self, cx: &mut crate::native::ActionContext<'_>) -> Poll<()> {
        use crate::native::{log_hold_resume, AfterHold, HoldResume};
        if !self.accepted || self.dialogue.is_some() {
            return Poll::Ready(());
        }
        match cx.after_hold() {
            AfterHold::Settling => return Poll::Pending,
            AfterHold::Resume => {}
            AfterHold::None => return Poll::Ready(()),
        }
        if !cx.take_hold_resume() {
            return Poll::Ready(());
        }
        if self.round_goal_met(cx) {
            log_hold_resume(
                "use-on step",
                HoldResume::Kept("the round's goal is already met"),
            );
        } else {
            self.clear_round();
            log_hold_resume("use-on step", HoldResume::Reissued("use-on request"));
        }
        Poll::Ready(())
    }
}

/// Control-flow decision for one pass of [`UseOnRun::begin_use_on_interaction`].
enum UseOnLoopStep {
    Continue,
    Return(Poll<Result<StepOutcome, ActionError>>),
}

/// Target location, scene/inventory handle, and resolved display name for `UseOn`.
struct SelectedUseOnTarget {
    tile: WorldTile,
    index: Option<i32>,
    target_item_slot: Option<i32>,
    target_name: Option<String>,
    dispatched: Option<reach::AvoidKey>,
}

impl UseOnRun {
    fn poll_dialogue_phase(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        if self.dialogue.is_some() {
            let deadline = self.deadline;
            let now = cx.tick.cx.active_now();
            let reached = until_reached(self.until, &cx.tick.cx);
            let reached_at_deadline = deadline == Some(now) && reached;
            if deadline.is_some_and(|deadline| now >= deadline) && !reached_at_deadline {
                return Some(Poll::Ready(Err(ActionError::Failed(Arc::from(
                    "use_on timeout",
                )))));
            }
            if self.default_dialogue && reached && (self.interaction.is_none() || self.accepted) {
                return Some(Poll::Ready(Ok(StepOutcome {
                    progress: None,
                    evidence: cx.tick.cx.evidence(),
                    receipt: None,
                })));
            }
        }
        if let Some(handle) = &self.dialogue {
            match poll_dialogue_step(handle, cx) {
                Poll::Pending => return Some(Poll::Pending),
                Poll::Ready(Err(error)) => return Some(Poll::Ready(Err(error))),
                Poll::Ready(Ok(_)) => {
                    let elapsed = cx.tick.cx.active_now().saturating_sub(
                        self.dialogue_started
                            .take()
                            .expect("active dialogue records its start time when begun"),
                    );
                    self.round_deadline = self
                        .round_deadline
                        .map(|deadline| deadline.saturating_add(elapsed));
                    self.dialogue = None;
                    self.dialogue_completed = true;
                }
            }
        }
        None
    }

    fn poll_walk_phase(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        timed_out: bool,
        reached_at_deadline: bool,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        if self.walk.is_some()
            && (self.chase_needs_repick(&cx.tick.cx) || self.retarget_anchor_walk(&cx.tick.cx))
        {
            // Dropping the handle revokes the stale walk; pick again below.
            self.walk = None;
            self.wall_fallback_tile = None;
            self.recovery.reset();
            self.chase = None;
            self.anchor_walk = false;
        }
        if let Some(handle) = &mut self.walk {
            match handle.poll(cx.tick.actions, &mut cx.tick.cx, cx.tick.state) {
                Poll::Ready(Ok(receipt)) if receipt.end == crate::native::WalkEnd::UserInput => {
                    return Some(Poll::Ready(Err(ActionError::UserInput)));
                }
                _ if timed_out && !reached_at_deadline => {
                    return Some(Poll::Ready(Err(ActionError::Failed(Arc::from(
                        "use_on timeout",
                    )))));
                }
                Poll::Pending => return Some(Poll::Pending),
                Poll::Ready(Err(error)) => return Some(Poll::Ready(Err(error))),
                Poll::Ready(Ok(receipt)) => {
                    self.walk = None;
                    self.chase = None;
                    self.anchor_walk = false;
                    // A recoverable end sends the next attempt, a fresh plan or the wall tile's
                    // probe, from the approach on a later observed tick.
                    match settle_wall_approach_walk(
                        &mut self.recovery,
                        receipt,
                        self.wall_fallback_tile,
                        &cx.tick.cx,
                    ) {
                        Poll::Pending => return Some(Poll::Pending),
                        Poll::Ready(Err(error)) => return Some(Poll::Ready(Err(error))),
                        Poll::Ready(Ok(_)) => self.wall_fallback_tile = None,
                    }
                }
            }
        }
        if timed_out && !reached_at_deadline {
            return Some(Poll::Ready(Err(ActionError::Failed(Arc::from(
                "use_on timeout",
            )))));
        }
        None
    }

    fn walk_to_anchor_if_needed(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Option<Poll<Result<StepOutcome, ActionError>>> {
        let tile = self.tile?;
        let here = cx
            .tick
            .cx
            .snapshot()
            .local_player()
            .map(|player| player.value.player.network);
        let avoid = self.avoid.at(cx.tick.cx.evidence().tick);
        // Walk to the anchor area only when nothing in it can be reached from here.
        let target_here = match self.kind.as_ref() {
            "loc" => reach::choose_loc(
                &cx.tick.cx,
                Some(self.target_id),
                None,
                None,
                self.area(),
                self.target_tile,
                &avoid,
            )
            .any()
            .is_some(),
            "npc" => {
                let pick = self.choose_npc(&cx.tick.cx, &avoid);
                if self.approach != reach::ApproachMode::Never {
                    pick.any().is_some()
                } else {
                    pick.usable().is_some()
                }
            }
            "obj" => reach::choose_ground(
                &cx.tick.cx,
                self.target_id,
                self.target_tile,
                self.area(),
                &avoid,
            )
            .usable()
            .is_some(),
            _ => false,
        };
        if !here.is_some_and(|here| reach::within(here, tile, self.radius)) && !target_here {
            let mut request =
                reach::walk_request(tile, self.radius.max(1) as u16, None, cx.required_after);
            // The gate above is the anchor radius; any standable
            // tile inside it satisfies the anchor area.
            request.arrival = nav_planner::contract::ArrivalKind::Area;
            match begin_approach_walk(&mut self.recovery, request, cx) {
                Poll::Pending => return Some(Poll::Pending),
                Poll::Ready(Err(error)) => return Some(Poll::Ready(Err(error))),
                Poll::Ready(Ok(handle)) => {
                    self.walk = Some(handle);
                    self.anchor_walk = true;
                    return Some(Poll::Pending);
                }
            }
        }
        // Scene targets keep the anchor as the chooser's area; an
        // inventory target only needed the walk.
        if self.kind.as_ref() == "item" {
            self.tile = None;
        }
        None
    }

    fn resolve_use_on_target(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        avoid: &reach::Avoid,
    ) -> Result<SelectedUseOnTarget, Poll<Result<StepOutcome, ActionError>>> {
        let mut target_name = self.target_name.as_deref();
        let mut dispatched = None;
        match self.kind.as_ref() {
            "loc" => {
                let pick = reach::choose_loc(
                    &cx.tick.cx,
                    Some(self.target_id),
                    None,
                    None,
                    self.area(),
                    self.target_tile,
                    avoid,
                );
                let Some(loc) = pick.any() else {
                    return Err(Poll::Pending);
                };
                let serve = Serve::of(self.approach, !matches!(pick, reach::Pick::Unreachable(_)));
                let target = Target::loc(loc);
                if matches!(serve, Serve::Range(_)) {
                    self.target_tile = Some(loc.tile);
                    if let Some(approach) =
                        target.walk(cx.tick.cx.snapshot(), serve, cx.required_after)
                    {
                        if self.tile.is_some() && !self.anchored_stand_arrived {
                            self.deadline = None;
                        }
                        self.wall_fallback_tile = None;
                        return match begin_approach_walk(&mut self.recovery, approach.request, cx) {
                            Poll::Pending => Err(Poll::Pending),
                            Poll::Ready(Err(error)) => Err(Poll::Ready(Err(error))),
                            Poll::Ready(Ok(handle)) => {
                                self.walk = Some(handle);
                                Err(Poll::Pending)
                            }
                        };
                    }
                    self.anchored_stand_arrived |= self.tile.is_some();
                    self.approach_dispatched = target.ready(cx.tick.cx.snapshot(), serve);
                } else if self.tile.is_some()
                    || self.target_tile.is_some()
                    || crate::reach_rules::loc_walk_id(loc).is_some()
                {
                    self.target_tile = Some(loc.tile);
                    if let Some(approach) = loc_needs_approach(
                        &cx.tick.cx,
                        loc,
                        !matches!(pick, reach::Pick::Unreachable(_)),
                        self.settle_duration,
                    )
                    .then(|| target.walk(cx.tick.cx.snapshot(), serve, cx.required_after))
                    .flatten()
                    {
                        // Defer the anchored loc deadline until its first legal stand.
                        if self.tile.is_some() && !self.anchored_stand_arrived {
                            self.deadline = None;
                        }
                        self.wall_fallback_tile = approach.wall_fallback;
                        return match begin_wall_approach_walk(
                            &mut self.recovery,
                            approach.request,
                            approach.wall_fallback,
                            cx,
                        ) {
                            Poll::Pending => Err(Poll::Pending),
                            Poll::Ready(Err(error)) => Err(Poll::Ready(Err(error))),
                            Poll::Ready(Ok(handle)) => {
                                self.walk = Some(handle);
                                Err(Poll::Pending)
                            }
                        };
                    }
                    self.wall_fallback_tile = None;
                    self.anchored_stand_arrived |=
                        self.tile.is_some() && Target::loc(loc).operable(cx.tick.cx.snapshot());
                }
                Ok(SelectedUseOnTarget {
                    tile: loc.tile,
                    index: None,
                    target_item_slot: None,
                    target_name: target_name.map(str::to_owned),
                    dispatched,
                })
            }
            "npc" => {
                let (npc, reachable) = match self.choose_npc(&cx.tick.cx, avoid) {
                    reach::Pick::Reachable(npc) | reach::Pick::Unverified(npc) => (npc, true),
                    reach::Pick::Unreachable(npc) => (npc, false),
                    reach::Pick::None => return Err(Poll::Pending),
                };
                let (npc_tile, npc_index) = (npc.network, npc.index);
                if self.approach.applies(reachable) {
                    let target = Target::npc(npc);
                    if let Some(request) = target.range_walk(
                        cx.tick.cx.snapshot(),
                        self.approach.range(),
                        cx.required_after,
                    ) {
                        self.wall_fallback_tile = None;
                        return match begin_approach_walk(&mut self.recovery, request, cx) {
                            Poll::Pending => Err(Poll::Pending),
                            Poll::Ready(Err(error)) => Err(Poll::Ready(Err(error))),
                            Poll::Ready(Ok(handle)) => {
                                self.walk = Some(handle);
                                Err(Poll::Pending)
                            }
                        };
                    }
                    self.approach_dispatched = true;
                } else if !reachable {
                    // Approach an unreachable NPC; the walk is re-checked every tick and ends as
                    // soon as any match is reachable.
                    self.wall_fallback_tile = None;
                    return match begin_approach_walk(
                        &mut self.recovery,
                        reach::walk_request(npc_tile, 1, None, cx.required_after),
                        cx,
                    ) {
                        Poll::Pending => Err(Poll::Pending),
                        Poll::Ready(Err(error)) => Err(Poll::Ready(Err(error))),
                        Poll::Ready(Ok(handle)) => {
                            self.walk = Some(handle);
                            self.chase = Some((npc_index, npc_tile));
                            Err(Poll::Pending)
                        }
                    };
                }
                if self.npc_ids.is_some() {
                    target_name = npc.name.as_deref();
                }
                dispatched = Some(reach::AvoidKey::Npc(npc_index));
                Ok(SelectedUseOnTarget {
                    tile: npc_tile,
                    index: Some(npc_index as i32),
                    target_item_slot: None,
                    target_name: target_name.map(str::to_owned),
                    dispatched,
                })
            }
            "obj" => {
                let (target, reachable) = match reach::choose_ground(
                    &cx.tick.cx,
                    self.target_id,
                    self.target_tile,
                    self.area(),
                    avoid,
                ) {
                    reach::Pick::Reachable(item) | reach::Pick::Unverified(item) => {
                        (item.tile, true)
                    }
                    reach::Pick::Unreachable(item) => (item.tile, false),
                    reach::Pick::None => return Err(Poll::Pending),
                };
                let ground = Target::ground(target);
                let serve = Serve::of(self.approach, reachable);
                if let Some(approach) = ground.walk(cx.tick.cx.snapshot(), serve, cx.required_after)
                {
                    self.wall_fallback_tile = None;
                    return match begin_approach_walk(&mut self.recovery, approach.request, cx) {
                        Poll::Pending => Err(Poll::Pending),
                        Poll::Ready(Err(error)) => Err(Poll::Ready(Err(error))),
                        Poll::Ready(Ok(handle)) => {
                            self.walk = Some(handle);
                            Err(Poll::Pending)
                        }
                    };
                }
                self.approach_dispatched =
                    matches!(serve, Serve::Range(_)) && ground.ready(cx.tick.cx.snapshot(), serve);
                if self.target_tile.is_none() {
                    dispatched = Some(reach::AvoidKey::Tile(target));
                }
                Ok(SelectedUseOnTarget {
                    tile: target,
                    index: None,
                    target_item_slot: None,
                    target_name: target_name.map(str::to_owned),
                    dispatched,
                })
            }
            _ => {
                let Some(inventory) = cx.tick.cx.snapshot().inventory() else {
                    return Err(Poll::Pending);
                };
                let Some(target) = inventory
                    .value
                    .iter()
                    .find(|row| row.def.id == self.target_id)
                else {
                    return Err(Poll::Pending);
                };
                Ok(SelectedUseOnTarget {
                    tile: WorldTile {
                        x: 0,
                        z: 0,
                        level: 0,
                    },
                    index: None,
                    target_item_slot: Some(target.slot),
                    target_name: target_name.map(str::to_owned),
                    dispatched,
                })
            }
        }
    }

    fn begin_use_on_interaction(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        adopt: &mut bool,
    ) -> UseOnLoopStep {
        if until_reached(self.until, &cx.tick.cx) {
            return UseOnLoopStep::Return(Poll::Ready(Ok(StepOutcome {
                progress: None,
                evidence: cx.tick.cx.evidence(),
                receipt: None,
            })));
        }
        if let Some(poll) = self.walk_to_anchor_if_needed(cx) {
            return UseOnLoopStep::Return(poll);
        }
        self.deadline
            .get_or_insert(cx.tick.cx.active_now() + self.settle_duration);
        if self.until.is_some() && self.default_dialogue && dialogue::page_open(&cx.tick.cx) {
            match crate::native::defer_budget(cx.tick.actions.begin::<dialogue::Dialogue>(
                dialogue::DialogueArgs {
                    target: dialogue::DialogueTarget::Continuation,
                    options: dialogue::DialogueOptions::continue_only(),
                },
                &mut cx.tick.cx,
            )) {
                Poll::Pending => return UseOnLoopStep::Return(Poll::Pending),
                Poll::Ready(Err(error)) => return UseOnLoopStep::Return(Poll::Ready(Err(error))),
                Poll::Ready(Ok(handle)) => {
                    self.dialogue = Some(handle);
                    self.dialogue_started = Some(cx.tick.cx.active_now());
                    if !std::mem::take(adopt) || !cx.tick.cx.may_continue_this_tick() {
                        return UseOnLoopStep::Return(Poll::Pending);
                    }
                    return UseOnLoopStep::Continue;
                }
            }
        }
        let snapshot = cx.tick.cx.snapshot();
        let Some(inventory) = snapshot.inventory() else {
            return UseOnLoopStep::Return(Poll::Pending);
        };
        let observed_id = self.until.map(|(id, _)| id).or(self.product);
        self.round_before = observed_id.and_then(|id| inventory_count(&cx.tick.cx, id));
        let source = inventory
            .value
            .iter()
            .find(|row| row.def.id == self.item_id && row.count > 0);
        if let Some(cast) = &self.cast {
            match cast.readiness(&cx.tick.cx) {
                crate::cast::Readiness::Ready => {}
                crate::cast::Readiness::Unobserved => return UseOnLoopStep::Return(Poll::Pending),
                crate::cast::Readiness::Blocked(reason) => {
                    return UseOnLoopStep::Return(Poll::Ready(Err(ActionError::Failed(reason))))
                }
            }
        } else if source.is_none() {
            return UseOnLoopStep::Return(Poll::Ready(Err(ActionError::Failed(Arc::from(
                "use_on source missing",
            )))));
        };
        let (source_item_id, source_item_slot) =
            (source.map(|row| row.def.id), source.map(|row| row.slot));
        let avoid = self.avoid.at(cx.tick.cx.evidence().tick);
        let target = match self.resolve_use_on_target(cx, &avoid) {
            Ok(target) => target,
            Err(poll) => return UseOnLoopStep::Return(poll),
        };
        let request = if let Some(cast) = &self.cast {
            cast.on_target(&crate::cast::CastTarget {
                kind: self.kind.as_ref(),
                name: target.target_name.as_deref(),
                tile: target.tile,
                index: target.index,
                item_id: matches!(self.kind.as_ref(), "item" | "obj" | "loc")
                    .then_some(self.target_id),
                item_slot: target.target_item_slot,
            })
        } else {
            InteractReq::UseOn {
                name: self.item.to_string(),
                // Compiled Path targets call inventory rows `item`; InteractReq uses `inv`.
                kind: match self.kind.as_ref() {
                    "item" => "inv",
                    kind => kind,
                }
                .to_string(),
                target_name: target.target_name,
                x: target.tile.x,
                z: target.tile.z,
                level: target.tile.level,
                index: target.index,
                source_item_id,
                source_item_slot,
                target_item_id: matches!(self.kind.as_ref(), "item" | "obj" | "loc")
                    .then_some(self.target_id),
                target_item_slot: target.target_item_slot,
            }
        };
        match crate::native::defer_budget(
            cx.tick
                .actions
                .begin::<UseOnAction>(request, &mut cx.tick.cx),
        ) {
            Poll::Pending => return UseOnLoopStep::Return(Poll::Pending),
            Poll::Ready(Err(error)) => return UseOnLoopStep::Return(Poll::Ready(Err(error))),
            Poll::Ready(Ok(handle)) => {
                self.interaction = Some(handle);
            }
        }
        // A pre-dispatch adoption completes only that old page, not
        // the new action's post-accept continuation.
        self.dialogue_completed = false;
        self.dialogue_started = None;
        self.accepted_tick = None;
        self.scene_activity_observed = false;
        self.scene_in_range_at_dispatch = if self.kind.as_ref() == "npc" {
            self.npc_ids.as_ref().map_or_else(
                || npc_within_interaction_range(&cx.tick.cx, self.target_id, None, self.radius),
                |ids| {
                    ids.iter()
                        .any(|id| npc_within_interaction_range(&cx.tick.cx, *id, None, self.radius))
                },
            )
        } else {
            use_on_target_within_interaction_range(
                &cx.tick.cx,
                &self.kind,
                self.target_id,
                self.radius,
                self.target_tile,
            )
        };
        self.scene_in_range_at_acceptance = false;
        if let Some(reach::AvoidKey::Npc(index)) = target.dispatched {
            cx.tick.cx.set_quester_npc_pin(index);
        }
        self.dispatched = target.dispatched;
        UseOnLoopStep::Return(Poll::Pending)
    }

    fn poll_use_on_dispatch(&mut self, cx: &mut StepContext<'_, '_>) -> Option<UseOnLoopStep> {
        let poll = {
            let handle = self.interaction.as_ref().filter(|_| !self.accepted)?;
            cx.tick.actions.poll(handle, &mut cx.tick.cx)
        };
        match poll {
            Poll::Pending => Some(UseOnLoopStep::Return(Poll::Pending)),
            Poll::Ready(Err(error)) => Some(UseOnLoopStep::Return(Poll::Ready(Err(error)))),
            // The host dropped the request unsent: the step's goal decides, not the dropped
            // request; a met goal ends the step, otherwise dispatch chooses again.
            Poll::Ready(Ok(UseOnDispatch::Unsent)) => {
                self.interaction = None;
                let met = self.goal_met_without_a_use(&cx.tick.cx);
                api::host_log!(
                    api::hostlog::Category::ScriptLifecycle,
                    api::hostlog::Level::Info,
                    "use-on step: the host dropped the use-on request unsent; {}",
                    if met {
                        "the step's goal is already met, so nothing is sent again"
                    } else {
                        "the step's goal is not met, so it sends one new request"
                    }
                );
                if met {
                    return Some(UseOnLoopStep::Return(Poll::Ready(Ok(StepOutcome {
                        progress: None,
                        evidence: cx.tick.cx.evidence(),
                        receipt: None,
                    }))));
                }
                Some(UseOnLoopStep::Continue)
            }
            Poll::Ready(Ok(UseOnDispatch::Accepted { chat_since })) => {
                self.accepted = true;
                self.accepted_tick = Some(cx.tick.cx.evidence().tick);
                self.scene_in_range_at_acceptance = self.approach_dispatched
                    || self.scene_in_range_at_dispatch
                    || if self.kind.as_ref() == "npc" {
                        self.npc_ids.as_ref().map_or_else(
                            || {
                                npc_within_interaction_range(
                                    &cx.tick.cx,
                                    self.target_id,
                                    None,
                                    self.radius,
                                )
                            },
                            |ids| {
                                ids.iter().any(|id| {
                                    npc_within_interaction_range(
                                        &cx.tick.cx,
                                        *id,
                                        None,
                                        self.radius,
                                    )
                                })
                            },
                        )
                    } else {
                        use_on_target_within_interaction_range(
                            &cx.tick.cx,
                            &self.kind,
                            self.target_id,
                            self.radius,
                            self.target_tile,
                        )
                    };
                self.chat_since = chat_since;
                if self.until.is_some() && self.round_before.is_some() {
                    self.round_deadline =
                        Some(cx.tick.cx.active_now() + Duration::from_millis(ACTION_ROUND_MS));
                }
                if self.default_dialogue && until_reached(self.until, &cx.tick.cx) {
                    return Some(UseOnLoopStep::Return(Poll::Ready(Ok(StepOutcome {
                        progress: None,
                        evidence: cx.tick.cx.evidence(),
                        receipt: None,
                    }))));
                }
                None
            }
        }
    }

    fn poll_use_on_settle(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        adopt: &mut bool,
    ) -> UseOnLoopStep {
        if self.accepted && reach::saw_game_message(&cx.tick.cx, self.chat_since, reach::CANT_REACH)
        {
            // "I can't reach that!" fails this attempt now: avoid the target briefly and choose again.
            if let Some(key) = self.dispatched {
                self.avoid.add(key, cx.tick.cx.evidence().tick);
            }
            self.clear_round();
            return UseOnLoopStep::Continue;
        }
        if self.accepted && !self.dialogue_completed {
            let options = self.dialogue_options.clone().or_else(|| {
                if !self.default_dialogue {
                    return None;
                }
                dialogue::page_open(&cx.tick.cx).then(dialogue::DialogueOptions::continue_only)
            });
            if let Some(options) = options {
                match crate::native::defer_budget(cx.tick.actions.begin::<dialogue::Dialogue>(
                    dialogue::DialogueArgs {
                        target: dialogue::DialogueTarget::Continuation,
                        options,
                    },
                    &mut cx.tick.cx,
                )) {
                    Poll::Pending => return UseOnLoopStep::Return(Poll::Pending),
                    Poll::Ready(Err(error)) => {
                        return UseOnLoopStep::Return(Poll::Ready(Err(error)))
                    }
                    Poll::Ready(Ok(handle)) => {
                        self.dialogue = Some(handle);
                        self.dialogue_started = Some(cx.tick.cx.active_now());
                        if !std::mem::take(adopt) || !cx.tick.cx.may_continue_this_tick() {
                            return UseOnLoopStep::Return(Poll::Pending);
                        }
                        return UseOnLoopStep::Continue;
                    }
                }
            }
        }
        if self.accepted && until_reached(self.until, &cx.tick.cx) {
            return UseOnLoopStep::Return(Poll::Ready(Ok(StepOutcome {
                progress: None,
                evidence: cx.tick.cx.evidence(),
                receipt: None,
            })));
        }
        let pred = PredicateContext {
            cx: &cx.tick.cx,
            pairs: cx.tick.pairs,
            quests: cx.quests,
            progress: cx.progress,
            required_after: cx.required_after,
            chat_since: self.chat_since,
            outcome: None,
        };
        if self
            .no_product
            .as_ref()
            .is_some_and(|predicate| predicate.evaluate(&pred) == Truth::True)
        {
            // Authored negative feedback completes a no-product round within
            // the same bounded until loop, rather than failing the whole step.
            if self.until.is_some() {
                self.clear_round();
                return UseOnLoopStep::Continue;
            }
            return UseOnLoopStep::Return(Poll::Ready(Err(ActionError::Failed(Arc::from(
                "use_on attempt failed",
            )))));
        }
        let held = |id| inventory_count(&cx.tick.cx, id);
        let progressed = self.round_before.is_some_and(|before| {
            self.until
                .map(|(id, _)| id)
                .or(self.product)
                .and_then(held)
                .is_some_and(|count| count > before)
        });
        let scene_target = matches!(self.kind.as_ref(), "loc" | "npc");
        self.scene_activity_observed |=
            scene_target && player_activity_after(&cx.tick.cx, self.accepted_tick);
        if !progressed
            && self.default_dialogue
            && !self.dialogue_completed
            && (!fresh_idle_after(&cx.tick.cx, self.accepted_tick)
                || (scene_target
                    && !self.scene_activity_observed
                    && !self.scene_in_range_at_acceptance))
        {
            return UseOnLoopStep::Return(Poll::Pending);
        }
        if let Some(before) = self.round_before {
            let observed_id = self.until.map(|(id, _)| id).or(self.product);
            if observed_id
                .and_then(held)
                .is_none_or(|count| count <= before)
            {
                if self.until.is_some()
                    && self
                        .round_deadline
                        .is_some_and(|d| cx.tick.cx.active_now() >= d)
                    && !primary_animation_active(&cx.tick.cx)
                {
                    self.clear_round();
                    return UseOnLoopStep::Continue;
                }
                return UseOnLoopStep::Return(Poll::Pending);
            }
        }
        if let Some((id, qty)) = self.until {
            if !held(id).is_some_and(|count| count >= qty) {
                self.clear_round();
                return UseOnLoopStep::Continue;
            }
        } else if self
            .product
            .is_some_and(|id| !held(id).is_some_and(|count| count > 0))
        {
            return UseOnLoopStep::Return(Poll::Pending);
        }
        UseOnLoopStep::Return(Poll::Ready(Ok(StepOutcome {
            progress: None,
            evidence: cx.tick.cx.evidence(),
            receipt: None,
        })))
    }
}

impl StepRun for UseOnRun {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        if self.resume_after_hold(&mut cx.tick.cx).is_pending() {
            return Poll::Pending;
        }
        // One same-poll reentry after a Dialogue is begun on a live page; the loop top polls it.
        let mut adopt = true;
        loop {
            if self.tile.is_some() && !self.anchored_stand_arrived && self.kind.as_ref() == "loc" {
                self.anchored_stand_arrived = cx.tick.cx.snapshot().locs().is_some_and(|locs| {
                    locs.value.iter().any(|loc| {
                        loc.id == self.target_id
                            && Some(loc.tile) == self.target_tile
                            && Target::loc(loc).operable(cx.tick.cx.snapshot())
                    })
                });
            }
            self.note_until_progress(&cx.tick.cx);
            if let Some(poll) = self.poll_dialogue_phase(cx) {
                return poll;
            }
            let deadline = self.deadline;
            let now = cx.tick.cx.active_now();
            let timed_out = deadline.is_some_and(|deadline| now >= deadline);
            let reached_at_deadline =
                deadline == Some(now) && until_reached(self.until, &cx.tick.cx);
            if let Some(poll) = self.poll_walk_phase(cx, timed_out, reached_at_deadline) {
                return poll;
            }
            if self.default_dialogue && self.accepted && until_reached(self.until, &cx.tick.cx) {
                return Poll::Ready(Ok(StepOutcome {
                    progress: None,
                    evidence: cx.tick.cx.evidence(),
                    receipt: None,
                }));
            }
            if self.interaction.is_none() {
                match self.begin_use_on_interaction(cx, &mut adopt) {
                    UseOnLoopStep::Continue => continue,
                    UseOnLoopStep::Return(poll) => return poll,
                }
            }
            if let Some(step) = self.poll_use_on_dispatch(cx) {
                match step {
                    UseOnLoopStep::Continue => continue,
                    UseOnLoopStep::Return(poll) => return poll,
                }
            }
            match self.poll_use_on_settle(cx, &mut adopt) {
                UseOnLoopStep::Continue => continue,
                UseOnLoopStep::Return(poll) => return poll,
            }
        }
    }
    fn cancel(&mut self, _actions: &mut NativeActions) {
        self.walk = None;
        self.dialogue = None;
        self.interaction = None;
    }
}

/// One use-on request from send to the host's answer; keeps only the request id, because
/// `UseOnRun` holds the goal and target inputs.
pub(super) struct UseOnAction {
    request: u64,
}

/// What became of one use-on request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UseOnDispatch {
    /// The host sent it and the server accepted it; the chat lines from
    /// `chat_since` on can belong to it.
    Accepted { chat_since: i32 },
    /// The host dropped it unsent; no receipt will come, and the step checks its goal before
    /// sending another.
    Unsent,
}

impl crate::native::NativeMachine for UseOnAction {
    type Args = InteractReq;
    type Output = UseOnDispatch;
    const RESUMES_AFTER_HOLD: bool = true;
    fn begin(
        request: Self::Args,
        cx: &mut crate::native::ActionContext<'_>,
    ) -> Result<Self, ActionError> {
        Ok(Self {
            request: cx.emit(request)?,
        })
    }
    fn poll(
        &mut self,
        cx: &mut crate::native::ActionContext<'_>,
    ) -> Poll<Result<UseOnDispatch, ActionError>> {
        match cx.interaction_dispatch(self.request) {
            crate::native::InteractionDispatch::Settled(receipt) if receipt.accepted => {
                Poll::Ready(Ok(UseOnDispatch::Accepted {
                    chat_since: receipt.chat_since,
                }))
            }
            crate::native::InteractionDispatch::Settled(_) => Poll::Ready(Err(
                ActionError::Failed(Arc::from("use_on dispatch rejected")),
            )),
            // The host still holds the request: the wait is its lifecycle's.
            crate::native::InteractionDispatch::Queued => Poll::Pending,
            crate::native::InteractionDispatch::Unsent => Poll::Ready(Ok(UseOnDispatch::Unsent)),
        }
    }
    /// The request waits for its receipt only here; a request dropped unsent goes back to the step.
    fn after_hold(
        &mut self,
        cx: &mut crate::native::ActionContext<'_>,
    ) -> Result<crate::native::HoldResume, ActionError> {
        Ok(match cx.interaction_dispatch(self.request) {
            crate::native::InteractionDispatch::Unsent => {
                crate::native::HoldResume::Returned("use-on request")
            }
            crate::native::InteractionDispatch::Queued => {
                crate::native::HoldResume::Kept("the host still holds the use-on request")
            }
            crate::native::InteractionDispatch::Settled(_) => {
                crate::native::HoldResume::Kept("the host settled the use-on request")
            }
        })
    }
    fn cancel(&mut self) {}
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct AcquireArgs {
    /// Name of a recipe in the quest header's `acquire` table.
    recipe: String,
    /// How many times the recipe may restart from its first step after all children settle while
    /// its goal is still false; past the bound it parks. Defaults to 8.
    #[serde(default)]
    max_restarts: Option<u8>,
}

/// Default restart bound for `acquire` when the Path authors no `max_restarts`; eight restarts
/// leave a 49% burn chance at about 0.3%.
pub const DEFAULT_ACQUIRE_MAX_RESTARTS: u8 = 8;

fn compile_acquire(
    arg: AcquireArgs,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn StepPlan>, CompileError> {
    let steps = cx
        .recipes
        .get(&arg.recipe)
        .cloned()
        .ok_or_else(|| CompileError::code("unresolved-recipe"))?;
    Ok(Arc::new(AcquirePlan {
        recipe: Arc::from(arg.recipe),
        steps,
        goal: None,
        max_restarts: arg.max_restarts.unwrap_or(DEFAULT_ACQUIRE_MAX_RESTARTS),
    }))
}

/// Filled by the compiler with the recipe's compiled steps.
pub struct AcquirePlan {
    pub recipe: Arc<str>,
    pub steps: Arc<[CompiledAcquireStep]>,
    /// The acquire step's own `skip_if` and `settle`; when the last child settles and both are
    /// false, the recipe restarts from its first child.
    pub goal: Option<StepGoal>,
    pub max_restarts: u8,
}

#[derive(Clone)]
pub struct CompiledAcquireStep {
    pub id: FactKey,
    pub advances: bool,
    pub skip_if: Arc<dyn PredicatePlan>,
    pub skip_if_summary: Arc<str>,
    pub settle: Arc<dyn PredicatePlan>,
    pub plan: Arc<dyn StepPlan>,
    pub(crate) incoming: Option<Arc<super::compile::incoming::StepIncoming>>,
}

impl Default for AcquirePlan {
    fn default() -> Self {
        Self {
            recipe: Arc::from(""),
            steps: Arc::from([]),
            goal: None,
            max_restarts: DEFAULT_ACQUIRE_MAX_RESTARTS,
        }
    }
}

impl StepPlan for AcquirePlan {
    fn begin(&self, cx: &mut StepContext<'_, '_>) -> Result<Box<dyn StepRun>, ActionError> {
        Ok(Box::new(AcquireRun {
            recipe: Arc::clone(&self.recipe),
            steps: Arc::clone(&self.steps),
            goal: self.goal.clone(),
            max_restarts: self.max_restarts,
            restarts: 0,
            pass_began_child: false,
            goal_chat_since: reach::last_chat_seq(&cx.tick.cx),
            current: None,
            child_outcome: None,
            index: 0,
            chat_since: 0,
            settling: false,
            settle_deadline: Duration::ZERO,
            waiting_for_read: false,
            selection_since: None,
            capacity_pending: false,
            prayer_cleanup_owned: RaisedPrayers::empty(),
            clear_prayers: None,
            trace_events: VecDeque::new(),
        }))
    }
    fn with_goal(&self, goal: StepGoal) -> Option<Arc<dyn StepPlan>> {
        Some(Arc::new(AcquirePlan {
            recipe: Arc::clone(&self.recipe),
            steps: Arc::clone(&self.steps),
            goal: Some(goal),
            max_restarts: self.max_restarts,
        }))
    }
}

/// What the cursor does once it walks off the recipe's last child.
enum PassEnd {
    Done(StepOutcome),
    Restart,
    GaveUp(ActionError),
}

struct AcquireRun {
    recipe: Arc<str>,
    steps: Arc<[CompiledAcquireStep]>,
    goal: Option<StepGoal>,
    max_restarts: u8,
    restarts: u8,
    /// Whether the current pass began a child; a pass that only skipped made
    /// no progress, so it never restarts.
    pass_began_child: bool,
    /// Chat floor for the goal: step start, then each restart.
    goal_chat_since: i32,
    current: Option<Box<dyn StepRun>>,
    child_outcome: Option<StepOutcome>,
    index: usize,
    chat_since: i32,
    settling: bool,
    settle_deadline: Duration,
    waiting_for_read: bool,
    selection_since: Option<Duration>,
    capacity_pending: bool,
    prayer_cleanup_owned: RaisedPrayers,
    clear_prayers: Option<ActionHandle<ClearPrayers>>,
    trace_events: VecDeque<StepTraceEvent>,
}
impl AcquireRun {
    fn trace_child(&mut self, outcome: AcquisitionTraceOutcome) {
        let Some(step) = self.steps.get(self.index) else {
            return;
        };
        self.trace_events.push_back(StepTraceEvent::Acquisition {
            recipe: Arc::clone(&self.recipe),
            child_step: Arc::clone(&step.id.0),
            outcome,
        });
    }

    /// The cursor is past the last child; restart at most `max_restarts` times while the step is
    /// still selected and its goal false, otherwise return to the runner's settle window.
    fn end_pass(&mut self, cx: &StepContext<'_, '_>) -> PassEnd {
        let outcome = StepOutcome {
            progress: None,
            evidence: cx.tick.cx.evidence(),
            receipt: None,
        };
        let Some(goal) = self.goal.as_ref().filter(|_| self.pass_began_child) else {
            return PassEnd::Done(outcome);
        };
        let met = goal.settle.evaluate(&PredicateContext {
            cx: &cx.tick.cx,
            pairs: cx.tick.pairs,
            quests: cx.quests,
            progress: cx.progress,
            required_after: cx.required_after,
            chat_since: self.goal_chat_since,
            outcome: Some(&outcome),
        });
        if met != Truth::False {
            return PassEnd::Done(outcome);
        }
        let skip = goal.skip_if.evaluate(&PredicateContext {
            cx: &cx.tick.cx,
            pairs: cx.tick.pairs,
            quests: cx.quests,
            progress: cx.progress,
            required_after: cx.required_after,
            chat_since: reach::last_chat_seq(&cx.tick.cx),
            outcome: None,
        });
        if skip != Truth::False {
            return PassEnd::Done(outcome);
        }
        let last_child = self
            .steps
            .last()
            .map_or_else(|| Arc::clone(&self.recipe), |step| Arc::clone(&step.id.0));
        if self.restarts >= self.max_restarts {
            let reason: Arc<str> = Arc::from(format!(
                "{} gave up after {} attempts: {} is still false",
                self.recipe,
                u16::from(self.restarts) + 1,
                goal.summary
            ));
            self.trace_events.push_back(StepTraceEvent::Acquisition {
                recipe: Arc::clone(&self.recipe),
                child_step: last_child,
                outcome: AcquisitionTraceOutcome::Failed(Arc::clone(&reason)),
            });
            return PassEnd::GaveUp(ActionError::Blocked(reason));
        }
        self.restarts += 1;
        self.trace_events.push_back(StepTraceEvent::Acquisition {
            recipe: Arc::clone(&self.recipe),
            child_step: last_child,
            outcome: AcquisitionTraceOutcome::Restarted {
                restart: self.restarts,
                max: self.max_restarts,
                goal: Arc::clone(&goal.summary),
            },
        });
        self.index = 0;
        self.pass_began_child = false;
        self.goal_chat_since = reach::last_chat_seq(&cx.tick.cx);
        PassEnd::Restart
    }

    fn trace_child_failure(&mut self, error: &ActionError) {
        let reason = match error {
            ActionError::Unavailable(reason)
            | ActionError::Failed(reason)
            | ActionError::Blocked(reason) => Arc::clone(reason),
            ActionError::BankDeposit(reason) => Arc::from(reason.message()),
            ActionError::NeedsEvidence(_) => Arc::from("needs evidence"),
            ActionError::CombatInterrupted => Arc::from("dialogue interrupted by combat"),
            ActionError::UserInput => Arc::from(MANUAL_MOVEMENT_MESSAGE),
            _ => Arc::from(format!("{error:?}")),
        };
        self.trace_child(AcquisitionTraceOutcome::Failed(reason));
    }

    fn poll_prayer_cleanup(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<(), ActionError>> {
        if let Some(handle) = self.clear_prayers.as_ref() {
            match cx.tick.actions.poll(handle, &mut cx.tick.cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
                Poll::Ready(Ok(_)) => {
                    self.clear_prayers = None;
                    self.prayer_cleanup_owned = RaisedPrayers::empty();
                }
            }
        }
        if self.prayer_cleanup_owned.is_empty() {
            return Poll::Ready(Ok(()));
        }
        let selected = api::game_data::for_revision(cx.tick.cx.revision())
            .map_err(|_| ActionError::Unavailable(Arc::from("prayer facts unavailable")))?;
        match begin_clear_owned_prayers(&selected, self.prayer_cleanup_owned, cx.tick) {
            Hygiene::Clean => {
                self.prayer_cleanup_owned = RaisedPrayers::empty();
                Poll::Ready(Ok(()))
            }
            Hygiene::Started(handle) => {
                self.clear_prayers = Some(handle);
                Poll::Pending
            }
            Hygiene::Deferred => Poll::Pending,
            Hygiene::Failed(error) => Poll::Ready(Err(error)),
        }
    }
}
impl AcquireRun {
    /// One poll; `reentry` allows one same-poll pass after a child completes, using the proving
    /// snapshot.
    fn poll_pass(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        reentry: bool,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        match self.poll_prayer_cleanup(cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
            Poll::Ready(Ok(())) => {}
        }
        if self.waiting_for_read {
            return Poll::Pending;
        }
        if self.settling {
            let truth = self.steps[self.index].settle.evaluate(&PredicateContext {
                cx: &cx.tick.cx,
                pairs: cx.tick.pairs,
                quests: cx.quests,
                progress: cx.progress,
                required_after: cx.required_after,
                chat_since: self.chat_since,
                outcome: self.child_outcome.as_ref(),
            });
            if truth != Truth::True {
                if cx.tick.cx.active_now() >= self.settle_deadline {
                    let error = ActionError::Failed(Arc::from("acquire settle timeout"));
                    self.trace_child_failure(&error);
                    return Poll::Ready(Err(error));
                }
                return Poll::Pending;
            }
            self.trace_child(AcquisitionTraceOutcome::Settled);
            self.settling = false;
            self.index += 1;
        }
        if self.current.is_none() {
            loop {
                while self.index < self.steps.len() {
                    let skip = self.steps[self.index].skip_if.evaluate(&PredicateContext {
                        cx: &cx.tick.cx,
                        pairs: cx.tick.pairs,
                        quests: cx.quests,
                        progress: cx.progress,
                        required_after: cx.required_after,
                        chat_since: reach::last_chat_seq(&cx.tick.cx),
                        outcome: None,
                    });
                    if skip == Truth::Unknown {
                        let since = self.selection_since.get_or_insert(cx.tick.cx.active_now());
                        if cx.tick.cx.active_now().saturating_sub(*since) >= Duration::from_secs(16)
                        {
                            let error = ActionError::Failed(Arc::from(
                                "acquire skip predicate evidence unavailable",
                            ));
                            self.trace_child_failure(&error);
                            return Poll::Ready(Err(error));
                        }
                        return Poll::Pending;
                    }
                    self.selection_since = None;
                    if skip == Truth::True {
                        self.trace_child(AcquisitionTraceOutcome::Skipped(Arc::clone(
                            &self.steps[self.index].skip_if_summary,
                        )));
                        self.index += 1;
                        continue;
                    }
                    if let Some(incoming) = self.steps[self.index].incoming.as_ref() {
                        let snapshot = cx.tick.cx.snapshot();
                        let fits = snapshot
                            .inventory()
                            .zip(snapshot.inventory_capacity())
                            .is_some_and(|(inventory, capacity)| {
                                incoming.required_slots(
                                    cx,
                                    inventory.value,
                                    crate::bank::ops::occupied(inventory.value),
                                    |id| crate::bank::ops::count_id(inventory.value, id),
                                ) <= i32::from(capacity.value)
                            });
                        if !fits {
                            self.capacity_pending = true;
                            return Poll::Pending;
                        }
                    }
                    self.capacity_pending = false;
                    self.chat_since = reach::last_chat_seq(&cx.tick.cx);
                    let child_index = self.index;
                    let result = self.steps[child_index].plan.begin(cx);
                    self.trace_child(AcquisitionTraceOutcome::Begin);
                    let run = match result {
                        Ok(run) => run,
                        Err(error) => {
                            self.trace_child_failure(&error);
                            return Poll::Ready(Err(error));
                        }
                    };
                    self.current = Some(run);
                    self.child_outcome = None;
                    self.pass_began_child = true;
                    break;
                }
                if self.current.is_some() {
                    break;
                }
                match self.end_pass(cx) {
                    PassEnd::Done(outcome) => return Poll::Ready(Ok(outcome)),
                    PassEnd::GaveUp(error) => return Poll::Ready(Err(error)),
                    PassEnd::Restart => {}
                }
            }
        }
        let current = self
            .current
            .as_mut()
            .expect("acquire selects and begins a child before polling");
        let child_poll = current.poll(cx);
        while let Some(event) = current.take_trace_event() {
            self.trace_events.push_back(event);
        }
        match child_poll {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => {
                self.trace_child_failure(&error);
                Poll::Ready(Err(error))
            }
            Poll::Ready(Ok(outcome)) => {
                self.prayer_cleanup_owned.merge(current.prayer_cleanup());
                self.current = None;
                self.child_outcome = Some(outcome);
                self.settling = true;
                self.settle_deadline =
                    cx.tick.cx.active_now() + self.steps[self.index].plan.settle_timeout();
                if self.steps[self.index].advances {
                    self.waiting_for_read = true;
                }
                // The child's trace events are already queued for the caller
                // to drain this tick, ahead of the settle's own events.
                if reentry && !self.waiting_for_read && cx.tick.cx.may_continue_this_tick() {
                    return self.poll_pass(cx, false);
                }
                Poll::Pending
            }
        }
    }
}
impl StepRun for AcquireRun {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        self.poll_pass(cx, true)
    }
    fn needs_progress_read(&self) -> bool {
        self.waiting_for_read
    }
    fn progress_read_completed(&mut self, now: Duration) {
        self.waiting_for_read = false;
        self.settle_deadline = now + self.steps[self.index].plan.settle_timeout();
    }
    fn needs_bank_scan(&self) -> bool {
        self.current
            .as_ref()
            .is_some_and(|run| run.needs_bank_scan())
            || (self.current.is_none()
                && !self.settling
                && self.selection_since.is_some()
                && self
                    .steps
                    .get(self.index)
                    .is_some_and(|step| step.skip_if.requires_bank()))
    }
    fn bank_scan_completed(&mut self) {
        self.selection_since = None;
        if let Some(run) = self.current.as_mut() {
            run.bank_scan_completed();
        }
    }
    fn incoming_capacity(&self) -> Option<&Arc<super::compile::incoming::StepIncoming>> {
        if let Some(incoming) = self
            .current
            .as_ref()
            .and_then(|run| run.incoming_capacity())
        {
            return Some(incoming);
        }
        // Capacity belongs to the boundary before begin, not to receipts
        // already delivered by a running child.
        if self.capacity_pending {
            self.steps.get(self.index)?.incoming.as_ref()
        } else {
            None
        }
    }
    fn cancel(&mut self, actions: &mut NativeActions) {
        if let Some(run) = &mut self.current {
            run.cancel(actions);
        }
        self.clear_prayers = None;
    }
    /// The child step owns the bank transfer, so the survival interrupt reaches its boundary
    /// through the child.
    fn transfer_in_flight(&self) -> bool {
        self.current
            .as_ref()
            .is_some_and(|run| run.transfer_in_flight())
    }
    fn interrupt_transfer(&mut self, actions: &mut NativeActions) {
        if let Some(run) = &mut self.current {
            run.interrupt_transfer(actions);
        }
    }
    fn prayer_cleanup(&self) -> RaisedPrayers {
        let mut owned = self.prayer_cleanup_owned;
        if let Some(run) = self.current.as_ref() {
            owned.merge(run.prayer_cleanup());
        }
        owned
    }
    fn waiting_for(&self) -> Option<(&'static str, &Arc<str>)> {
        self.current.as_ref()?.waiting_for()
    }
    fn in_flight_outcome(&self) -> Option<&StepOutcome> {
        self.current
            .as_ref()
            .and_then(|run| run.in_flight_outcome())
            .or(self.child_outcome.as_ref())
    }
    fn take_trace_event(&mut self) -> Option<StepTraceEvent> {
        self.trace_events.pop_front()
    }
    fn child_recipe_id(&self) -> Option<&Arc<str>> {
        self.steps.get(self.index)?;
        Some(&self.recipe)
    }
    fn child_step_id(&self) -> Option<&FactKey> {
        self.steps.get(self.index).map(|step| &step.id)
    }
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct WaitArgs {
    /// Predicate evaluated against the latest cached evidence.
    until: PredicateDocument,
    /// Maximum ticks to wait; must be at least 1.
    #[cfg_attr(feature = "path-schema", schemars(range(min = 1)))]
    max_ticks: u64,
    /// Park immediately on expiry instead of retrying the step.
    #[serde(default)]
    park_on_timeout: bool,
}

fn compile_wait(arg: WaitArgs, cx: &CompileContext<'_>) -> Result<Arc<dyn StepPlan>, CompileError> {
    if arg.max_ticks == 0 {
        return Err(CompileError::code("invalid-args"));
    }
    Ok(Arc::new(WaitPlan {
        until: compile_predicate(&arg.until, cx)?,
        max_ticks: arg.max_ticks,
        park_on_timeout: arg.park_on_timeout,
    }))
}

struct WaitPlan {
    until: Arc<dyn PredicatePlan>,
    max_ticks: u64,
    park_on_timeout: bool,
}
impl StepPlan for WaitPlan {
    fn begin(&self, cx: &mut StepContext<'_, '_>) -> Result<Box<dyn StepRun>, ActionError> {
        Ok(Box::new(WaitRun {
            until: Arc::clone(&self.until),
            deadline_tick: cx.tick.cx.evidence().tick.saturating_add(self.max_ticks),
            chat_since: reach::last_chat_seq(&cx.tick.cx),
            park_on_timeout: self.park_on_timeout,
        }))
    }
}

struct WaitRun {
    until: Arc<dyn PredicatePlan>,
    deadline_tick: u64,
    chat_since: i32,
    park_on_timeout: bool,
}
impl StepRun for WaitRun {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        if cx.tick.cx.evidence().tick >= self.deadline_tick {
            let message = Arc::from("wait exhausted");
            return Poll::Ready(Err(if self.park_on_timeout {
                ActionError::Blocked(message)
            } else {
                ActionError::Failed(message)
            }));
        }
        let pred = PredicateContext {
            cx: &cx.tick.cx,
            pairs: cx.tick.pairs,
            quests: cx.quests,
            progress: cx.progress,
            required_after: cx.required_after,
            chat_since: self.chat_since,
            outcome: None,
        };
        if self.until.evaluate(&pred) != Truth::True {
            return Poll::Pending;
        }
        Poll::Ready(Ok(StepOutcome {
            progress: None,
            evidence: cx.tick.cx.evidence(),
            receipt: None,
        }))
    }
    fn cancel(&mut self, _actions: &mut NativeActions) {}
}

#[cfg(test)]
pub(crate) mod tests;
#[cfg(test)]
mod walk_recovery_tests;
