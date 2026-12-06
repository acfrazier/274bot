//! The Cell projection: the site row's kept fields and the reply flag the
//! machine reads.

use super::super::wire::{parse_boxes, push_loc_ids, string_field};
use super::CellProj;
use crate::hunt::fight::Area;
use serde_json::Value;

const MAX_ATTEMPTS: u32 = 3;

pub(super) fn parse_proj(input: &Value) -> CellProj {
    let mut loc_ids = Vec::new();
    for key in ["route", "outLever", "upLadder"] {
        if let Some(v) = input.get(key) {
            push_loc_ids(&mut loc_ids, v);
        }
    }
    CellProj {
        key: string_field(input, "key"),
        key_item_present: match input.get("keyItem") {
            None | Some(Value::Null) => false,
            Some(_) => true,
        },
        area: Area::of(parse_boxes(input)),
        route_present: present(input.get("route"))
            || present(input.get("outLever"))
            || present(input.get("upLadder")),
        loc_ids,
        leave_only: input.get("leaveOnly").and_then(Value::as_bool) == Some(true),
        max_attempts: input
            .get("maxAttempts")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n >= 1)
            .unwrap_or(MAX_ATTEMPTS),
    }
}

fn present(v: Option<&Value>) -> bool {
    v.is_some_and(|v| !v.is_null())
}

pub(super) fn reply_flag(reply: Option<&Value>, key: &str) -> bool {
    reply.and_then(|r| r.get(key)).and_then(Value::as_bool) == Some(true)
}
