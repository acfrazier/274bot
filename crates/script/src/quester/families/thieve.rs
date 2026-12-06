//! Selected-NPC pickpocketing toward an existing inventory goal.
//!
//! `target.npc` accepts a selected NPC config alias or display name. `until`
//! uses the shared `obj`/`qty` shape; an optional anchor bounds target search
//! to its fixed radius (default 12, maximum 32). `settle_ms` is one overall
//! positive deadline (default 60000); this step never banks or trains.

use super::super::compile::{
    CompileContext, CompileError, StepContext, StepOutcome, StepPlan, StepRun,
};
use super::item_arg::ItemArg;
use crate::native::thieve::{Target, Thieve, ThieveActionArgs};
use crate::native::thieving_core::{PICKPOCKET, STEAL_FROM};
use crate::native::{ActionError, ActionHandle, NativeActions};
use api::game_data::{NpcNameRow, SelectedGameData};
use api::snapshot::WorldTile;
use serde::Deserialize;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct TargetArg {
    npc: String,
}

#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct Until {
    obj: ItemArg,
    qty: super::s2::QuantityDocument,
}

#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct Args {
    target: TargetArg,
    until: Until,
    #[serde(default)]
    anchor: Option<super::AnchorArg>,
    #[serde(default = "default_radius")]
    radius: u16,
    #[serde(default = "default_settle_ms")]
    settle_ms: u64,
}

const fn default_radius() -> u16 {
    12
}

const fn default_settle_ms() -> u64 {
    60_000
}

pub(super) fn compile(
    args: Args,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn StepPlan>, CompileError> {
    if args.target.npc.trim().is_empty()
        || !(1..=32).contains(&args.radius)
        || args.settle_ms == 0
        || matches!(
            &args.until.qty,
            super::s2::QuantityDocument::Fixed(qty) if *qty < 1
        )
    {
        return Err(CompileError::code("invalid-args"));
    }

    let (targets, no_target_wait_ticks) = selected_targets(cx.selected, args.target.npc.trim())?;
    let item_id = args.until.obj.id(cx.selected)?;
    let qty = super::s2::compile_quantity(args.until.qty, cx)?;
    let anchor = super::anchor_tile(args.anchor.as_ref())?;
    let radius = u8::try_from(args.radius).map_err(|_| CompileError::code("invalid-args"))?;
    let duration = Duration::from_millis(args.settle_ms);

    Ok(Arc::new(Plan {
        targets,
        item_id,
        qty,
        anchor,
        radius,
        duration,
        no_target_wait_ticks,
    }))
}

fn selected_targets(
    selected: &SelectedGameData,
    selector: &str,
) -> Result<(Arc<[Target]>, u64), CompileError> {
    let names = selected
        .npc_names()
        .ok_or_else(|| CompileError::code("thieving-npc-facts-unavailable"))?;
    let alias_match = names
        .rows
        .iter()
        .any(|row| row.config.eq_ignore_ascii_case(selector));
    let mut targets = Vec::new();
    for row in names
        .rows
        .iter()
        .filter(|row| selects_row(row, selector, alias_match))
    {
        push_row_targets(selected, row, &mut targets)?;
    }
    if targets.is_empty() {
        return Err(CompileError::code("unresolved-thieving-npc"));
    }
    // The empty-anchor wait covers the longest selected respawn window plus
    // one observed tick for the `PLAYER_INFO` that carries the spawn.
    let no_target_wait_ticks = targets
        .iter()
        .map(|target| u64::from(target.respawn_ticks))
        .max()
        .unwrap_or_default()
        .saturating_add(1);
    Ok((Arc::from(targets), no_target_wait_ticks))
}

fn selects_row(row: &NpcNameRow, selector: &str, alias_match: bool) -> bool {
    if alias_match {
        row.config.eq_ignore_ascii_case(selector)
    } else {
        row.display
            .as_deref()
            .is_some_and(|display| display.eq_ignore_ascii_case(selector))
    }
}

fn has_op(row: &NpcNameRow, op: &str) -> bool {
    row.ops
        .iter()
        .any(|candidate| candidate.eq_ignore_ascii_case(op))
}

fn push_row_targets(
    selected: &SelectedGameData,
    row: &NpcNameRow,
    targets: &mut Vec<Target>,
) -> Result<(), CompileError> {
    let actions = [PICKPOCKET, STEAL_FROM]
        .into_iter()
        .filter(|action| has_op(row, action));
    let has_action = has_op(row, PICKPOCKET) || has_op(row, STEAL_FROM);
    if !has_action {
        return Ok(());
    }
    let required_level = selected
        .required_thieving_npc(row.id)
        .filter(|level| *level >= 1)
        .ok_or_else(|| CompileError::code("unknown-thieving-level"))?;
    let respawn_ticks = selected
        .thieving_npc_respawn_ticks(row.id)
        .ok_or_else(|| CompileError::code("unknown-thieving-respawn"))?;
    let display = row
        .display
        .as_deref()
        .filter(|display| !display.is_empty())
        .ok_or_else(|| CompileError::code("thieving-npc-name-unavailable"))?;
    for action in actions {
        targets.push(Target {
            id: row.id,
            display: Arc::from(display),
            action: Arc::from(action),
            required_level,
            respawn_ticks,
        });
    }
    Ok(())
}

struct Plan {
    targets: Arc<[Target]>,
    item_id: i32,
    qty: super::s2::QuantityPlan,
    anchor: Option<WorldTile>,
    radius: u8,
    duration: Duration,
    no_target_wait_ticks: u64,
}

impl StepPlan for Plan {
    fn begin(&self, cx: &mut StepContext<'_, '_>) -> Result<Box<dyn StepRun>, ActionError> {
        let qty = self.qty.evaluate_step(cx).ok_or_else(|| {
            ActionError::Unavailable(Arc::from("thieving quantity evidence unavailable"))
        })?;
        let handle = cx.tick.actions.begin::<Thieve>(
            ThieveActionArgs {
                targets: Arc::clone(&self.targets),
                item_id: self.item_id,
                goal_qty: qty,
                anchor: self.anchor,
                radius: self.radius,
                deadline: self.duration,
                no_target_wait_ticks: self.no_target_wait_ticks,
            },
            &mut cx.tick.cx,
        )?;
        Ok(Box::new(Run {
            handle: Some(handle),
            qty,
        }))
    }

    fn settle_timeout(&self) -> Duration {
        self.duration
    }
}

struct Run {
    handle: Option<ActionHandle<Thieve>>,
    qty: i32,
}

impl StepRun for Run {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        let Some(handle) = self.handle.as_ref() else {
            return Poll::Ready(Err(ActionError::Stale));
        };
        match cx.tick.actions.poll(handle, &mut cx.tick.cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok(held)) if held >= self.qty => Poll::Ready(Ok(StepOutcome {
                progress: None,
                evidence: cx.tick.cx.evidence(),
                receipt: None,
            })),
            Poll::Ready(Ok(_)) => Poll::Ready(Err(ActionError::Failed(Arc::from(
                "thieving action completed below its inventory goal",
            )))),
        }
    }

    fn cancel(&mut self, actions: &mut NativeActions) {
        if let Some(handle) = self.handle.take() {
            actions.cancel(handle);
        }
    }
}
