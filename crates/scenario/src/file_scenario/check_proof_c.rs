//! Snapshot-proof parsing, group B: the `SnapshotProof` predicates that read
//! location, dialogue and quest-progress state against the current game
//! snapshot.

use serde_json::{Map, Value};

use super::args::{
    handle, optional_int, optional_text, take_int, take_string, take_string_list, take_tile,
};
use super::check::FileCheck;
use super::snapshot_proof::SnapshotProof;

pub(super) fn parse_snapshot_b(
    name: &str,
    args: &mut Map<String, Value>,
) -> Result<Option<FileCheck>, String> {
    let check = match name {
        "loc" => Some(FileCheck::Snapshot(SnapshotProof::Loc {
            at: take_tile(args, "at")?,
            name: optional_text(args, "name")?,
            form: optional_int(args, "form", 0, i32::MAX)?,
            options: take_string_list(args, "options")?,
            first_option: optional_text(args, "first_option")?,
            no_option: optional_text(args, "no_option")?,
        })),
        "visited_within" => {
            let min_x = take_int(args, "min_x", 0, 16383)?;
            let max_x = take_int(args, "max_x", min_x, 16383)?;
            let min_z = take_int(args, "min_z", 0, 16383)?;
            let max_z = take_int(args, "max_z", min_z, 16383)?;
            Some(FileCheck::Snapshot(SnapshotProof::VisitedWithin {
                min_x,
                max_x,
                min_z,
                max_z,
                level: take_int(args, "level", 0, 3)?,
            }))
        }
        "chat" => Some(FileCheck::Snapshot(SnapshotProof::Chat {
            needle: take_string(args, "needle")?,
        })),
        "fresh_tutorial" => Some(FileCheck::Snapshot(SnapshotProof::FreshTutorial {
            since: handle(args, "since")?,
        })),
        _ => return parse_fresh_dialogue(name, args),
    };
    Ok(check)
}

fn parse_fresh_dialogue(
    name: &str,
    args: &mut Map<String, Value>,
) -> Result<Option<FileCheck>, String> {
    let check = match name {
        "fresh_chat" => Some(FileCheck::Snapshot(SnapshotProof::FreshChat {
            needle: take_string(args, "needle")?,
            since: handle(args, "since")?,
        })),
        "fresh_chat_since_previous_step" => Some(FileCheck::Snapshot(
            SnapshotProof::FreshChatSincePreviousStep {
                needle: take_string(args, "needle")?,
                since: handle(args, "since")?,
            },
        )),
        "fresh_quest_completion" => {
            Some(FileCheck::Snapshot(SnapshotProof::FreshQuestCompletion {
                chat_needle: take_string(args, "chat_needle")?,
                main_root_component_id: take_int(args, "main_root_component_id", 0, i32::MAX)?,
                component_id: take_int(args, "component_id", 0, i32::MAX)?,
                text: take_string(args, "text")?,
                since: handle(args, "since")?,
            }))
        }
        "clue_replaced" => Some(FileCheck::Snapshot(SnapshotProof::ClueReplaced {
            seeded: take_int(args, "seeded", 0, i32::MAX)?,
            since: handle(args, "since")?,
        })),
        _ => return parse_inventory_delta(name, args),
    };
    Ok(check)
}

fn parse_inventory_delta(
    name: &str,
    args: &mut Map<String, Value>,
) -> Result<Option<FileCheck>, String> {
    let check = match name {
        "stat_xp_gain" => Some(FileCheck::Snapshot(SnapshotProof::StatXpGain {
            id: take_int(args, "id", 0, 24)?,
            min: take_int(args, "min", 0, i32::MAX)?,
            since: handle(args, "since")?,
        })),
        "fresh_stat_xp_gain" => Some(FileCheck::Snapshot(SnapshotProof::FreshStatXpGain {
            id: take_int(args, "id", 0, 24)?,
            min: take_int(args, "min", 0, i32::MAX)?,
            since: handle(args, "since")?,
        })),
        "xp_delta" => Some(FileCheck::Snapshot(SnapshotProof::XpDelta {
            id: take_int(args, "id", 0, 24)?,
            min: take_int(args, "min", 0, i32::MAX)?,
            since: handle(args, "since")?,
        })),
        "product_delta" => Some(FileCheck::Snapshot(SnapshotProof::ProductDelta {
            id: take_int(args, "id", 0, i32::MAX)?,
            count: take_int(args, "count", 0, i32::MAX)?,
            since: handle(args, "since")?,
        })),
        "input_consumed" => Some(FileCheck::Snapshot(SnapshotProof::InputConsumed {
            id: take_int(args, "id", 0, i32::MAX)?,
            count: take_int(args, "count", 0, i32::MAX)?,
            since: handle(args, "since")?,
        })),
        _ => return Ok(None),
    };
    Ok(check)
}
