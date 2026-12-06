//! Equip, unequip and equipment-only predicate.

use super::*;

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(in crate::quester::families) struct EquipArgs {
    /// Symbolic item config name; omitted only when stripping all equipment.
    #[serde(default)]
    pub(super) obj: Option<String>,
    /// Strip all worn items when `obj` is omitted.
    #[serde(default)]
    pub(super) all: bool,
}
pub(in crate::quester::families) fn compile_equip(
    args: EquipArgs,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn StepPlan>, CompileError> {
    compile_equipment(args, cx, true)
}
pub(in crate::quester::families) fn compile_unequip(
    args: EquipArgs,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn StepPlan>, CompileError> {
    compile_equipment(args, cx, false)
}
pub(super) fn compile_equipment(
    args: EquipArgs,
    cx: &CompileContext<'_>,
    wear: bool,
) -> Result<Arc<dyn StepPlan>, CompileError> {
    let request = if !wear && args.all && args.obj.is_none() {
        EquipmentRequest::Strip {
            keep: Arc::from(cx.keep_ids),
        }
    } else {
        let obj = args.obj.ok_or_else(|| CompileError::code("missing-obj"))?;
        let item = item(cx, &obj)?;
        if wear {
            EquipmentRequest::Wear {
                id: item.id,
                name: item.name,
            }
        } else {
            EquipmentRequest::Unequip {
                id: item.id,
                name: item.name,
            }
        }
    };
    Ok(Arc::new(EquipmentPlan { request }))
}
pub(super) struct EquipmentPlan {
    pub(super) request: EquipmentRequest,
}
impl StepPlan for EquipmentPlan {
    fn begin(&self, cx: &mut StepContext<'_, '_>) -> Result<Box<dyn StepRun>, ActionError> {
        let equipment = cx
            .tick
            .actions
            .begin::<EquipmentMachine>(self.request.clone(), &mut cx.tick.cx)?;
        Ok(Box::new(EquipmentRun { equipment }))
    }
}
pub(super) struct EquipmentRun {
    pub(super) equipment: ActionHandle<EquipmentMachine>,
}
impl StepRun for EquipmentRun {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        match cx.tick.actions.poll(&self.equipment, &mut cx.tick.cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok(_)) => Poll::Ready(Ok(done(cx))),
        }
    }
    fn cancel(&mut self, _actions: &mut NativeActions) {}
}

#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(in crate::quester::families) struct EquipmentOnlyArgs {
    /// Exact set of object aliases that must be worn; an empty list requires no equipment.
    pub(super) objs: Vec<String>,
}

pub(in crate::quester::families) fn compile_equipment_only(
    args: EquipmentOnlyArgs,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    let mut ids = args
        .objs
        .iter()
        .map(|alias| item_id(cx, alias))
        .collect::<Result<Vec<_>, _>>()?;
    ids.sort_unstable();
    ids.dedup();
    Ok(Arc::new(EquipmentOnly {
        ids: Arc::from(ids),
    }))
}

pub(super) struct EquipmentOnly {
    pub(super) ids: Arc<[i32]>,
}

impl PredicatePlan for EquipmentOnly {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        let Some(equipment) = cx.cx.snapshot().equipment() else {
            return Truth::Unknown;
        };
        let exact = equipment
            .value
            .iter()
            .all(|item| item.count <= 0 || self.ids.contains(&item.def.id))
            && self.ids.iter().all(|id| worn(equipment.value, *id));
        if exact {
            Truth::True
        } else {
            Truth::False
        }
    }
}

/// Whether an item of the id is worn.
fn worn(equipment: &[api::snapshot::ItemView], id: i32) -> bool {
    equipment
        .iter()
        .any(|item| item.count > 0 && item.def.id == id)
}
