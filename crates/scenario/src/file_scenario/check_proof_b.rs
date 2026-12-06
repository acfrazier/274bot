//! Snapshot-proof parsing, group A: the `SnapshotProof` predicates that read
//! item, quest and NPC-presence state against the current game snapshot.

use serde_json::{Map, Value};

use super::args::{coordinates, take_bool, take_i32_list, take_int, take_string, take_usize_list};
use super::check::FileCheck;
use super::snapshot_proof::SnapshotProof;

pub(super) fn parse_snapshot(
    name: &str,
    args: &mut Map<String, Value>,
) -> Result<Option<FileCheck>, String> {
    let check = match name {
        "item_id_any" | "bank_item_id_any" => {
            let ids = take_i32_list(args, "ids", 0, i32::MAX)?;
            let count = take_int(args, "count", 0, i32::MAX)?;
            Some(FileCheck::Snapshot(if name == "item_id_any" {
                SnapshotProof::ItemIdAny { ids, count }
            } else {
                SnapshotProof::BankItemIdAny { ids, count }
            }))
        }
        "quest_done" => Some(FileCheck::Snapshot(SnapshotProof::QuestDone {
            name: take_string(args, "name")?,
        })),
        "npc_ids_absent_near" => Some(FileCheck::Snapshot(SnapshotProof::NpcIdsAbsentNear {
            ids: take_usize_list(args, "ids", 0, i32::MAX)?,
            radius: take_int(args, "radius", 0, 16383)?,
        })),
        _ => return parse_item_presence(name, args),
    };
    Ok(check)
}

fn parse_item_presence(
    name: &str,
    args: &mut Map<String, Value>,
) -> Result<Option<FileCheck>, String> {
    let check = match name {
        "ground_item_ids_absent_near" => {
            let ids = take_i32_list(args, "ids", 0, i32::MAX)?;
            let (x, z, level) = coordinates(args)?;
            Some(FileCheck::Snapshot(
                SnapshotProof::GroundItemIdsAbsentNear {
                    ids,
                    x,
                    z,
                    level,
                    radius: take_int(args, "radius", 0, 16383)?,
                },
            ))
        }
        "npc_name_near" => {
            let name = take_string(args, "name")?;
            let (x, z, level) = coordinates(args)?;
            Some(FileCheck::Snapshot(SnapshotProof::NpcNameNear {
                name,
                x,
                z,
                level,
                radius: take_int(args, "radius", 0, 16383)?,
            }))
        }
        "npc_name_targeting_local" => {
            Some(FileCheck::Snapshot(SnapshotProof::NpcNameTargetingLocal {
                name: take_string(args, "name")?,
            }))
        }
        "local_targeting_npc_name" => {
            Some(FileCheck::Snapshot(SnapshotProof::LocalTargetingNpcName {
                name: take_string(args, "name")?,
            }))
        }
        "npc_name_unengaged_in_sight" => Some(FileCheck::Snapshot(
            SnapshotProof::NpcNameUnengagedInSight {
                name: take_string(args, "name")?,
                radius: take_int(args, "radius", 0, 16383)?,
            },
        )),
        "loc_action_near" => {
            let (x, z, level) = coordinates(args)?;
            Some(FileCheck::Snapshot(SnapshotProof::LocActionNear {
                id: take_int(args, "id", 0, i32::MAX)?,
                x,
                z,
                level,
                radius: take_int(args, "radius", 0, 16383)?,
                action: take_string(args, "action")?,
                present: take_bool(args, "present")?,
            }))
        }
        _ => return Ok(None),
    };
    Ok(check)
}
