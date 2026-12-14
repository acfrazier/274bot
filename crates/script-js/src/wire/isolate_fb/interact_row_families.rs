//! Per-family `Interact` table field encoders and the family dispatcher
//! used by `interact_off`.

use super::interact_row_offsets::{InteractRowOffs, InteractTable};
use super::*;

pub(super) fn interact_progress_fields<'a, 'b>(
    table: &mut InteractTable<'a, 'b>,
    req: &script::interact::InteractReq,
    offs: &InteractRowOffs<'a>,
) {
    use script::interact::InteractReq;
    if let InteractReq::ProgressRead {
        request_id,
        journal_only,
        ..
    } = req
    {
        table.add_request_id(*request_id);
        table.add_name(offs.name.expect("progress-read quest id encoded"));
        table.add_progress_journal_only(*journal_only);
    }
}

pub(super) fn interact_channel_fields<'a, 'b>(
    table: &mut InteractTable<'a, 'b>,
    req: &script::interact::InteractReq,
    offs: &InteractRowOffs<'a>,
) {
    use script::interact::InteractReq;
    match req {
        InteractReq::ChannelOpen { channel_id, .. }
        | InteractReq::ChannelClose { channel_id, .. } => {
            table.add_channel_id(*channel_id);
            table.add_name(offs.name.expect("channel name encoded"));
        }
        InteractReq::ChannelPost { channel_id, .. } => {
            table.add_channel_id(*channel_id);
            table.add_name(offs.name.expect("channel post name encoded"));
            table.add_data(offs.data.expect("channel post data encoded"));
        }
        InteractReq::ChannelMessage {
            channel_id, seq, ..
        } => {
            table.add_channel_id(*channel_id);
            table.add_name(offs.name.expect("channel message sender encoded"));
            table.add_seq(*seq);
            table.add_data(offs.data.expect("channel message data encoded"));
        }
        InteractReq::ChannelStatus { channel_id, .. } => {
            table.add_channel_id(*channel_id);
            table.add_action(offs.action.expect("channel status message encoded"));
        }
        _ => {}
    }
}

pub(super) fn interact_open_stand_fields<'a, 'b>(
    table: &mut InteractTable<'a, 'b>,
    req: &script::interact::InteractReq,
    offs: &InteractRowOffs<'a>,
) {
    use script::interact::InteractReq;
    match req {
        InteractReq::OpenBooth {
            x, z, level, id, ..
        } => {
            table.add_x(*x);
            table.add_z(*z);
            table.add_level(*level);
            table.add_index(*id);
            if let Some(off) = offs.name {
                table.add_name(off);
            }
            if let Some(off) = offs.action {
                table.add_action(off);
            }
        }
        InteractReq::OpenStand {
            x,
            z,
            level,
            stand_op,
            ..
        } => {
            table.add_x(*x);
            table.add_z(*z);
            table.add_level(*level);
            table.add_kind(offs.kind.expect("open-stand kind encoded"));
            if let Some(off) = offs.name {
                table.add_name(off);
            }
            if let Some(op) = stand_op {
                table.add_stand_op(*op);
            }
            if let Some(off) = offs.choose {
                table.add_choose(off);
            }
        }
        _ => {}
    }
}

pub(super) fn interact_walk_near_fields<'a, 'b>(
    table: &mut InteractTable<'a, 'b>,
    req: &script::interact::InteractReq,
    offs: &InteractRowOffs<'a>,
) {
    use script::interact::InteractReq;
    if let InteractReq::WalkNear {
        x,
        z,
        level,
        radius,
        compat_tile_intent,
        request_id,
        track_door_crossing,
        allow_wilderness,
        allow_bank_fetch,
        allow_prereq_dialogue,
        allow_quest_start,
        ..
    } = req
    {
        table.add_x(*x);
        table.add_z(*z);
        table.add_level(*level);
        table.add_index(*radius);
        if *compat_tile_intent {
            table.add_compat_tile_intent(true);
        }
        if *request_id != 0 {
            table.add_request_id(*request_id);
        }
        if *track_door_crossing {
            table.add_track_door_crossing(true);
        }
        if let Some(off) = offs.action {
            table.add_action(off);
        }
        if *allow_wilderness {
            table.add_allow_wilderness(true);
        }
        if *allow_bank_fetch {
            table.add_allow_bank_fetch(true);
        }
        if let Some(allow) = allow_prereq_dialogue {
            table.add_allow_prereq_dialogue(*allow);
        }
        if let Some(allow) = allow_quest_start {
            table.add_allow_quest_start(*allow);
        }
    }
}

pub(super) fn interact_walk_fields<'a, 'b>(
    table: &mut InteractTable<'a, 'b>,
    req: &script::interact::InteractReq,
    offs: &InteractRowOffs<'a>,
) {
    use script::interact::InteractReq;
    if let InteractReq::Walk {
        x,
        z,
        level,
        request_id,
        track_door_crossing,
        allow_wilderness,
        allow_bank_fetch,
        allow_prereq_dialogue,
        allow_quest_start,
        ..
    } = req
    {
        table.add_x(*x);
        table.add_z(*z);
        table.add_level(*level);
        if *request_id != 0 {
            table.add_request_id(*request_id);
        }
        if *track_door_crossing {
            table.add_track_door_crossing(true);
        }
        if let Some(off) = offs.action {
            table.add_action(off);
        }
        if *allow_wilderness {
            table.add_allow_wilderness(true);
        }
        if *allow_bank_fetch {
            table.add_allow_bank_fetch(true);
        }
        if let Some(allow) = allow_prereq_dialogue {
            table.add_allow_prereq_dialogue(*allow);
        }
        if let Some(allow) = allow_quest_start {
            table.add_allow_quest_start(*allow);
        }
    }
}

pub(super) fn interact_walk_to_fields<'a, 'b>(
    table: &mut InteractTable<'a, 'b>,
    req: &script::interact::InteractReq,
    offs: &InteractRowOffs<'a>,
) {
    use script::interact::InteractReq;
    match req {
        InteractReq::WalkTo { x, z, level } | InteractReq::RecoveryAnchor { x, z, level } => {
            table.add_x(*x);
            table.add_z(*z);
            table.add_level(*level);
            if let Some(off) = offs.action {
                table.add_action(off);
            }
        }
        InteractReq::WalkNearestBank => {}
        InteractReq::AbortWalk { request_id } => {
            table.add_request_id(*request_id);
        }
        _ => {}
    }
}

pub(super) fn interact_inspect_fields<'a, 'b>(
    table: &mut InteractTable<'a, 'b>,
    req: &script::interact::InteractReq,
) {
    use script::interact::InteractReq;
    match req {
        InteractReq::InspectRoute {
            x,
            z,
            level,
            from_x,
            from_z,
            from_level,
            allow_teleports,
            allow_wilderness,
            allow_bank_fetch,
            request_id,
            max_expansions,
            ..
        } => {
            table.add_x(*x);
            table.add_z(*z);
            table.add_level(*level);
            table.add_from_x(*from_x);
            table.add_from_z(*from_z);
            table.add_from_level(*from_level);
            if *allow_teleports {
                table.add_allow_teleports(true);
            }
            if *allow_wilderness {
                table.add_allow_wilderness(true);
            }
            if *allow_bank_fetch {
                table.add_allow_bank_fetch(true);
            }
            if let Some(max_expansions) = max_expansions {
                table.add_max_expansions(*max_expansions);
            }
            if *request_id != 0 {
                table.add_request_id(*request_id);
            }
        }
        InteractReq::InspectAck { seq, generation } => {
            if *seq != 0 {
                table.add_inspect_ack_seq(*seq);
            }
            table.add_inspect_ack_generation(*generation);
        }
        _ => {}
    }
}

pub(super) fn interact_bank_fields<'a, 'b>(
    table: &mut InteractTable<'a, 'b>,
    req: &script::interact::InteractReq,
    offs: &InteractRowOffs<'a>,
) {
    use script::interact::InteractReq;
    match req {
        InteractReq::Deposit { id, .. } => {
            table.add_name(offs.name.expect("deposit item name encoded"));
            if let Some(id) = id {
                table.add_bank_item_id(*id);
            }
        }
        InteractReq::Withdraw { .. } => {
            table.add_name(offs.name.expect("withdraw item name encoded"));
            table.add_action(offs.action.expect("withdraw action encoded"));
        }
        InteractReq::WithdrawX {
            count,
            bank_item_id,
            lands_as_id,
            bank_generation,
            ..
        } => {
            table.add_name(offs.name.expect("withdraw-x item name encoded"));
            table.add_x(*count);
            table.add_bank_item_id(*bank_item_id);
            table.add_lands_as_id(*lands_as_id);
            table.add_action(offs.action.expect("withdraw-x action encoded"));
            table.add_bank_generation(*bank_generation);
        }
        InteractReq::Held { slot, .. } => {
            debug_assert!(slot.is_none(), "slot-exact Held is native-only");
            table.add_name(offs.name.expect("held item name encoded"));
            table.add_action(offs.action.expect("held action encoded"));
        }
        InteractReq::HeldOp {
            item_id,
            slot,
            operation,
        } => {
            table.add_bank_item_id(*item_id);
            table.add_source_item_slot(*slot);
            table.add_stand_op(*operation);
        }
        _ => {}
    }
}

pub(super) fn interact_inventory_fields<'a, 'b>(
    table: &mut InteractTable<'a, 'b>,
    req: &script::interact::InteractReq,
    offs: &InteractRowOffs<'a>,
) {
    use script::interact::InteractReq;
    match req {
        InteractReq::InvButton {
            id,
            slot,
            component,
            operation,
            bank_generation,
        } => {
            table.add_bank_item_id(*id);
            table.add_source_item_slot(*slot);
            table.add_component_id(*component);
            table.add_stand_op(*operation);
            table.add_bank_generation(*bank_generation);
        }
        InteractReq::MakePanel {
            id,
            slot,
            component,
            operation,
        } => {
            table.add_bank_item_id(*id);
            table.add_source_item_slot(*slot);
            table.add_component_id(*component);
            table.add_stand_op(*operation);
        }
        InteractReq::PuzzleMove {
            id,
            slot,
            component,
            generation,
        } => {
            table.add_bank_item_id(*id);
            table.add_source_item_slot(*slot);
            table.add_component_id(*component);
            table.add_bank_generation(*generation);
        }
        InteractReq::BankDrag {
            id,
            slot,
            component,
            target_slot,
            insert,
            bank_generation,
        } => {
            table.add_bank_item_id(*id);
            table.add_source_item_slot(*slot);
            table.add_component_id(*component);
            table.add_target_item_slot(*target_slot);
            table.add_stand_op(i32::from(*insert));
            table.add_bank_generation(*bank_generation);
        }
        InteractReq::ShopButton {
            id,
            slot,
            component,
            chunk,
            ..
        } => {
            table.add_kind(offs.kind.expect("shop-button kind encoded"));
            table.add_name(offs.name.expect("shop-button item name encoded"));
            table.add_index(*slot);
            table.add_bank_item_id(*id);
            table.add_component_id(*component);
            table.add_stand_op(*chunk);
        }
        _ => {}
    }
}

pub(super) fn interact_wear_fields<'a, 'b>(
    table: &mut InteractTable<'a, 'b>,
    req: &script::interact::InteractReq,
    offs: &InteractRowOffs<'a>,
) {
    use script::interact::InteractReq;
    match req {
        InteractReq::Wear { id, slot, .. } => {
            table.add_name(offs.name.expect("wear item name encoded"));
            if let Some(id) = id {
                table.add_target_item_id(*id);
            }
            if let Some(slot) = slot {
                table.add_target_item_slot(*slot);
            }
        }
        InteractReq::Unequip { .. } => {
            table.add_name(offs.name.expect("unequip item name encoded"));
        }
        _ => {}
    }
}

pub(super) fn interact_entity_target_fields<'a, 'b>(
    table: &mut InteractTable<'a, 'b>,
    req: &script::interact::InteractReq,
    offs: &InteractRowOffs<'a>,
) {
    use script::interact::InteractReq;
    match req {
        InteractReq::Npc { index, .. } => {
            table.add_name(offs.name.expect("npc name encoded"));
            table.add_action(offs.action.expect("npc action encoded"));
            if let Some(idx) = index {
                table.add_index(*idx);
            }
        }
        InteractReq::Loc {
            x, z, level, id, ..
        } => {
            table.add_x(*x);
            table.add_z(*z);
            table.add_level(*level);
            table.add_action(offs.action.expect("loc action encoded"));
            if let Some(id) = id {
                table.add_index(*id);
            }
        }
        InteractReq::Obj {
            x, z, level, id, ..
        } => {
            table.add_x(*x);
            table.add_z(*z);
            table.add_level(*level);
            if let Some(off) = offs.name {
                table.add_name(off);
            }
            table.add_action(offs.action.expect("object action encoded"));
            if let Some(id) = id {
                table.add_index(*id);
            }
        }
        InteractReq::Player { .. } => {
            table.add_name(offs.name.expect("player name encoded"));
            table.add_action(offs.action.expect("player action encoded"));
        }
        _ => {}
    }
}

pub(super) fn interact_use_on_fields<'a, 'b>(
    table: &mut InteractTable<'a, 'b>,
    req: &script::interact::InteractReq,
    offs: &InteractRowOffs<'a>,
) {
    use script::interact::InteractReq;
    if let InteractReq::UseOn {
        x,
        z,
        level,
        index,
        source_item_id,
        source_item_slot,
        target_item_id,
        target_item_slot,
        ..
    } = req
    {
        table.add_name(offs.name.expect("use-on item name encoded"));
        table.add_kind(offs.kind.expect("use-on kind encoded"));
        table.add_x(*x);
        table.add_z(*z);
        table.add_level(*level);
        if let Some(off) = offs.choose {
            table.add_choose(off);
        }
        if let Some(idx) = index {
            table.add_index(*idx);
        }
        if let Some(id) = source_item_id {
            table.add_source_item_id(*id);
        }
        if let Some(slot) = source_item_slot {
            table.add_source_item_slot(*slot);
        }
        if let Some(id) = target_item_id {
            table.add_target_item_id(*id);
        }
        if let Some(slot) = target_item_slot {
            table.add_target_item_slot(*slot);
        }
    }
}

pub(super) fn interact_use_widget_on_fields<'a, 'b>(
    table: &mut InteractTable<'a, 'b>,
    req: &script::interact::InteractReq,
    offs: &InteractRowOffs<'a>,
) {
    use script::interact::InteractReq;
    if let InteractReq::UseWidgetOn {
        component_id,
        x,
        z,
        level,
        index,
        target_id,
        target_item_id,
        target_item_slot,
        ..
    } = req
    {
        table.add_component_id(*component_id);
        table.add_kind(offs.kind.expect("use-widget-on kind encoded"));
        table.add_x(*x);
        table.add_z(*z);
        table.add_level(*level);
        if let Some(off) = offs.choose {
            table.add_choose(off);
        }
        if let Some(idx) = index {
            table.add_index(*idx);
        }
        if let Some(target_id) = target_id {
            table.add_target_id(*target_id);
        }
        if let Some(id) = target_item_id {
            table.add_target_item_id(*id);
        }
        if let Some(slot) = target_item_slot {
            table.add_target_item_slot(*slot);
        }
    }
}

pub(super) fn interact_woodcut_batch_fields<'a, 'b>(
    table: &mut InteractTable<'a, 'b>,
    req: &script::interact::InteractReq,
) {
    use script::interact::InteractReq;
    if let InteractReq::WoodcutBatch {
        knife_id,
        knife_slot,
        knife_com_id,
        carrier_id,
        carrier_slot,
        carrier_com_id,
        loc_id,
        loc_x,
        loc_z,
        loc_op,
        make_one,
    } = req
    {
        table.add_source_item_id(*knife_id);
        table.add_source_item_slot(*knife_slot);
        table.add_from_x(*knife_com_id);
        table.add_target_item_id(*carrier_id);
        table.add_target_item_slot(*carrier_slot);
        table.add_from_z(*carrier_com_id);
        table.add_target_id(*loc_id);
        table.add_x(*loc_x);
        table.add_z(*loc_z);
        table.add_stand_op(*loc_op);
        table.add_component_id(*make_one);
    }
}

pub(super) fn interact_dialog_fields<'a, 'b>(
    table: &mut InteractTable<'a, 'b>,
    req: &script::interact::InteractReq,
    offs: &InteractRowOffs<'a>,
) {
    use script::interact::InteractReq;
    match req {
        InteractReq::DuelAccept { rules, .. } => {
            table.add_name(offs.name.expect("duel partner name encoded"));
            table.add_action(offs.action.expect("duel screen encoded"));
            table.add_x(*rules);
        }
        InteractReq::ContinueDialog {
            component_id: Some(component_id),
        } => {
            table.add_component_id(*component_id);
        }
        InteractReq::SayPublic { .. } => {
            table.add_name(offs.name.expect("say-public text encoded"));
        }
        InteractReq::Answer { option } => {
            table.add_stand_op(*option);
        }
        InteractReq::AnswerCount { value } => {
            table.add_x(*value);
        }
        InteractReq::IfButton { component_id } => {
            table.add_component_id(*component_id);
        }
        InteractReq::SideTab { tab } => {
            table.add_stand_op(*tab);
        }
        _ => {}
    }
}

pub(super) fn interact_settings_fields<'a, 'b>(
    table: &mut InteractTable<'a, 'b>,
    req: &script::interact::InteractReq,
    offs: &InteractRowOffs<'a>,
) {
    use script::interact::InteractReq;
    match req {
        InteractReq::SetRun { .. }
        | InteractReq::SetRetaliate { .. }
        | InteractReq::SetNoteMode { .. } => {
            table.add_action(offs.action.expect("setting value encoded"));
        }
        InteractReq::SetCameraYaw { yaw } => {
            table.add_x(*yaw);
        }
        InteractReq::RunPolicyOverride { policy } => {
            interact_run_policy_fields(table, policy);
        }
        _ => {}
    }
}

pub(super) fn interact_run_policy_fields<'a, 'b>(
    table: &mut InteractTable<'a, 'b>,
    policy: &Option<api::run_policy::RunPolicyOverride>,
) {
    match policy {
        None => table.add_run_policy_clear(true),
        Some(policy) => {
            if let Some(run_auto) = policy.run_auto {
                table.add_run_auto_kind(if run_auto {
                    RUN_OPTION_TRUE_OR_NAN
                } else {
                    RUN_OPTION_FALSE_OR_FLOOR
                });
            }
            match policy.energy_min {
                Some(api::run_policy::RunEnergyMin::Floor(energy_min)) => {
                    table.add_run_energy_kind(RUN_OPTION_FALSE_OR_FLOOR);
                    table.add_run_energy_min(energy_min);
                }
                Some(api::run_policy::RunEnergyMin::NotANumber) => {
                    table.add_run_energy_kind(RUN_OPTION_TRUE_OR_NAN);
                }
                None => {}
            }
        }
    }
}

pub(super) fn interact_input_fields<'a, 'b>(
    table: &mut InteractTable<'a, 'b>,
    req: &script::interact::InteractReq,
    offs: &InteractRowOffs<'a>,
) {
    use script::interact::InteractReq;
    match req {
        InteractReq::Key { down, .. } => {
            table.add_action(offs.action.expect("key identifier encoded"));
            if let Some(off) = offs.kind {
                table.add_kind(off);
            }
            table.add_index(if *down { 1 } else { 0 });
        }
        InteractReq::KeyGesture {
            duration_ms,
            identity,
            ..
        } => {
            table.add_action(offs.action.expect("key identifier encoded"));
            table.add_index(i32::try_from(*duration_ms).unwrap_or(i32::MAX));
            table.add_input_identity(*identity);
        }
        InteractReq::Mouse {
            down,
            x,
            y,
            button,
            identity,
        } => {
            table.add_index(if *down { 1 } else { 0 });
            table.add_level(*button);
            table.add_xf(*x);
            table.add_yf(*y);
            if *identity != 0 {
                table.add_input_identity(*identity);
            }
        }
        _ => {}
    }
}
