//! The `use_on` step: its document, its compiled plan and the use-on action it dispatches.

use super::approach::ApproachRecovery;
use super::common::{anchor_tile, resolve_loc, resolve_npc, resolve_obj, AnchorArg};
use super::dialogue;
use super::dialogue_plan::{compile_dialogue, DialogueDocument};
use super::observe::{begin_until, compile_until, UseOnUntil};
use super::predicates::compile_predicate;
use super::use_on_run::{UseOnRun, CHASE_REWALKS};
use super::{reach, s2};
use crate::interact::InteractReq;
use crate::native::ActionError;
use crate::quester::compile::{
    CompileContext, CompileError, PredicatePlan, StepContext, StepPlan, StepRun,
};
use crate::quester::path::PredicateDocument;
use api::WorldTile;
use serde::Deserialize;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

/// One placed NPC identity or fungible alternatives, as in combat targets.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(untagged)]
pub(super) enum UseOnNpc {
    One(String),
    Many(Vec<String>),
}

/// Exactly one selected target for a held-item operation.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct UseOnTarget {
    /// Symbolic NPC config name or alternatives; exactly one selector is required.
    #[serde(default)]
    pub(super) npc: Option<UseOnNpc>,
    /// Symbolic location config name; exactly one target selector is required.
    #[serde(default)]
    pub(super) loc: Option<String>,
    /// Symbolic item config name; exactly one target selector is required.
    #[serde(default)]
    pub(super) item: Option<String>,
    /// Selected ground-item config. This target is distinct from a held item.
    #[serde(default)]
    pub(super) ground: Option<String>,
    /// Exact target tile (a ground item or one loc); without it a loc is the nearest match within
    /// `radius`. Refused with an NPC or inventory target.
    #[serde(default)]
    pub(super) tile: Option<[i32; 3]>,
    /// Provenance for an explicit target tile.
    #[serde(default)]
    pub(super) source: Option<String>,
}

/// Use a selected held item on one target, with optional observed settlement.
#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct UseOnArgs {
    /// Symbolic item config name used on the target.
    pub(super) item: String,
    /// NPC, location, or item target; exactly one is required.
    pub(super) target: UseOnTarget,
    /// Optional approach anchor; matches are chosen inside anchor ± max(radius, 10), nearest by
    /// walking distance. Reachable NPCs are used directly, unreachable ones are approached with
    /// nav, and "I can't reach that!" re-picks at once.
    #[serde(default)]
    pub(super) anchor: Option<AnchorArg>,
    /// Maximum interaction distance; 0 or omitted means 1 tile.
    #[serde(default)]
    pub(super) radius: i32,
    /// Optional symbolic product item expected from the action.
    #[serde(default)]
    pub(super) product: Option<String>,
    /// Optional settle-window override in milliseconds; must be at least 1.
    #[serde(default)]
    #[cfg_attr(feature = "path-schema", schemars(range(min = 1)))]
    pub(super) settle_ms: Option<u64>,
    /// Optional repeated-use goal, measured by an item count.
    #[serde(default)]
    pub(super) until: Option<UseOnUntil>,
    /// Optional predicate that can end the repeated use-on attempt.
    #[serde(default)]
    pub(super) no_product: Option<PredicateDocument>,
    /// Dialogue policy. Omitted drains optional chat and scroll/book pages without answering menus,
    /// and `until` then completes immediately. `settle_ms` bounds the step while a page is open and
    /// is not extended by draining; explicit forms require a page after each accepted round, and
    /// the none mode never touches dialogue.
    #[serde(default)]
    pub(super) dialogue: Option<DialogueDocument>,
}

pub(super) fn compile_use_on(
    arg: UseOnArgs,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn StepPlan>, CompileError> {
    if !one_selector(&arg.target) || arg.settle_ms == Some(0) {
        return Err(CompileError::code("invalid-args"));
    }
    let target_tile = use_on_target_tile(&arg.target)?;
    let (_, item_id, item) = obj_selected("item", &arg.item, cx)?;
    let ResolvedUseOnTarget {
        kind,
        id: target_id,
        name: target_name,
        npc_ids,
    } = resolve_use_on_target(&arg.target, cx)?;
    let approach = use_on_approach(&arg.target, kind, npc_ids.is_some(), cx);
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
        item,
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

/// Whether the target names exactly one selector: an NPC, a loc, an item or a ground item.
fn one_selector(target: &UseOnTarget) -> bool {
    [
        target.npc.is_some(),
        target.loc.is_some(),
        target.item.is_some(),
        target.ground.is_some(),
    ]
    .into_iter()
    .filter(|set| *set)
    .count()
        == 1
}

/// The exact target tile a `use_on` names; only a ground item or a loc can carry one.
fn use_on_target_tile(target: &UseOnTarget) -> Result<Option<WorldTile>, CompileError> {
    let Some(tile) = target.tile else {
        return Ok(None);
    };
    if target.ground.is_none() && target.loc.is_none() {
        return Err(CompileError::code("invalid-args"));
    }
    anchor_tile(Some(&AnchorArg {
        tile,
        source: target.source.clone().unwrap_or_default(),
    }))
}

/// The approach of an item use toward its target. A loc or NPC approach script serves the use
/// from range; alternatives of several NPCs keep the stand rule (`multi_npc`).
fn use_on_approach(
    target: &UseOnTarget,
    kind: &str,
    multi_npc: bool,
    cx: &CompileContext<'_>,
) -> reach::ApproachMode {
    match (kind, &target.npc) {
        ("loc", _) => target
            .loc
            .as_deref()
            .and_then(|loc| cx.selected.loc_by_config(loc))
            .map(|row| row.approach_use()),
        ("npc", Some(UseOnNpc::One(name))) => cx
            .selected
            .npc_by_config(name)
            .map(|row| row.approach_use()),
        ("npc", Some(UseOnNpc::Many(names))) if !multi_npc => names
            .first()
            .and_then(|name| cx.selected.npc_by_config(name))
            .map(|row| row.approach_use()),
        _ => None,
    }
    .unwrap_or_default()
}

/// A compiled `use_on` or `cast` target: its scene or pack kind, config id,
/// display name, and the extra NPC ids of a fungible NPC list.
pub(super) struct ResolvedUseOnTarget {
    pub(super) kind: &'static str,
    pub(super) id: i32,
    pub(super) name: Arc<str>,
    pub(super) npc_ids: Option<Arc<[i32]>>,
}

/// The kind tag, config id and display name of one selected target.
type Selected = (&'static str, i32, Arc<str>);

pub(super) fn resolve_use_on_target(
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
    let npc_ids = match npc_names {
        Some(names) if names.len() > 1 => Some(resolve_npc_ids(names, cx)?),
        _ => None,
    };
    let (kind, id, name) = if let Some(npc) = npc_names.and_then(|names| names.first()) {
        npc_selected(npc, cx)?
    } else if let Some(loc) = &target.loc {
        loc_selected(loc, cx)?
    } else if let Some(item) = &target.item {
        obj_selected("item", item, cx)?
    } else if let Some(ground) = &target.ground {
        obj_selected("obj", ground, cx)?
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

/// The config ids of a fungible NPC alternative list, in authored order.
fn resolve_npc_ids(names: &[String], cx: &CompileContext<'_>) -> Result<Arc<[i32]>, CompileError> {
    names.iter().map(|name| resolve_npc(cx, name)).collect()
}

fn npc_selected(npc: &str, cx: &CompileContext<'_>) -> Result<Selected, CompileError> {
    let id = resolve_npc(cx, npc)?;
    let name = cx
        .selected
        .npc_by_config(npc)
        .and_then(|row| row.display.as_deref())
        .ok_or_else(|| CompileError::code("unresolved-npc").with_detail(npc))?;
    Ok(("npc", id, Arc::<str>::from(name)))
}

fn loc_selected(loc: &str, cx: &CompileContext<'_>) -> Result<Selected, CompileError> {
    let id = resolve_loc(cx, loc)?;
    let name = cx
        .selected
        .loc_by_config(loc)
        .and_then(|row| row.display.as_deref())
        .ok_or_else(|| CompileError::code("unresolved-loc").with_detail(loc))?;
    Ok(("loc", id, Arc::<str>::from(name)))
}

fn obj_selected(
    kind: &'static str,
    alias: &str,
    cx: &CompileContext<'_>,
) -> Result<Selected, CompileError> {
    let id = resolve_obj(cx, alias)?;
    let name = cx
        .selected
        .item_by_alias(alias)
        .and_then(|row| row.name.as_deref())
        .ok_or_else(|| CompileError::code("unresolved-obj").with_detail(alias))?;
    Ok((kind, id, Arc::<str>::from(name)))
}

pub(super) struct UseOnPlan {
    pub(super) item: Arc<str>,
    pub(super) item_id: i32,
    pub(super) target_id: i32,
    pub(super) npc_ids: Option<Arc<[i32]>>,
    pub(super) product: Option<i32>,
    pub(super) until: Option<(i32, s2::QuantityPlan)>,
    pub(super) no_product: Option<Arc<dyn PredicatePlan>>,
    pub(super) kind: Arc<str>,
    pub(super) target_name: Option<Arc<str>>,
    pub(super) tile: Option<WorldTile>,
    pub(super) radius: i32,
    pub(super) settle_ms: Option<u64>,
    pub(super) target_tile: Option<WorldTile>,
    pub(super) default_dialogue: bool,
    pub(super) dialogue_options: Option<dialogue::DialogueOptions>,
    pub(super) approach: reach::ApproachMode,
    /// The spell cast onto the target; `None` uses the held `item`.
    pub(super) cast: Option<Arc<crate::cast::CastSource>>,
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

/// One use-on request from send to the host's answer; keeps only the request id, because
/// `UseOnRun` holds the goal and target inputs.
pub(super) struct UseOnAction {
    pub(super) request: u64,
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
