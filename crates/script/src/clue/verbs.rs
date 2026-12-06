//! The machine's verb wire: one JSON step onto the shared interact op.

use super::*;

pub(super) fn i32_field(step: &Value, key: &str) -> Option<i32> {
    i32::try_from(step.get(key)?.as_i64()?).ok()
}

pub(super) fn text_field<'a>(step: &'a Value, key: &str) -> Option<&'a str> {
    step.get(key).and_then(Value::as_str)
}

/// Map one machine verb onto an interact op. An unknown kind is not a loc.
pub fn verb_req(step: &Value) -> Option<InteractReq> {
    let kind = step.get("kind").and_then(Value::as_str)?;
    walk_verb(step, kind)
        .or_else(|| target_verb(step, kind))
        .or_else(|| dialogue_verb(step, kind))
        .or_else(|| bank_verb(step, kind))
        .or_else(|| object_verb(step, kind))
        .or_else(|| shop_verb(step, kind))
}

/// The movement verbs: a walk to a tile, a walk to a loc's approach, and the
/// walk to the nearest bank.
fn walk_verb(step: &Value, kind: &str) -> Option<InteractReq> {
    match kind {
        "walk" => Some(InteractReq::Walk {
            x: i32_field(step, "x")?,
            z: i32_field(step, "z")?,
            level: i32_field(step, "level")?,
            allow_teleports: false,
            allow_wilderness: false,
            allow_bank_fetch: false,
            request_id: 0,
            track_door_crossing: false,
            avoid: Vec::new(),
            cross: Vec::new(),
            allow_prereq_dialogue: None,
            allow_quest_start: None,
        }),
        // Native-only loc approach requires Sherlock's `Reach` action. The
        // compatibility verb path has no such handoff, so reject rather than
        // silently degrading to a radius walk that may stop at a blocked side.
        "walk-near" if step.get("loc_id").is_none() => Some(InteractReq::WalkNear {
            x: i32_field(step, "x")?,
            z: i32_field(step, "z")?,
            level: i32_field(step, "level")?,
            radius: i32_field(step, "radius")?,
            compat_tile_intent: false,
            allow_teleports: false,
            allow_wilderness: false,
            allow_bank_fetch: false,
            request_id: 0,
            track_door_crossing: false,
            avoid: Vec::new(),
            cross: Vec::new(),
            allow_prereq_dialogue: None,
            allow_quest_start: None,
        }),
        "walk-nearest-bank" => Some(InteractReq::WalkNearestBank),
        _ => None,
    }
}

/// The world-object verbs: a held item, a loc, an npc and a ground object.
fn target_verb(step: &Value, kind: &str) -> Option<InteractReq> {
    match kind {
        "held" => Some(InteractReq::Held {
            name: text_field(step, "name")?.to_string(),
            action: text_field(step, "action")?.to_string(),
            slot: None,
            target_item_id: None,
        }),
        "loc" => Some(InteractReq::Loc {
            x: i32_field(step, "x")?,
            z: i32_field(step, "z")?,
            level: i32_field(step, "level")?,
            action: text_field(step, "action")?.to_string(),
            id: Some(i32_field(step, "id")?),
        }),
        "npc" => Some(InteractReq::Npc {
            name: text_field(step, "name")?.to_string(),
            action: text_field(step, "action")?.to_string(),
            index: Some(i32_field(step, "index")?),
        }),
        _ => None,
    }
}

/// The dialogue, modal and puzzle verbs.
fn dialogue_verb(step: &Value, kind: &str) -> Option<InteractReq> {
    match kind {
        "if-button" => Some(InteractReq::IfButton {
            component_id: i32_field(step, "component_id")?,
        }),
        "close-modal" => Some(InteractReq::CloseModal),
        "puzzle-move" => Some(InteractReq::PuzzleMove {
            id: i32_field(step, "id")?,
            slot: i32_field(step, "slot")?,
            component: i32_field(step, "component")?,
            generation: step.get("generation").and_then(Value::as_u64)?,
        }),
        "continue" => Some(InteractReq::ContinueDialog { component_id: None }),
        "answer" => Some(InteractReq::Answer {
            option: i32_field(step, "option")?,
        }),
        "answer-count" => Some(InteractReq::AnswerCount {
            value: i32_field(step, "value")?,
        }),
        _ => None,
    }
}

/// The shop, equipment, bank and booth verbs.
fn bank_verb(step: &Value, kind: &str) -> Option<InteractReq> {
    match kind {
        "wear" => Some(InteractReq::Wear {
            name: text_field(step, "name")?.to_string(),
            id: None,
            slot: None,
        }),
        "unequip" => Some(InteractReq::Unequip {
            name: text_field(step, "name")?.to_string(),
        }),
        "deposit" => Some(InteractReq::Deposit {
            name: text_field(step, "name")?.to_string(),
            id: None,
        }),
        "withdraw" => Some(InteractReq::Withdraw {
            name: text_field(step, "name")?.to_string(),
            action: text_field(step, "action")?.to_string(),
        }),
        "close" => Some(InteractReq::Close),
        _ => None,
    }
}

/// The ground-object verb: a posted object on its own tile, by id and name.
fn object_verb(step: &Value, kind: &str) -> Option<InteractReq> {
    match kind {
        "obj" => Some(InteractReq::Obj {
            x: i32_field(step, "x")?,
            z: i32_field(step, "z")?,
            level: i32_field(step, "level")?,
            id: Some(i32_field(step, "id")?),
            name: Some(text_field(step, "name")?.to_string()),
            action: text_field(step, "action")?.to_string(),
        }),
        _ => None,
    }
}

/// The shop stock and loot-booth verbs.
fn shop_verb(step: &Value, kind: &str) -> Option<InteractReq> {
    match kind {
        "shop-button" => Some(InteractReq::ShopButton {
            kind: text_field(step, "shop")?.to_string(),
            name: text_field(step, "name")?.to_string(),
            id: i32_field(step, "id")?,
            slot: i32_field(step, "slot")?,
            component: i32_field(step, "component")?,
            chunk: i32_field(step, "chunk")?,
        }),
        "open-booth" => Some(InteractReq::OpenBooth {
            x: i32_field(step, "x")?,
            z: i32_field(step, "z")?,
            level: i32_field(step, "level")?,
            id: i32_field(step, "id")?,
            name: text_field(step, "name").map(str::to_string),
            action: text_field(step, "action").map(str::to_string),
        }),
        _ => None,
    }
}
