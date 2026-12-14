//! Family dispatch for `Interact` row field encoders.

use super::interact_row_families::*;
use super::interact_row_offsets::{InteractRowOffs, InteractTable};

/// Dispatch one request's variant-specific fields to its family encoder.
/// Gather/combat families are Luau-only and cast-npc starts must use typed
/// seat starts, exactly as in the monolithic encoder.
pub(super) fn interact_row_family_fields<'a, 'b>(
    table: &mut InteractTable<'a, 'b>,
    req: &script::interact::InteractReq,
    offs: &InteractRowOffs<'a>,
) {
    use script::interact::InteractReq;
    match req {
        InteractReq::GatherRun { .. }
        | InteractReq::GatherStop { .. }
        | InteractReq::CombatFight { .. }
        | InteractReq::CombatStop { .. }
        | InteractReq::Team(_) => unreachable!("gather/combat/team families are Luau-only"),
        InteractReq::CastNpc { .. } => {
            unreachable!("cast-npc starts must use typed seat starts")
        }
        InteractReq::ProgressRead { .. } => interact_progress_fields(table, req, offs),
        InteractReq::ChannelOpen { .. }
        | InteractReq::ChannelPost { .. }
        | InteractReq::ChannelClose { .. }
        | InteractReq::ChannelMessage { .. }
        | InteractReq::ChannelStatus { .. } => interact_channel_fields(table, req, offs),
        InteractReq::OpenBooth { .. }
        | InteractReq::OpenStand { .. }
        | InteractReq::WalkNear { .. }
        | InteractReq::Walk { .. }
        | InteractReq::WalkTo { .. }
        | InteractReq::WalkNearestBank
        | InteractReq::AbortWalk { .. }
        | InteractReq::RecoveryAnchor { .. }
        | InteractReq::InspectRoute { .. }
        | InteractReq::InspectAck { .. } => interact_row_family_stand_walk(table, req, offs),
        InteractReq::Deposit { .. }
        | InteractReq::Withdraw { .. }
        | InteractReq::WithdrawX { .. }
        | InteractReq::Held { .. }
        | InteractReq::HeldOp { .. }
        | InteractReq::InvButton { .. }
        | InteractReq::MakePanel { .. }
        | InteractReq::PuzzleMove { .. }
        | InteractReq::BankDrag { .. }
        | InteractReq::ShopButton { .. }
        | InteractReq::Wear { .. }
        | InteractReq::Unequip { .. }
        | InteractReq::Npc { .. }
        | InteractReq::Loc { .. }
        | InteractReq::Obj { .. }
        | InteractReq::Player { .. }
        | InteractReq::UseOn { .. }
        | InteractReq::UseWidgetOn { .. }
        | InteractReq::WoodcutBatch { .. } => interact_row_family_bank_entity(table, req, offs),
        InteractReq::ContinueDialog { .. }
        | InteractReq::Answer { .. }
        | InteractReq::AnswerCount { .. }
        | InteractReq::IfButton { .. }
        | InteractReq::DuelAccept { .. }
        | InteractReq::SayPublic { .. }
        | InteractReq::SideTab { .. } => interact_dialog_fields(table, req, offs),
        InteractReq::SetRun { .. }
        | InteractReq::SetRetaliate { .. }
        | InteractReq::SetNoteMode { .. }
        | InteractReq::SetCameraYaw { .. }
        | InteractReq::RunPolicyOverride { .. } => interact_settings_fields(table, req, offs),
        InteractReq::Key { .. } | InteractReq::KeyGesture { .. } | InteractReq::Mouse { .. } => {
            interact_input_fields(table, req, offs)
        }
        InteractReq::Close
        | InteractReq::CloseModal
        | InteractReq::FlushOut
        | InteractReq::NoteProgress
        | InteractReq::LoopSettled
        | InteractReq::WaitEnqueued
        | InteractReq::WaitSettled
        | InteractReq::RecoveryAnchorNone => {}
    }
}

fn interact_row_family_stand_walk<'a, 'b>(
    table: &mut InteractTable<'a, 'b>,
    req: &script::interact::InteractReq,
    offs: &InteractRowOffs<'a>,
) {
    use script::interact::InteractReq;
    match req {
        InteractReq::OpenBooth { .. } | InteractReq::OpenStand { .. } => {
            interact_open_stand_fields(table, req, offs)
        }
        InteractReq::WalkNear { .. } => interact_walk_near_fields(table, req, offs),
        InteractReq::Walk { .. } => interact_walk_fields(table, req, offs),
        InteractReq::WalkTo { .. }
        | InteractReq::WalkNearestBank
        | InteractReq::AbortWalk { .. }
        | InteractReq::RecoveryAnchor { .. } => interact_walk_to_fields(table, req, offs),
        InteractReq::InspectRoute { .. } | InteractReq::InspectAck { .. } => {
            interact_inspect_fields(table, req)
        }
        _ => {}
    }
}

fn interact_row_family_bank_entity<'a, 'b>(
    table: &mut InteractTable<'a, 'b>,
    req: &script::interact::InteractReq,
    offs: &InteractRowOffs<'a>,
) {
    use script::interact::InteractReq;
    match req {
        InteractReq::Deposit { .. }
        | InteractReq::Withdraw { .. }
        | InteractReq::WithdrawX { .. }
        | InteractReq::Held { .. }
        | InteractReq::HeldOp { .. } => interact_bank_fields(table, req, offs),
        InteractReq::InvButton { .. }
        | InteractReq::MakePanel { .. }
        | InteractReq::PuzzleMove { .. }
        | InteractReq::BankDrag { .. }
        | InteractReq::ShopButton { .. } => interact_inventory_fields(table, req, offs),
        InteractReq::Wear { .. } | InteractReq::Unequip { .. } => {
            interact_wear_fields(table, req, offs)
        }
        InteractReq::Npc { .. }
        | InteractReq::Loc { .. }
        | InteractReq::Obj { .. }
        | InteractReq::Player { .. } => interact_entity_target_fields(table, req, offs),
        InteractReq::UseOn { .. } => interact_use_on_fields(table, req, offs),
        InteractReq::UseWidgetOn { .. } => interact_use_widget_on_fields(table, req, offs),
        InteractReq::WoodcutBatch { .. } => interact_woodcut_batch_fields(table, req),
        _ => {}
    }
}
