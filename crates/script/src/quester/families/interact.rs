//! The `interact` step: one scene target chosen and clicked, with optional repetition and dialogue.

use super::common::{anchor_tile, offered, AnchorArg};
use super::dialogue;
use super::dialogue_plan::{compile_dialogue, DialogueDocument};
use super::interact_run::InteractRun;
use super::observe::{begin_until, compile_until, UseOnUntil};
use super::predicates::compile_predicate;
use super::{reach, s2, timed_ground};
use crate::native::ActionError;
use crate::quester::compile::{
    CompileContext, CompileError, PredicatePlan, StepContext, StepPlan, StepRun,
};
use crate::quester::path::PredicateDocument;
use api::game_data::LocNameRow;
use api::WorldTile;
use serde::Deserialize;
use std::sync::Arc;
use std::time::Duration;

pub(super) fn name_matches(cx: &CompileContext<'_>, name: &str, op: &str) -> usize {
    let Some(facts) = cx.selected.loc_names() else {
        return 0;
    };
    facts
        .rows
        .iter()
        .filter(|row| row_names_and_offers(row, name, op))
        .count()
}

/// Whether a loc row displays `name` and offers the operation `op`, both case-insensitively.
fn row_names_and_offers(row: &LocNameRow, name: &str, op: &str) -> bool {
    row.display
        .as_deref()
        .is_some_and(|display| display.eq_ignore_ascii_case(name))
        && row
            .ops
            .iter()
            .any(|offered| offered.eq_ignore_ascii_case(op))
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
    /// Exact loc or NPC tile: this specific loc, or the NPC standing there. Without it, any
    /// matching loc or NPC in the anchor's area may be chosen. The source field is required with
    /// this tile.
    #[serde(default)]
    pub(crate) tile: Option<[i32; 3]>,
    /// Provenance for an explicit loc or NPC tile.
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
    mut arg: InteractArgs,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn StepPlan>, CompileError> {
    check_interact_args(&arg)?;
    let tile = anchor_tile(arg.anchor.as_ref())?;
    let ambiguous = arg
        .target
        .name
        .as_deref()
        .is_some_and(|name| name_matches(cx, name, &arg.op) > 1);
    let (kind, approach) = interact_kind(&mut arg.target, &arg.op, cx)?;
    if let Some(max_ticks) = arg.max_ticks {
        return Ok(timed_ground::plan(kind, tile, arg.radius.max(1), max_ticks));
    }
    let target_tile = interact_target_tile(arg.target.tile, arg.target.source.take(), &kind)?;
    if arg.reachable_only
        && !matches!(
            kind,
            reach::ReachKind::Loc { .. } | reach::ReachKind::Name { .. }
        )
    {
        return Err(CompileError::code("invalid-args"));
    }
    let modal_roots = read_modal_roots(&kind, &arg.op, cx);
    Ok(Arc::new(InteractPlan {
        kind,
        op: Arc::from(arg.op),
        modal_roots,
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

/// The selector and option checks that come before any target is resolved.
fn check_interact_args(arg: &InteractArgs) -> Result<(), CompileError> {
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
    Ok(())
}

/// The reach kind and approach mode of the one selector the target names.
fn interact_kind(
    target: &mut InteractTarget,
    op: &str,
    cx: &CompileContext<'_>,
) -> Result<(reach::ReachKind, reach::ApproachMode), CompileError> {
    if let Some(ground) = target.ground.take() {
        return ground_kind(ground, cx).map(unapproached);
    }
    if let Some(held) = target.held.take() {
        return held_kind(held, cx).map(unapproached);
    }
    if let Some(loc) = target.loc.take() {
        return loc_kind(loc, op, cx);
    }
    if let Some(npc) = target.npc.take() {
        return npc_kind(npc, op, cx);
    }
    if let Some(name) = target.name.take() {
        return name_kind(name, op, cx).map(unapproached);
    }
    Err(CompileError::code("invalid-args"))
}

/// A reach kind that is served without an approach script.
fn unapproached(kind: reach::ReachKind) -> (reach::ReachKind, reach::ApproachMode) {
    (kind, reach::ApproachMode::Never)
}

fn ground_kind(ground: String, cx: &CompileContext<'_>) -> Result<reach::ReachKind, CompileError> {
    let item = cx
        .selected
        .item_by_alias(&ground)
        .ok_or_else(|| CompileError::code("unresolved-obj").with_detail(ground.as_str()))?;
    let name = item.name.clone().unwrap_or(ground);
    Ok(reach::ReachKind::Ground {
        id: item.id,
        obj: Arc::from(name),
    })
}

fn held_kind(held: String, cx: &CompileContext<'_>) -> Result<reach::ReachKind, CompileError> {
    let item = cx
        .selected
        .item_by_alias(&held)
        .ok_or_else(|| CompileError::code("unresolved-obj").with_detail(held.as_str()))?;
    Ok(reach::ReachKind::Held {
        id: item.id,
        obj: Arc::from(item.name.as_deref().unwrap_or(&held)),
    })
}

fn loc_kind(
    loc: String,
    op: &str,
    cx: &CompileContext<'_>,
) -> Result<(reach::ReachKind, reach::ApproachMode), CompileError> {
    let row = cx
        .selected
        .loc_by_config(&loc)
        .ok_or_else(|| CompileError::code("unresolved-loc").with_detail(loc.as_str()))?;
    let id = Some(row.id);
    offered(&row.ops, op)?;
    let approach = row.approach_op(op);
    Ok((
        reach::ReachKind::Loc {
            id,
            name: Some(Arc::from(loc)),
        },
        approach,
    ))
}

fn npc_kind(
    npc: String,
    op: &str,
    cx: &CompileContext<'_>,
) -> Result<(reach::ReachKind, reach::ApproachMode), CompileError> {
    let row = cx
        .selected
        .npc_by_config(&npc)
        .ok_or_else(|| CompileError::code("unresolved-npc").with_detail(npc.as_str()))?;
    let id = row.id;
    offered(&row.ops, op)?;
    let approach = row.approach_op(op);
    let display = row
        .display
        .as_deref()
        .ok_or_else(|| CompileError::code("unresolved-npc").with_detail(npc.as_str()))?;
    Ok((
        reach::ReachKind::Npc {
            id,
            name: Arc::from(display),
        },
        approach,
    ))
}

fn name_kind(
    name: String,
    op: &str,
    cx: &CompileContext<'_>,
) -> Result<reach::ReachKind, CompileError> {
    if name_matches(cx, &name, op) == 0 {
        return Err(CompileError::code("unresolved-name"));
    }
    Ok(reach::ReachKind::Name {
        name: Arc::from(name),
    })
}

/// The exact loc or name tile an interaction pins, checked against the reach kind it names.
fn interact_target_tile(
    exact: Option<[i32; 3]>,
    source: Option<String>,
    kind: &reach::ReachKind,
) -> Result<Option<WorldTile>, CompileError> {
    let Some(tile) = exact else {
        return Ok(None);
    };
    if !matches!(
        kind,
        reach::ReachKind::Loc { .. } | reach::ReachKind::Name { .. } | reach::ReachKind::Npc { .. }
    ) {
        return Err(CompileError::code("invalid-args"));
    }
    anchor_tile(Some(&AnchorArg {
        tile,
        source: source.unwrap_or_default(),
    }))
}

/// The book and scroll interface roots a `Read` operation can open (`scroll.rs2:26`,
/// `interface.pack:1137`), from the selected cache.
fn read_modal_roots(
    kind: &reach::ReachKind,
    op: &str,
    cx: &CompileContext<'_>,
) -> Option<[i32; 2]> {
    if matches!(
        kind,
        reach::ReachKind::Held { .. } | reach::ReachKind::Loc { .. }
    ) && op.eq_ignore_ascii_case("Read")
    {
        cx.selected
            .dialogue_ui()
            .map(|ids| [ids.book_root, ids.scroll_root])
    } else {
        None
    }
}

pub(super) struct InteractPlan {
    pub(super) kind: reach::ReachKind,
    pub(super) op: Arc<str>,
    pub(super) modal_roots: Option<[i32; 2]>,
    pub(super) tile: Option<WorldTile>,
    pub(super) radius: i32,
    pub(super) wait_if_missing: bool,
    pub(super) settle_ms: Option<u64>,
    pub(super) ambiguous: bool,
    pub(super) default_dialogue: bool,
    pub(super) dialogue_options: Option<dialogue::DialogueOptions>,
    pub(super) until: Option<(i32, s2::QuantityPlan)>,
    pub(super) wait_until: Option<Arc<dyn PredicatePlan>>,
    pub(super) target_tile: Option<WorldTile>,
    pub(super) reachable_only: bool,
    pub(super) approach: reach::ApproachMode,
}

impl StepPlan for InteractPlan {
    fn anchor(&self) -> Option<WorldTile> {
        self.tile
    }

    fn append_modal_roots(&self, roots: &mut Vec<i32>) {
        if let Some(read_roots) = self.modal_roots {
            roots.extend(read_roots);
        }
    }

    /// Fresh starts do not adopt a dialogue page left behind by a prior step (such as the
    /// trailing `~objbox` of `search-panning-tray`, `area_digsite.rs2:48-68`). A step whose own
    /// settle window timed out with a page open resumes through `begin_open_page` instead, so
    /// `fill-panning-tray` declares `"dialogue": "continue"` for the `~objbox` its fill opens
    /// (`area_digsite.rs2:29`).
    fn begin(&self, cx: &mut StepContext<'_, '_>) -> Result<Box<dyn StepRun>, ActionError> {
        Ok(Box::new(InteractRun::new(
            self,
            begin_until(self.until.as_ref(), cx)?,
        )))
    }

    /// A retry whose dialogue page is still open (such as the delayed message box of
    /// `[opnpc1,kittens_mew]`, `quest_fluffs.rs2:271-276`) continues that page from the current
    /// tile before clicking the target again.
    fn begin_open_page(
        &self,
        cx: &mut StepContext<'_, '_>,
    ) -> Result<Box<dyn StepRun>, ActionError> {
        let drives_dialogue = self.default_dialogue || self.dialogue_options.is_some();
        let mut run = InteractRun::new(self, begin_until(self.until.as_ref(), cx)?);
        run.open_page = drives_dialogue && dialogue::page_open(&cx.tick.cx);
        Ok(Box::new(run))
    }

    fn settle_timeout(&self) -> Duration {
        Duration::from_millis(self.settle_ms.unwrap_or(8_000))
    }

    fn compile_warning(&self) -> Option<&'static str> {
        self.ambiguous.then_some("ambiguous-name")
    }
}
