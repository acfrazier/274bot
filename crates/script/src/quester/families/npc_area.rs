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
        npcs.iter().any(|npc| {
            npc.r#type == Some(self.npc as usize)
                && self
                    .boxes
                    .iter()
                    .any(|area| super::super::path::box_contains(*area, npc.network))
        })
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

#[cfg(test)]
mod tests {
    use super::*;
    use api::{snapshot::NpcView, WorldTile};

    fn npc(kind: Option<usize>, network: WorldTile) -> NpcView {
        NpcView {
            index: 1,
            r#type: kind,
            name: None,
            actions: vec![],
            tile: network,
            distance: 0,
            animation: -1,
            animation_frame: 0,
            pose_animation: -1,
            orientation: 0,
            target_orientation: 0,
            overhead_text: None,
            spot_animation: -1,
            spot_animation_stamp: -1,
            health: 1,
            total_health: 1,
            face_entity: -1,
            target: None,
            moving: false,
            running: false,
            in_combat: false,
            level: 1,
            size: 1,
            network,
            x: 0,
            z: 0,
            yaw: 0,
        }
    }

    #[test]
    fn area_matching_requires_exact_type_and_box_level() {
        let plan = NpcInArea {
            npc: 42,
            boxes: Arc::from([[10, 20, 12, 22, 1]]),
        };
        let inside = WorldTile {
            x: 11,
            z: 21,
            level: 1,
        };
        assert!(plan.contains(&[npc(Some(42), inside)]));
        assert!(!plan.contains(&[]));
        assert!(!plan.contains(&[npc(Some(42), WorldTile { level: 0, ..inside })]));
        assert!(!plan.contains(&[npc(Some(43), inside)]));
        assert!(!plan.contains(&[npc(Some(42), WorldTile { x: 13, ..inside })]));
    }
}
