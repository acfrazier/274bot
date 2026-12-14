//! Per-op `InteractReq` leaf decoders for the large interact op groups
//! (open, locomotion, bank, inventory, entity, input/channel). Each leaf
//! builds one request variant from a single wire row; the group routers in
//! `interact_decode` dispatch to them.

use super::*;

fn decoded_cross_names(row: &Interact<'_>) -> Vec<String> {
    row.cross()
        .map(|names| names.iter().map(str::to_string).collect())
        .unwrap_or_default()
}

fn decoded_allow_flags(row: &Interact<'_>) -> (bool, bool, bool, Option<bool>) {
    (
        row.action().is_some_and(|a| a == "tele" || a == "on"),
        row.allow_wilderness(),
        row.allow_bank_fetch(),
        row.allow_prereq_dialogue(),
    )
}

fn decoded_wire_name(row: &Interact<'_>, op: &str) -> Result<String, String> {
    Ok(row
        .name()
        .ok_or_else(|| format!("{op} has no name"))?
        .to_string())
}

fn decoded_wire_action(row: &Interact<'_>, op: &str) -> Result<String, String> {
    Ok(row
        .action()
        .ok_or_else(|| format!("{op} has no action"))?
        .to_string())
}

fn decode_open_booth_req(row: &Interact<'_>) -> Result<script::interact::InteractReq, String> {
    Ok(script::interact::InteractReq::OpenBooth {
        x: row
            .has_x()
            .then(|| row.x())
            .ok_or_else(|| "open-booth has no x".to_string())?,
        z: row
            .has_z()
            .then(|| row.z())
            .ok_or_else(|| "open-booth has no z".to_string())?,
        level: row
            .has_level()
            .then(|| row.level())
            .ok_or_else(|| "open-booth has no level".to_string())?,
        id: row
            .index()
            .ok_or_else(|| "open-booth has no id".to_string())?,
        name: row.name().map(str::to_string),
        action: row.action().map(str::to_string),
    })
}

fn decode_open_stand_req(row: &Interact<'_>) -> Result<script::interact::InteractReq, String> {
    Ok(script::interact::InteractReq::OpenStand {
        x: row.x(),
        z: row.z(),
        level: row.level(),
        kind: row.kind().unwrap_or("").to_string(),
        name: row.name().map(str::to_string),
        stand_op: row.stand_op(),
        choose: row.choose().map(str::to_string),
    })
}

fn decode_walk_req(row: &Interact<'_>) -> Result<script::interact::InteractReq, String> {
    let (allow_teleports, allow_wilderness, allow_bank_fetch, allow_prereq_dialogue) =
        decoded_allow_flags(row);
    Ok(script::interact::InteractReq::Walk {
        x: row.x(),
        z: row.z(),
        level: row.level(),
        allow_teleports,
        allow_wilderness,
        allow_bank_fetch,
        allow_prereq_dialogue,
        allow_quest_start: row.allow_quest_start(),
        request_id: row.request_id(),
        track_door_crossing: row.track_door_crossing(),
        avoid: decoded_avoid(row),
        cross: decoded_cross_names(row),
        allow_danger_zones: false,
    })
}

fn decode_walk_near_req(row: &Interact<'_>) -> Result<script::interact::InteractReq, String> {
    let (allow_teleports, allow_wilderness, allow_bank_fetch, allow_prereq_dialogue) =
        decoded_allow_flags(row);
    Ok(script::interact::InteractReq::WalkNear {
        x: row.x(),
        z: row.z(),
        level: row.level(),
        radius: row.index().unwrap_or(0),
        compat_tile_intent: row.compat_tile_intent(),
        allow_teleports,
        allow_wilderness,
        allow_bank_fetch,
        allow_prereq_dialogue,
        allow_quest_start: row.allow_quest_start(),
        request_id: row.request_id(),
        track_door_crossing: row.track_door_crossing(),
        avoid: decoded_avoid(row),
        cross: decoded_cross_names(row),
        allow_danger_zones: false,
    })
}

fn decode_withdraw_x_req(row: &Interact<'_>) -> Result<script::interact::InteractReq, String> {
    Ok(script::interact::InteractReq::WithdrawX {
        name: row
            .name()
            .ok_or_else(|| "withdraw-x has no name".to_string())?
            .to_string(),
        count: row.x(),
        bank_item_id: row
            .bank_item_id()
            .ok_or_else(|| "withdraw-x has no bank_item_id".to_string())?,
        lands_as_id: row
            .lands_as_id()
            .ok_or_else(|| "withdraw-x has no lands_as_id".to_string())?,
        action: row
            .action()
            .ok_or_else(|| "withdraw-x has no action".to_string())?
            .to_string(),
        bank_generation: row
            .bank_generation()
            .ok_or_else(|| "withdraw-x has no bank_generation".to_string())?,
    })
}

fn decode_bank_drag_req(row: &Interact<'_>) -> Result<script::interact::InteractReq, String> {
    Ok(script::interact::InteractReq::BankDrag {
        id: row
            .bank_item_id()
            .ok_or_else(|| "bank-drag has no id".to_string())?,
        slot: row
            .source_item_slot()
            .ok_or_else(|| "bank-drag has no slot".to_string())?,
        component: row
            .component_id()
            .ok_or_else(|| "bank-drag has no component".to_string())?,
        target_slot: row
            .target_item_slot()
            .ok_or_else(|| "bank-drag has no target slot".to_string())?,
        insert: match row.stand_op() {
            Some(0) => false,
            Some(1) => true,
            _ => return Err("bank-drag has no insert mode".to_string()),
        },
        bank_generation: row
            .bank_generation()
            .ok_or_else(|| "bank-drag has no generation".to_string())?,
    })
}

fn decode_inv_button_req(row: &Interact<'_>) -> Result<script::interact::InteractReq, String> {
    Ok(script::interact::InteractReq::InvButton {
        id: row
            .bank_item_id()
            .ok_or_else(|| "inv-button has no id".to_string())?,
        slot: row
            .source_item_slot()
            .ok_or_else(|| "inv-button has no slot".to_string())?,
        component: row
            .component_id()
            .ok_or_else(|| "inv-button has no component".to_string())?,
        operation: row
            .stand_op()
            .ok_or_else(|| "inv-button has no operation".to_string())?,
        bank_generation: row.bank_generation().unwrap_or(0),
    })
}

fn decode_puzzle_move_req(row: &Interact<'_>) -> Result<script::interact::InteractReq, String> {
    Ok(script::interact::InteractReq::PuzzleMove {
        id: row
            .bank_item_id()
            .ok_or_else(|| "puzzle-move has no id".to_string())?,
        slot: row
            .source_item_slot()
            .ok_or_else(|| "puzzle-move has no slot".to_string())?,
        component: row
            .component_id()
            .ok_or_else(|| "puzzle-move has no component".to_string())?,
        generation: row
            .bank_generation()
            .ok_or_else(|| "puzzle-move has no generation".to_string())?,
    })
}

fn decode_shop_button_req(row: &Interact<'_>) -> Result<script::interact::InteractReq, String> {
    Ok(script::interact::InteractReq::ShopButton {
        kind: row
            .kind()
            .ok_or_else(|| "shop-button has no kind".to_string())?
            .to_string(),
        name: row
            .name()
            .ok_or_else(|| "shop-button has no name".to_string())?
            .to_string(),
        id: row
            .bank_item_id()
            .ok_or_else(|| "shop-button has no id".to_string())?,
        slot: row
            .index()
            .ok_or_else(|| "shop-button has no slot".to_string())?,
        component: row
            .component_id()
            .ok_or_else(|| "shop-button has no component".to_string())?,
        chunk: row
            .stand_op()
            .ok_or_else(|| "shop-button has no chunk".to_string())?,
    })
}

fn decode_npc_req(row: &Interact<'_>) -> Result<script::interact::InteractReq, String> {
    Ok(script::interact::InteractReq::Npc {
        name: decoded_wire_name(row, "npc")?,
        action: decoded_wire_action(row, "npc")?,
        index: row.index(),
    })
}

fn decode_loc_req(row: &Interact<'_>) -> Result<script::interact::InteractReq, String> {
    Ok(script::interact::InteractReq::Loc {
        x: row.x(),
        z: row.z(),
        level: row.level(),
        action: decoded_wire_action(row, "loc")?,
        id: row.index(),
    })
}

fn decode_obj_req(row: &Interact<'_>) -> Result<script::interact::InteractReq, String> {
    Ok(script::interact::InteractReq::Obj {
        x: row.x(),
        z: row.z(),
        level: row.level(),
        name: row.name().map(str::to_string),
        action: decoded_wire_action(row, "obj")?,
        id: row.index(),
    })
}

fn decode_player_req(row: &Interact<'_>) -> Result<script::interact::InteractReq, String> {
    Ok(script::interact::InteractReq::Player {
        name: decoded_wire_name(row, "player")?,
        action: decoded_wire_action(row, "player")?,
    })
}

fn decode_use_on_req(row: &Interact<'_>) -> Result<script::interact::InteractReq, String> {
    Ok(script::interact::InteractReq::UseOn {
        name: decoded_wire_name(row, "use-on")?,
        kind: row.kind().unwrap_or("").to_string(),
        target_name: row.choose().map(str::to_string),
        x: row.x(),
        z: row.z(),
        level: row.level(),
        index: row.index(),
        source_item_id: row.source_item_id(),
        source_item_slot: row.source_item_slot(),
        target_item_id: row.target_item_id(),
        target_item_slot: row.target_item_slot(),
    })
}

fn decode_use_widget_on_req(row: &Interact<'_>) -> Result<script::interact::InteractReq, String> {
    Ok(script::interact::InteractReq::UseWidgetOn {
        component_id: row
            .component_id()
            .ok_or_else(|| "use-widget-on has no component_id".to_string())?,
        kind: row.kind().unwrap_or("").to_string(),
        target_name: row.choose().map(str::to_string),
        x: row.x(),
        z: row.z(),
        level: row.level(),
        index: row.index(),
        target_id: row.target_id(),
        target_item_id: row.target_item_id(),
        target_item_slot: row.target_item_slot(),
    })
}

fn decode_woodcut_batch_req(row: &Interact<'_>) -> Result<script::interact::InteractReq, String> {
    Ok(script::interact::InteractReq::WoodcutBatch {
        knife_id: row
            .source_item_id()
            .ok_or_else(|| "woodcut-batch has no knife_id".to_string())?,
        knife_slot: row
            .source_item_slot()
            .ok_or_else(|| "woodcut-batch has no knife_slot".to_string())?,
        knife_com_id: row.from_x(),
        carrier_id: row
            .target_item_id()
            .ok_or_else(|| "woodcut-batch has no carrier_id".to_string())?,
        carrier_slot: row
            .target_item_slot()
            .ok_or_else(|| "woodcut-batch has no carrier_slot".to_string())?,
        carrier_com_id: row.from_z(),
        loc_id: row
            .target_id()
            .ok_or_else(|| "woodcut-batch has no loc_id".to_string())?,
        loc_x: row.x(),
        loc_z: row.z(),
        loc_op: row
            .stand_op()
            .ok_or_else(|| "woodcut-batch has no loc_op".to_string())?,
        make_one: row
            .component_id()
            .ok_or_else(|| "woodcut-batch has no make_one".to_string())?,
    })
}

pub(super) fn decode_duel_accept_req(
    row: &Interact<'_>,
) -> Result<script::interact::InteractReq, String> {
    Ok(script::interact::InteractReq::DuelAccept {
        screen: row
            .action()
            .ok_or_else(|| "duel-accept has no screen".to_string())?
            .to_string(),
        partner: row
            .name()
            .ok_or_else(|| "duel-accept has no partner".to_string())?
            .to_string(),
        rules: row.x(),
    })
}

pub(super) fn decode_say_public_req(
    row: &Interact<'_>,
) -> Result<script::interact::InteractReq, String> {
    Ok(script::interact::InteractReq::SayPublic {
        text: row
            .name()
            .ok_or_else(|| "say-public has no text".to_string())?
            .to_string(),
    })
}

fn decode_channel_data(row: &Interact<'_>, op: &str) -> Result<Vec<u8>, String> {
    let data = row.data();
    if data.as_ref().map_or(0, |bytes| bytes.len()) > script::channel::MAX_CHANNEL_BYTES {
        return Err(format!("{op} data exceeds cap"));
    }
    Ok(data.map(|bytes| bytes.iter().collect()).unwrap_or_default())
}

fn decode_channel_open_req(row: &Interact<'_>) -> Result<script::interact::InteractReq, String> {
    Ok(script::interact::InteractReq::ChannelOpen {
        channel_id: row.channel_id(),
        name: row
            .name()
            .ok_or_else(|| "channel-open has no name".to_string())?
            .to_string(),
    })
}

fn decode_channel_post_req(row: &Interact<'_>) -> Result<script::interact::InteractReq, String> {
    let data = decode_channel_data(row, "channel-post")?;
    Ok(script::interact::InteractReq::ChannelPost {
        channel_id: row.channel_id(),
        name: row
            .name()
            .ok_or_else(|| "channel-post has no name".to_string())?
            .to_string(),
        data,
    })
}

fn decode_channel_close_req(row: &Interact<'_>) -> Result<script::interact::InteractReq, String> {
    Ok(script::interact::InteractReq::ChannelClose {
        channel_id: row.channel_id(),
        name: row
            .name()
            .ok_or_else(|| "channel-close has no name".to_string())?
            .to_string(),
    })
}

fn decode_channel_message_req(row: &Interact<'_>) -> Result<script::interact::InteractReq, String> {
    let data = decode_channel_data(row, "channel-message")?;
    Ok(script::interact::InteractReq::ChannelMessage {
        channel_id: row.channel_id(),
        sender: row
            .name()
            .ok_or_else(|| "channel-message has no sender".to_string())?
            .to_string(),
        seq: row.seq(),
        data,
    })
}

fn decode_channel_status_req(row: &Interact<'_>) -> Result<script::interact::InteractReq, String> {
    Ok(script::interact::InteractReq::ChannelStatus {
        channel_id: row.channel_id(),
        message: row
            .action()
            .ok_or_else(|| "channel-status has no message".to_string())?
            .to_string(),
    })
}

fn decode_key_req(row: &Interact<'_>) -> Result<script::interact::InteractReq, String> {
    Ok(script::interact::InteractReq::Key {
        down: row.index() == Some(1),
        key: row
            .action()
            .ok_or_else(|| "key has no key".to_string())?
            .to_string(),
        code: row.kind().unwrap_or("").to_string(),
    })
}

fn decode_key_gesture_req(row: &Interact<'_>) -> Result<script::interact::InteractReq, String> {
    let key = row
        .action()
        .ok_or_else(|| "key-gesture has no key".to_string())?;
    let admitted = api::native_input::GestureKey::parse(key).map_err(|error| error.to_string())?;
    let duration_ms = u32::try_from(
        row.index()
            .ok_or_else(|| "key-gesture has no duration".to_string())?,
    )
    .map_err(|_| "invalid key duration".to_string())?;
    api::native_input::KeyGesture::new(admitted, duration_ms).map_err(|error| error.to_string())?;
    Ok(script::interact::InteractReq::KeyGesture {
        key: key.to_string(),
        duration_ms,
        identity: row.input_identity(),
    })
}

fn decode_mouse_req(row: &Interact<'_>) -> Result<script::interact::InteractReq, String> {
    Ok(script::interact::InteractReq::Mouse {
        down: row.index() == Some(1),
        x: row.xf().unwrap_or(f64::NAN),
        y: row.yf().unwrap_or(f64::NAN),
        button: row.level(),
        identity: row.input_identity(),
    })
}

pub(super) fn decode_open_op(
    row: &Interact<'_>,
    op: &str,
) -> Result<script::interact::InteractReq, String> {
    match op {
        "open-booth" => decode_open_booth_req(row),
        "open-stand" => decode_open_stand_req(row),
        "close" => Ok(script::interact::InteractReq::Close),
        "close-modal" => Ok(script::interact::InteractReq::CloseModal),
        "flush-out" => Ok(script::interact::InteractReq::FlushOut),
        "side-tab" => Ok(script::interact::InteractReq::SideTab {
            tab: row
                .stand_op()
                .ok_or_else(|| "side-tab has no tab".to_string())?,
        }),
        _ => unreachable!("open ops are routed by decoded_interact_op"),
    }
}

pub(super) fn decode_locomotion_op(
    row: &Interact<'_>,
    op: &str,
) -> Result<script::interact::InteractReq, String> {
    match op {
        "walk" => decode_walk_req(row),
        "walk-near" => decode_walk_near_req(row),
        "walk-nearest-bank" => Ok(script::interact::InteractReq::WalkNearestBank),
        "walk-to" => Ok(script::interact::InteractReq::WalkTo {
            x: row.x(),
            z: row.z(),
            level: row.level(),
        }),
        "abort-walk" => Ok(script::interact::InteractReq::AbortWalk {
            request_id: row.request_id(),
        }),
        _ => unreachable!("locomotion ops are routed by decoded_interact_op"),
    }
}

pub(super) fn decode_bank_op(
    row: &Interact<'_>,
    op: &str,
) -> Result<script::interact::InteractReq, String> {
    match op {
        "deposit" => Ok(script::interact::InteractReq::Deposit {
            name: row
                .name()
                .ok_or_else(|| "deposit has no name".to_string())?
                .to_string(),
            id: row.bank_item_id(),
        }),
        "withdraw" => Ok(script::interact::InteractReq::Withdraw {
            name: row
                .name()
                .ok_or_else(|| "withdraw has no name".to_string())?
                .to_string(),
            action: row
                .action()
                .ok_or_else(|| "withdraw has no action".to_string())?
                .to_string(),
        }),
        "withdraw-x" => decode_withdraw_x_req(row),
        "held" => Ok(script::interact::InteractReq::Held {
            name: row
                .name()
                .ok_or_else(|| "held has no name".to_string())?
                .to_string(),
            action: row
                .action()
                .ok_or_else(|| "held has no action".to_string())?
                .to_string(),
            slot: None,
            target_item_id: None,
        }),
        "bank-drag" => decode_bank_drag_req(row),
        _ => unreachable!("bank ops are routed by decoded_interact_op"),
    }
}

pub(super) fn decode_inventory_op(
    row: &Interact<'_>,
    op: &str,
) -> Result<script::interact::InteractReq, String> {
    match op {
        "inv-button" => decode_inv_button_req(row),
        "puzzle-move" => decode_puzzle_move_req(row),
        "make-panel" => Ok(script::interact::InteractReq::MakePanel {
            id: row
                .bank_item_id()
                .ok_or_else(|| "make-panel has no id".to_string())?,
            slot: row
                .source_item_slot()
                .ok_or_else(|| "make-panel has no slot".to_string())?,
            component: row
                .component_id()
                .ok_or_else(|| "make-panel has no component".to_string())?,
            operation: row
                .stand_op()
                .ok_or_else(|| "make-panel has no operation".to_string())?,
        }),
        "shop-button" => decode_shop_button_req(row),
        "wear" => Ok(script::interact::InteractReq::Wear {
            name: row
                .name()
                .ok_or_else(|| "wear has no name".to_string())?
                .to_string(),
            id: row.target_item_id(),
            slot: row.target_item_slot(),
        }),
        "unequip" => Ok(script::interact::InteractReq::Unequip {
            name: row
                .name()
                .ok_or_else(|| "unequip has no name".to_string())?
                .to_string(),
        }),
        _ => unreachable!("inventory ops are routed by decoded_interact_op"),
    }
}

pub(super) fn decode_entity_op(
    row: &Interact<'_>,
    op: &str,
) -> Result<script::interact::InteractReq, String> {
    match op {
        "npc" => decode_npc_req(row),
        "loc" => decode_loc_req(row),
        "obj" => decode_obj_req(row),
        "player" => decode_player_req(row),
        "use-on" => decode_use_on_req(row),
        "use-widget-on" => decode_use_widget_on_req(row),
        "woodcut-batch" => decode_woodcut_batch_req(row),
        _ => unreachable!("entity ops are routed by decoded_interact_op"),
    }
}

pub(super) fn decode_input_channel_op(
    row: &Interact<'_>,
    op: &str,
) -> Result<script::interact::InteractReq, String> {
    match op {
        "channel-open" => decode_channel_open_req(row),
        "channel-post" => decode_channel_post_req(row),
        "channel-close" => decode_channel_close_req(row),
        "channel-message" => decode_channel_message_req(row),
        "channel-status" => decode_channel_status_req(row),
        "key" => decode_key_req(row),
        "key-gesture" => decode_key_gesture_req(row),
        "mouse" => decode_mouse_req(row),
        _ => unreachable!("input/channel ops are routed by decoded_interact_op"),
    }
}
