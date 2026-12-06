use super::super::compile::{CompileContext, CompileError, PredicateContext, PredicatePlan};
use api::selected::Truth;
use serde::Deserialize;
use std::sync::Arc;

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct Args {
    /// Symbolic NPC config name.
    npc: String,
    /// Named Path area whose boxes are tested.
    area: String,
}

pub(super) fn compile(
    args: Args,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    let npc = super::resolve_npc(cx, &args.npc)?;
    let boxes = cx
        .areas
        .get(&args.area)
        .ok_or_else(|| CompileError::code("unresolved-area"))?;
    Ok(Arc::new(NpcInArea {
        npc,
        boxes: Arc::from(boxes.as_slice()),
    }))
}

struct NpcInArea {
    npc: i32,
    boxes: Arc<[[i32; 5]]>,
}

impl NpcInArea {
    fn contains(&self, npcs: &[api::snapshot::NpcView]) -> bool {
        npcs.iter()
            .any(|npc| npc.r#type == Some(self.npc as usize) && self.in_a_box(npc))
    }

    fn in_a_box(&self, npc: &api::snapshot::NpcView) -> bool {
        self.boxes
            .iter()
            .any(|area| super::super::path::box_contains(*area, npc.network))
    }
}

impl PredicatePlan for NpcInArea {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        let Some(npcs) = cx.cx.snapshot().npcs() else {
            return Truth::Unknown;
        };
        super::truth(self.contains(npcs.value))
    }
}
