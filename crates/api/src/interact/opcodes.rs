use client::client::MiniMenuAction;

use super::wire::OpTarget;
use crate::snapshot::{ItemActionFamily, ItemView};

/// The scene-ready state (`scene_state == 2`), the m8aq `SCENE_READY`.
pub const SCENE_READY: i32 = 2;

/// The BUTTON_TARGET button type: the "use widget on target" press arm.
pub const BUTTON_TARGET: i32 = 2;

/// The answer-count ceiling (`i32::MAX`), the m8aq `MAX_COUNT`.
pub const MAX_COUNT: i32 = i32::MAX;

/// How many menu ops a target resolves (the m8aq `MAX_OPERATIONS`).
pub const MAX_OPERATIONS: i32 = 5;

/// The per-kind operation opcode tables (the m8aq `LiveInteractionDriver`
/// `NPC`/`PLAYER`/`LOC`/`OBJ`/`HELD`/`COMPONENT` arrays).
const NPC_OPS: [i32; 5] = [
    MiniMenuAction::OP_NPC1,
    MiniMenuAction::OP_NPC2,
    MiniMenuAction::OP_NPC3,
    MiniMenuAction::OP_NPC4,
    MiniMenuAction::OP_NPC5,
];
const PLAYER_OPS: [i32; 5] = [
    MiniMenuAction::OP_PLAYER1,
    MiniMenuAction::OP_PLAYER2,
    MiniMenuAction::OP_PLAYER3,
    MiniMenuAction::OP_PLAYER4,
    MiniMenuAction::OP_PLAYER5,
];
const LOC_OPS: [i32; 5] = [
    MiniMenuAction::OP_LOC1,
    MiniMenuAction::OP_LOC2,
    MiniMenuAction::OP_LOC3,
    MiniMenuAction::OP_LOC4,
    MiniMenuAction::OP_LOC5,
];
const OBJ_OPS: [i32; 5] = [
    MiniMenuAction::OP_OBJ1,
    MiniMenuAction::OP_OBJ2,
    MiniMenuAction::OP_OBJ3,
    MiniMenuAction::OP_OBJ4,
    MiniMenuAction::OP_OBJ5,
];
const HELD_OPS: [i32; 5] = [
    MiniMenuAction::OP_HELD1,
    MiniMenuAction::OP_HELD2,
    MiniMenuAction::OP_HELD3,
    MiniMenuAction::OP_HELD4,
    MiniMenuAction::OP_HELD5,
];
const COMPONENT_OPS: [i32; 5] = [
    MiniMenuAction::INV_BUTTON1,
    MiniMenuAction::INV_BUTTON2,
    MiniMenuAction::INV_BUTTON3,
    MiniMenuAction::INV_BUTTON4,
    MiniMenuAction::INV_BUTTON5,
];

/// The use-item-on target opcode per kind (the m8aq `USE_ON`).
pub(crate) fn use_on_opcode(target: &OpTarget<'_>) -> i32 {
    match target {
        OpTarget::Npc(_) => MiniMenuAction::USEHELD_ONNPC,
        OpTarget::Player(_) => MiniMenuAction::USEHELD_ONPLAYER,
        OpTarget::Loc(_) => MiniMenuAction::USEHELD_ONLOC,
        OpTarget::GroundItem(_) => MiniMenuAction::USEHELD_ONOBJ,
        OpTarget::Item(_) => MiniMenuAction::USEHELD_ONHELD,
    }
}

/// The use-widget aim opcode per kind (the m8aq `AIM_AT`).
pub(crate) fn aim_at_opcode(target: &OpTarget<'_>) -> i32 {
    match target {
        OpTarget::Npc(_) => MiniMenuAction::TGT_NPC,
        OpTarget::Player(_) => MiniMenuAction::TGT_PLAYER,
        OpTarget::Loc(_) => MiniMenuAction::TGT_LOC,
        OpTarget::GroundItem(_) => MiniMenuAction::TGT_OBJ,
        OpTarget::Item(_) => MiniMenuAction::TGT_HELD,
    }
}

/// The target-mask bit per kind (the m8aq `AIM_BIT`).
pub(crate) fn aim_bit(target: &OpTarget<'_>) -> i32 {
    match target {
        OpTarget::GroundItem(_) => 0x1,
        OpTarget::Npc(_) => 0x2,
        OpTarget::Loc(_) => 0x4,
        OpTarget::Player(_) => 0x8,
        OpTarget::Item(_) => 0x10,
    }
}

/// The button-type → opcode table (the m8aq `BUTTON`).
pub(crate) fn button_opcode(button_type: i32) -> Option<i32> {
    match button_type {
        1 => Some(MiniMenuAction::IF_BUTTON),
        3 => Some(MiniMenuAction::CLOSE_BUTTON),
        4 => Some(MiniMenuAction::TOGGLE_BUTTON),
        5 => Some(MiniMenuAction::SELECT_BUTTON),
        6 => Some(MiniMenuAction::PAUSE_BUTTON),
        _ => None,
    }
}

/// The held/component opcode table for one item target's action family.
fn item_ops_table(item: &ItemView) -> Option<&[i32; 5]> {
    match item.action_family {
        ItemActionFamily::Held => Some(&HELD_OPS),
        ItemActionFamily::Component => Some(&COMPONENT_OPS),
        ItemActionFamily::None => None,
    }
}

/// The per-kind operation opcode for a 1..=MAX_OPERATIONS slot (the m8aq
/// `opcodeFor`).
pub(crate) fn opcode_for(target: &OpTarget<'_>, operation: i32) -> Option<i32> {
    if !(1..=MAX_OPERATIONS).contains(&operation) {
        return None;
    }
    let table: &[i32; 5] = match target {
        OpTarget::Npc(_) => &NPC_OPS,
        OpTarget::Player(_) => &PLAYER_OPS,
        OpTarget::Loc(_) => &LOC_OPS,
        OpTarget::GroundItem(_) => &OBJ_OPS,
        OpTarget::Item(item) => item_ops_table(item)?,
    };
    Some(table[(operation - 1) as usize])
}
