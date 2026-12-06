//! Production (`make`) compiled step and its use-on machine.

use super::super::{
    begin_approach_walk, loc_needs_approach, reach, settle_approach_walk, ApproachRecovery,
};
use super::*;
use crate::native_production::{MakeMachine, MakeRequest};
use crate::reach_rules::{Serve, Target};
use std::time::Duration;

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct MakeLoc {
    /// Symbolic location config name.
    pub(super) name: String,
    /// Optional loc operation. Omit it to use `use_item`, or the menu item, on this loc.
    #[serde(default)]
    pub(super) op: Option<String>,
}
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct MakeMenu {
    /// Symbolic item config name shown in the production menu.
    pub(super) obj: String,
    /// Source citation for the menu option.
    #[cfg_attr(feature = "path-schema", schemars(regex(pattern = r"\S")))]
    pub(super) source: String,
}
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct MakeUseItem {
    /// Symbolic item config name used on the loc to open the production menu.
    pub(super) obj: String,
    /// Source citation for the item that opens the menu.
    #[cfg_attr(feature = "path-schema", schemars(regex(pattern = r"\S")))]
    pub(super) source: String,
}
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(in crate::quester::families) struct MakeArgs {
    /// Optional loc trigger. With `op`, click that operation; without `op`,
    /// use `use_item`, or the menu item, on the loc. When omitted, the menu must already be open.
    #[serde(default)]
    pub(super) loc: Option<MakeLoc>,
    /// Required with `loc`; the authored approach anchor and its source.
    #[serde(default)]
    pub(super) anchor: Option<super::super::AnchorArg>,
    /// Symbolic product item config name.
    pub(super) product: String,
    /// Optional production-menu row, when it differs from the product.
    #[serde(default)]
    pub(super) menu: Option<MakeMenu>,
    /// Optional item used on the loc, when it differs from the menu row.
    /// Needs `loc` without `op`. When omitted, the menu row item is used.
    #[serde(default)]
    pub(super) use_item: Option<MakeUseItem>,
    /// Held-target quantity after this production step.
    pub(super) qty: QuantityDocument,
    /// Allow Make-X only when the exact fixed quantity is not posted.
    #[serde(default)]
    pub(super) make_x: bool,
}

#[derive(Clone)]
pub(super) struct MakeTrigger {
    pub(super) anchor: WorldTile,
    pub(super) loc_id: i32,
    pub(super) loc_name: Arc<str>,
    pub(super) op: Option<Arc<str>>,
    /// Inventory item used on the loc when `op` is absent.
    pub(super) use_item_id: i32,
}
pub(in crate::quester::families) fn compile_make(
    args: MakeArgs,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn StepPlan>, CompileError> {
    let qty = compile_quantity(args.qty, cx)?;
    if qty.fixed().is_some_and(|qty| qty < 1) {
        return Err(CompileError::code("invalid-make"));
    }
    let product_id = item(cx, &args.product)?.id;
    let menu_item_id = menu_item_id(cx, args.menu, product_id)?;
    let use_item_id = use_item_id(cx, args.use_item, args.loc.as_ref(), menu_item_id)?;
    let trigger = make_trigger(cx, args.loc, args.anchor, use_item_id)?;
    Ok(Arc::new(MakePlan {
        trigger,
        product_id,
        menu_item_id,
        items_per_process: make_items_per_process(&args.product),
        qty,
        make_x: args.make_x,
    }))
}

/// The production-menu item: the authored menu row, or the product when no row is given.
fn menu_item_id(
    cx: &CompileContext<'_>,
    menu: Option<MakeMenu>,
    product_id: i32,
) -> Result<i32, CompileError> {
    match menu {
        Some(menu) => {
            if menu.source.trim().is_empty() {
                return Err(CompileError::code("invalid-make-menu"));
            }
            Ok(item(cx, &menu.obj)?.id)
        }
        None => Ok(product_id),
    }
}

/// The item used on the loc: the authored `use_item`, or the menu item when it is omitted.
fn use_item_id(
    cx: &CompileContext<'_>,
    use_item: Option<MakeUseItem>,
    loc: Option<&MakeLoc>,
    menu_item_id: i32,
) -> Result<i32, CompileError> {
    match use_item {
        Some(use_item) => {
            // The item is used on the loc, so it needs a loc and no loc op.
            if use_item.source.trim().is_empty() || loc.is_none_or(|loc| loc.op.is_some()) {
                return Err(CompileError::code("invalid-make-use-item"));
            }
            Ok(item(cx, &use_item.obj)?.id)
        }
        None => Ok(menu_item_id),
    }
}

/// The loc trigger with its approach anchor, when both are authored.
fn make_trigger(
    cx: &CompileContext<'_>,
    loc: Option<MakeLoc>,
    approach: Option<super::super::AnchorArg>,
    use_item_id: i32,
) -> Result<Option<MakeTrigger>, CompileError> {
    match (loc, approach) {
        (Some(loc_arg), Some(anchor_arg)) => {
            if anchor_arg.source.trim().is_empty() {
                return Err(CompileError::code("invalid-make"));
            }
            let loc = cx.selected.loc_by_config(&loc_arg.name).ok_or_else(|| {
                CompileError::code("unresolved-loc").with_detail(loc_arg.name.as_str())
            })?;
            if let Some(op) = loc_arg.op.as_ref() {
                if !loc
                    .ops
                    .iter()
                    .any(|candidate| candidate.eq_ignore_ascii_case(op))
                {
                    return Err(CompileError::code("unsupported-loc-op"));
                }
            }
            Ok(Some(MakeTrigger {
                anchor: anchor(anchor_arg.tile),
                loc_id: loc.id,
                loc_name: Arc::from(loc.display.as_deref().unwrap_or(&loc_arg.name)),
                op: loc_arg.op.map(Arc::from),
                use_item_id,
            }))
        }
        (None, None) => Ok(None),
        _ => Err(CompileError::code("invalid-make-trigger")),
    }
}

/// Revision-289 production yields come from server `cut_logs.dbrow` and
/// `smithing.dbrow` rows. The product data schema omits these rows, so keep
/// this map and test it against `production_yields.r289.fixture`.
/// Unknown products yield one item per process.
pub(super) fn make_items_per_process(product: &str) -> i32 {
    match product {
        // `cut_logs.dbrow:4` says `data=shafts,15`.
        "arrow_shaft" => 15,
        // Smithing dart-tip rows set `product_amount` to 10 (`:1127`).
        "bronze_dart_tip" | "iron_dart_tip" | "steel_dart_tip" | "mithril_dart_tip"
        | "adamant_dart_tip" | "rune_dart_tip" => 10,
        // Smithing arrowhead rows set `product_amount` to 15 (`:1193`).
        "bronze_arrowheads" | "iron_arrowheads" | "steel_arrowheads" | "mithril_arrowheads"
        | "adamant_arrowheads" | "rune_arrowheads" => 15,
        // Smithing knife rows set `product_amount` to 5 (`:1259`).
        "bronze_knife" | "iron_knife" | "steel_knife" | "mithril_knife" | "adamant_knife"
        | "rune_knife" => 5,
        // The smithing nails row sets `product_amount` to 2 (`:1347`).
        "nails" => 2,
        _ => 1,
    }
}

const MAKE_SETTLE_TIMEOUT: Duration = Duration::from_secs(2 * 60);

pub(super) struct MakePlan {
    pub(super) trigger: Option<MakeTrigger>,
    pub(super) product_id: i32,
    pub(super) menu_item_id: i32,
    pub(super) items_per_process: i32,
    pub(super) qty: QuantityPlan,
    pub(super) make_x: bool,
}
impl StepPlan for MakePlan {
    fn begin(&self, cx: &mut StepContext<'_, '_>) -> Result<Box<dyn StepRun>, ActionError> {
        let qty = self.qty.evaluate_step(cx).ok_or_else(|| {
            ActionError::Unavailable(Arc::from("production quantity evidence unavailable"))
        })?;
        Ok(Box::new(MakeRun {
            trigger_plan: self.trigger.clone(),
            request: MakeRequest {
                product_id: self.product_id,
                menu_id: self.menu_item_id,
                qty,
                items_per_process: self.items_per_process,
                after_trigger: false,
                make_x: self.make_x,
            },
            small_handle: None,
            trigger_reach: None,
            recovery: ApproachRecovery::default(),
            make: None,
        }))
    }
    fn settle_timeout(&self) -> Duration {
        MAKE_SETTLE_TIMEOUT
    }
}

#[expect(
    clippy::large_enum_variant,
    reason = "Keep the measured 248 B PrereqWalk inline in the 1272 B MakeRun; a box adds one heap allocation per running Make walk."
)]
pub(super) enum MakeSmallHandle {
    Walk(PrereqWalk),
    UseOn(ActionHandle<super::super::UseOnAction>),
}

pub(super) struct MakeRun {
    pub(super) trigger_plan: Option<MakeTrigger>,
    pub(super) request: MakeRequest,
    pub(super) small_handle: Option<MakeSmallHandle>,
    pub(super) trigger_reach: Option<PrereqReach>,
    pub(super) recovery: ApproachRecovery,
    pub(super) make: Option<ActionHandle<MakeMachine>>,
}

pub(super) fn make_use_on_request(
    trigger: &MakeTrigger,
    loc: &api::snapshot::LocView,
    cx: &ActionContext<'_>,
) -> Result<crate::interact::InteractReq, ActionError> {
    let use_item_id = trigger.use_item_id;
    let held = match cx.snapshot().inventory() {
        Some(items) => items
            .value
            .iter()
            .find(|item| item.def.id == use_item_id && item.count > 0),
        None => None,
    };
    let source_item = held.ok_or_else(|| {
        ActionError::Unavailable(Arc::from("production trigger item is not held"))
    })?;
    let item_name = source_item.def.name.as_ref().ok_or_else(|| {
        ActionError::Unavailable(Arc::from("production trigger item name is unavailable"))
    })?;
    Ok(crate::interact::InteractReq::UseOn {
        name: item_name.clone(),
        kind: "loc".to_owned(),
        target_name: Some(trigger.loc_name.to_string()),
        x: loc.tile.x,
        z: loc.tile.z,
        level: loc.tile.level,
        index: None,
        source_item_id: Some(use_item_id),
        source_item_slot: Some(source_item.slot),
        target_item_id: Some(trigger.loc_id),
        target_item_slot: None,
    })
}

impl MakeRun {
    /// Polls the walk or use-on request that is in flight. `Ready(Ok(true))` when a use-on
    /// request was accepted, and `Ready(Ok(false))` when none is in flight.
    fn poll_small(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<bool, ActionError>> {
        match &mut self.small_handle {
            None => Poll::Ready(Ok(false)),
            Some(MakeSmallHandle::Walk(handle)) => {
                match handle.poll(cx.tick.actions, &mut cx.tick.cx, cx.tick.state) {
                    Poll::Pending => Poll::Pending,
                    Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
                    Poll::Ready(Ok(receipt)) => {
                        self.small_handle = None;
                        std::task::ready!(settle_approach_walk(
                            &mut self.recovery,
                            receipt,
                            &cx.tick.cx,
                        ))?;
                        Poll::Ready(Ok(false))
                    }
                }
            }
            Some(MakeSmallHandle::UseOn(handle)) => {
                match cx.tick.actions.poll(handle, &mut cx.tick.cx) {
                    Poll::Pending => Poll::Pending,
                    Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
                    Poll::Ready(Ok(_)) => {
                        self.small_handle = None;
                        Poll::Ready(Ok(true))
                    }
                }
            }
        }
    }

    /// Polls the trigger reach. `Ready(Ok(true))` when the trigger was accepted, and
    /// `Ready(Ok(false))` when no trigger reach is in flight.
    fn poll_trigger_reach(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<bool, ActionError>> {
        let Some(handle) = &mut self.trigger_reach else {
            return Poll::Ready(Ok(false));
        };
        match handle.poll(cx.tick.actions, &mut cx.tick.cx, cx.tick.state) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok(false)) => Poll::Ready(Err(ActionError::Failed(Arc::from(
                "production trigger failed",
            )))),
            Poll::Ready(Ok(true)) => Poll::Ready(Ok(true)),
        }
    }

    /// Starts the loc trigger: a walk to its anchor or the loc, or a click or use-on request.
    /// Every outcome of this pass is `Pending` or an error.
    fn begin_trigger(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        trigger: &MakeTrigger,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        let here = cx
            .tick
            .cx
            .snapshot()
            .local_player()
            .map(|player| player.value.player.network);
        let pick = reach::choose_loc(
            &cx.tick.cx,
            reach::LocQuery {
                id: Some(trigger.loc_id),
                name: None,
                op: trigger.op.as_deref(),
                target_tile: None,
            },
            reach::Area::new(Some(trigger.anchor), reach::PROBE_RADIUS),
            &reach::Avoid::default(),
        );
        let locally_reachable = pick.reachable().is_some();
        if !locally_reachable && !here.is_some_and(|here| reach::within(here, trigger.anchor, 6)) {
            self.small_handle = Some(MakeSmallHandle::Walk(std::task::ready!(
                begin_approach_walk(
                    &mut self.recovery,
                    reach::walk_request(trigger.anchor, 4, None, cx.required_after),
                    cx,
                )
            )?));
            return Poll::Pending;
        }
        let Some(loc) = pick.any() else {
            return Poll::Pending;
        };
        if let Some(approach) =
            loc_needs_approach(&cx.tick.cx, loc, locally_reachable, MAKE_SETTLE_TIMEOUT)
                .then(|| {
                    Target::loc(loc).walk(
                        cx.tick.cx.snapshot(),
                        Serve::Stand {
                            reachable: locally_reachable,
                        },
                        cx.required_after,
                    )
                })
                .flatten()
        {
            self.small_handle = Some(MakeSmallHandle::Walk(std::task::ready!(
                begin_approach_walk(&mut self.recovery, approach.request, cx,)
            )?));
            return Poll::Pending;
        }
        if let Some(op) = trigger.op.as_ref() {
            self.trigger_reach = Some(std::task::ready!(crate::native::defer_budget(
                PrereqReach::begin(
                    reach::ReachArgs {
                        kind: reach::ReachKind::Loc {
                            id: Some(trigger.loc_id),
                            name: Some(Arc::clone(&trigger.loc_name)),
                        },
                        op: Arc::clone(op),
                        anchor: Some(trigger.anchor),
                        radius: 8,
                        wait_if_missing: true,
                        target_tile: None,
                        reachable_only: false,
                        approach: Default::default(),
                    },
                    cx.tick.actions,
                    &mut cx.tick.cx,
                )
            ))?);
        } else {
            let request = make_use_on_request(trigger, loc, &cx.tick.cx)?;
            self.small_handle = Some(MakeSmallHandle::UseOn(std::task::ready!(
                crate::native::defer_budget(
                    cx.tick
                        .actions
                        .begin::<super::super::UseOnAction>(request, &mut cx.tick.cx,)
                )
            )?));
        }
        Poll::Pending
    }

    /// Polls the production machine. A receipt that covers the quantity completes the step;
    /// a closed menu without a loc trigger to retry fails it.
    fn poll_make(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        let Some(handle) = self.make.as_ref() else {
            return Poll::Pending;
        };
        match cx.tick.actions.poll(handle, &mut cx.tick.cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok(receipt)) if receipt.held >= self.request.qty => {
                Poll::Ready(Ok(done(cx)))
            }
            Poll::Ready(Ok(_)) => {
                self.make = None;
                if self.trigger_plan.is_none() {
                    return Poll::Ready(Err(ActionError::Blocked(Arc::from(
                        "production menu closed before the held target; add a loc trigger to retry",
                    ))));
                }
                Poll::Pending
            }
        }
    }
}

impl StepRun for MakeRun {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        if self.request.qty <= 0 {
            return Poll::Ready(Ok(done(cx)));
        }
        let mut accepted = std::task::ready!(self.poll_small(cx))?;
        if self.small_handle.is_none()
            && self.trigger_reach.is_none()
            && self.make.is_none()
            && !accepted
        {
            if let Some(trigger) = self.trigger_plan.clone() {
                return self.begin_trigger(cx, &trigger);
            }
            self.make = Some(
                cx.tick
                    .actions
                    .begin::<MakeMachine>(self.request.clone(), &mut cx.tick.cx)?,
            );
        }
        accepted |= std::task::ready!(self.poll_trigger_reach(cx))?;
        if accepted {
            self.trigger_reach = None;
            self.small_handle = None;
            self.request.after_trigger = true;
            self.make = Some(
                cx.tick
                    .actions
                    .begin::<MakeMachine>(self.request.clone(), &mut cx.tick.cx)?,
            );
            if !cx.tick.cx.may_continue_this_tick() {
                return Poll::Pending;
            }
        }
        self.poll_make(cx)
    }
    fn cancel(&mut self, _actions: &mut NativeActions) {
        if let Some(MakeSmallHandle::Walk(walk)) = self.small_handle.as_mut() {
            walk.cancel();
        }
        if let Some(trigger) = self.trigger_reach.as_mut() {
            trigger.cancel();
        }
        self.small_handle = None;
        self.trigger_reach = None;
        self.make = None;
    }
}
