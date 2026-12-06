//! Target selection and search-area compilation for the `combat` step.
use super::super::resolve_npc;
use super::args::{AreaArg, AttackerArgs, NpcArg, PickArg, TargetArgs};
use super::*;
use crate::combat::{Pick, Target};
use api::gather_methods::SceneRegionInput;

pub(super) fn compile_target(
    args: TargetArgs,
    cx: &CompileContext<'_>,
) -> Result<Target, CompileError> {
    let target_count = [
        args.npc.is_some(),
        args.attacker.is_some(),
        args.player.is_some(),
    ]
    .into_iter()
    .filter(|present| *present)
    .count();
    if target_count != 1 {
        return Err(CompileError::code("invalid-combat-target"));
    }
    if let Some(name) = args.player {
        let npc_only_options = args.pick.is_some() || args.not_targeting_others.is_some();
        return player_target(&name, npc_only_options);
    }
    if let Some(npc) = args.npc {
        return npc_target(npc, args.pick, args.not_targeting_others, cx);
    }
    if args.pick.is_some() || args.not_targeting_others.is_some() {
        return Err(CompileError::code("invalid-combat-target"));
    }
    attacker_target(args.attacker)
}

fn player_target(name: &str, npc_only_options: bool) -> Result<Target, CompileError> {
    let name = name.trim();
    if name.is_empty() || name.len() > crate::api_combat::MAX_NAME_BYTES || npc_only_options {
        return Err(CompileError::code("invalid-combat-target"));
    }
    Ok(Target::Player {
        name: Arc::from(name),
    })
}

fn npc_target(
    npc: NpcArg,
    pick: Option<PickArg>,
    not_targeting_others: Option<bool>,
    cx: &CompileContext<'_>,
) -> Result<Target, CompileError> {
    let not_targeting_others =
        not_targeting_others.ok_or_else(|| CompileError::code("invalid-combat-target"))?;
    let pick = match pick.ok_or_else(|| CompileError::code("invalid-combat-target"))? {
        PickArg::Nearest => Pick::Nearest,
        PickArg::Random => Pick::Random,
        PickArg::LowestHealth => Pick::LowestHealth,
    };
    let names = match npc {
        NpcArg::One(name) => vec![name],
        NpcArg::Many(names) => names,
    };
    if names.is_empty() {
        return Err(CompileError::code("invalid-combat-target"));
    }
    let types = resolve_npc_types(names, cx)?;
    Ok(Target::Npc {
        types: Arc::from(types),
        pick,
        not_targeting_others,
    })
}

fn resolve_npc_types(
    names: Vec<String>,
    cx: &CompileContext<'_>,
) -> Result<Vec<i32>, CompileError> {
    let mut types = Vec::with_capacity(names.len());
    for name in names {
        let id = resolve_npc(cx, &name)?;
        if types.contains(&id) {
            return Err(CompileError::code("duplicate-combat-target"));
        }
        types.push(id);
    }
    Ok(types)
}

fn attacker_target(attacker: Option<AttackerArgs>) -> Result<Target, CompileError> {
    let Some(attacker) = attacker else {
        return Err(CompileError::code("invalid-combat-target"));
    };
    if !attacker.npcs && !attacker.players {
        return Err(CompileError::code("invalid-combat-target"));
    }
    Ok(Target::Attacker {
        npcs: attacker.npcs,
        players: attacker.players,
    })
}

pub(super) fn compile_search_bounds(
    area: Option<AreaArg>,
    cx: &CompileContext<'_>,
) -> Result<Option<Arc<[SceneRegionInput]>>, CompileError> {
    let Some(area) = area else {
        return Ok(None);
    };
    let boxes = search_boxes(area, cx)?;
    if boxes.is_empty() {
        return Err(CompileError::code("invalid-combat-area"));
    }
    let mut bounds = Vec::with_capacity(boxes.len());
    for [x1, z1, x2, z2, level] in boxes {
        if !in_scene_bounds(x1, z1, x2, z2, level) {
            return Err(CompileError::code("invalid-combat-area"));
        }
        bounds.push(SceneRegionInput {
            min_x: x1.min(x2),
            min_z: z1.min(z2),
            max_x: x1.max(x2),
            max_z: z1.max(z2),
            level,
        });
    }
    Ok(Some(Arc::from(bounds)))
}

fn search_boxes(area: AreaArg, cx: &CompileContext<'_>) -> Result<Vec<[i32; 5]>, CompileError> {
    match area {
        AreaArg::Named(name) => cx
            .areas
            .get(&name)
            .cloned()
            .ok_or_else(|| CompileError::code("unknown-area")),
        AreaArg::Inline(area) => {
            if area.source.trim().is_empty() {
                return Err(CompileError::code("tile-source-required"));
            }
            let mut boxes = area.boxes.unwrap_or_default();
            boxes.extend(area.one);
            Ok(boxes)
        }
    }
}

fn in_scene_bounds(x1: i32, z1: i32, x2: i32, z2: i32, level: i32) -> bool {
    (0..=16383).contains(&x1)
        && (0..=16383).contains(&z1)
        && (0..=16383).contains(&x2)
        && (0..=16383).contains(&z2)
        && (0..=3).contains(&level)
}
