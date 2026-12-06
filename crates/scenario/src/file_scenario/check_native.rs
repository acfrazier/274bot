//! Native and world-proof parsing: the predicate names whose checks read the
//! live game state directly (no journal, no snapshot proof). Each helper
//! returns `Ok(None)` when the name is not one of this group's predicates.

use serde_json::{Map, Value};

use crate::Proof;

use super::args::{
    bool_value, coordinates, object, optional_int, optional_text, take_int, take_string_list,
    tile_value,
};
use super::check::FileCheck;
use super::snapshot_proof::SnapshotProof;

pub(super) fn parse_native_a(
    name: &str,
    args: &mut Map<String, Value>,
) -> Result<Option<FileCheck>, String> {
    use Proof as P;
    let check = match name {
        "bank_open" => Some(FileCheck::Native(P::BankOpen)),
        "chat_closed" => Some(FileCheck::Native(P::ChatClosed)),
        "no_active_continue" => Some(FileCheck::Native(P::NoActiveContinue)),
        "chat_choice" => Some(FileCheck::Native(P::ChatChoice)),
        "active_continue" => Some(FileCheck::Native(P::ActiveContinue)),
        "tutorial_closed" => Some(FileCheck::Native(P::TutorialClosed)),
        "essence_mine" => Some(FileCheck::Native(P::EssenceMine)),
        "side_tab_available" => Some(FileCheck::Native(P::SideTabAvailable {
            index: take_int(args, "index", 0, i32::MAX)?,
        })),
        "amount_prompt" => Some(FileCheck::Native(P::AmountPrompt)),
        _ => return Ok(None),
    };
    Ok(check)
}

pub(super) fn parse_native_b(
    name: &str,
    args: &mut Map<String, Value>,
) -> Result<Option<FileCheck>, String> {
    use Proof as P;
    let check = match name {
        "ingame_scene_2" => Some(FileCheck::Native(P::IngameScene2)),
        "equipment_id" => Some(FileCheck::Native(P::EquipmentId {
            id: take_int(args, "id", 0, i32::MAX)?,
        })),
        "npc_at" => Some(FileCheck::Native(P::NpcAt {
            r#type: take_int(args, "type", 0, i32::MAX)? as usize,
            x: take_int(args, "x", 0, 16383)?,
            z: take_int(args, "z", 0, 16383)?,
        })),
        "npc_near" => Some(FileCheck::Native(P::NpcNear {
            r#type: take_int(args, "type", 0, i32::MAX)? as usize,
            radius: take_int(args, "radius", 0, 16383)?,
        })),
        "stat" => Some(FileCheck::Native(P::Stat {
            id: take_int(args, "id", 0, 24)?,
            min: take_int(args, "min", 0, i32::MAX)?,
        })),
        "stat_at_most" => Some(FileCheck::Native(P::StatAtMost {
            id: take_int(args, "id", 0, 24)?,
            max: take_int(args, "max", 0, i32::MAX)?,
        })),
        _ => return Ok(None),
    };
    Ok(check)
}

pub(super) fn parse_world(
    name: &str,
    args: &mut Map<String, Value>,
) -> Result<Option<FileCheck>, String> {
    let check = match name {
        "item_id"
        | "item_id_at_most"
        | "item_id_in_full_pack"
        | "bank_item_id"
        | "bank_item_id_at_most" => parse_item_id_family(name, args)?,
        "arrived" | "arrived_near" => parse_arrived(name, args)?,
        "arrived_ring" => parse_arrived_ring(args)?,
        "loc_id_near" => parse_loc_id_near(args)?,
        "render_view_ready" => parse_render_view_ready(args)?,
        "tile" if args.contains_key("unchanged_since") => Some(FileCheck::TileUnchanged(
            super::args::handle(args, "unchanged_since")?,
        )),
        "tile" => parse_tile(args)?,
        "npc" => parse_npc(args)?,
        _ => return Ok(None),
    };
    Ok(check)
}

fn parse_item_id_family(
    name: &str,
    args: &mut Map<String, Value>,
) -> Result<Option<FileCheck>, String> {
    use Proof as P;
    let id = take_int(args, "id", 0, i32::MAX)?;
    let count = take_int(args, "count", 0, i32::MAX)?;
    Ok(Some(FileCheck::Native(match name {
        "item_id" => P::ItemId { id, count },
        "item_id_at_most" => P::ItemIdAtMost { id, count },
        "item_id_in_full_pack" => P::ItemIdInFullPack { id, count },
        "bank_item_id" => P::BankItemId { id, count },
        _ => P::BankItemIdAtMost { id, count },
    })))
}

fn parse_arrived(name: &str, args: &mut Map<String, Value>) -> Result<Option<FileCheck>, String> {
    use Proof as P;
    let (x, z, level) = coordinates(args)?;
    Ok(Some(FileCheck::Native(if name == "arrived" {
        P::Arrived { x, z, level }
    } else {
        P::ArrivedNear {
            x,
            z,
            level,
            radius: take_int(args, "radius", 0, 16383)?,
        }
    })))
}

fn parse_arrived_ring(args: &mut Map<String, Value>) -> Result<Option<FileCheck>, String> {
    use Proof as P;
    let (x, z, level) = coordinates(args)?;
    let min = take_int(args, "min", 0, 16383)?;
    let max = take_int(args, "max", min, 16383)?;
    Ok(Some(FileCheck::Native(P::ArrivedRing {
        x,
        z,
        level,
        min,
        max,
    })))
}

fn parse_loc_id_near(args: &mut Map<String, Value>) -> Result<Option<FileCheck>, String> {
    use Proof as P;
    let (x, z, level) = coordinates(args)?;
    Ok(Some(FileCheck::Native(P::LocIdNear {
        id: take_int(args, "id", 0, i32::MAX)?,
        x,
        z,
        level,
        radius: take_int(args, "radius", 0, 16383)?,
    })))
}

fn parse_render_view_ready(args: &mut Map<String, Value>) -> Result<Option<FileCheck>, String> {
    use Proof as P;
    let (x, z, level) = coordinates(args)?;
    Ok(Some(FileCheck::Native(P::RenderViewReady {
        x,
        z,
        level,
        orbit_yaw: take_int(args, "orbit_yaw", 0, 2047)?,
        orbit_pitch: take_int(args, "orbit_pitch", 0, 2047)?,
    })))
}

fn parse_tile(args: &mut Map<String, Value>) -> Result<Option<FileCheck>, String> {
    let radius = optional_int(args, "radius", 0, 16383)?.unwrap_or(0);
    let (x, z, level) = if let Some(at) = args.remove("at") {
        let mut at = object(at, "at")?;
        let tile = coordinates(&mut at)?;
        super::args::empty(&at)?;
        tile
    } else {
        coordinates(args)?
    };
    Ok(Some(FileCheck::ExactTile {
        x,
        z,
        level,
        radius,
    }))
}

fn parse_npc(args: &mut Map<String, Value>) -> Result<Option<FileCheck>, String> {
    let type_id = take_int(args, "type", 0, i32::MAX)? as usize;
    let near = args
        .remove("near")
        .map(|value| tile_value(value, "near"))
        .transpose()?;
    let radius = optional_int(args, "radius", 0, 16383)?;
    let index = optional_int(args, "index", 0, i32::MAX)?.map(|value| value as usize);
    let form = optional_int(args, "form", 0, i32::MAX)?.map(|value| value as usize);
    let options = take_string_list(args, "options")?;
    let no_option = optional_text(args, "no_option")?;
    let sequence = optional_int(args, "sequence", -1, i32::MAX)?;
    let frame = optional_int(args, "frame", -1, i32::MAX)?;
    let present = args
        .remove("present")
        .map(|value| bool_value(&value, "present"))
        .transpose()?
        .unwrap_or(true);
    Ok(Some(FileCheck::Snapshot(SnapshotProof::Npc {
        type_id,
        near,
        radius,
        index,
        form,
        options,
        no_option,
        sequence,
        frame,
        present,
    })))
}
