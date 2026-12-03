//! `Interact` row encoder.

use super::*;

pub(super) fn interact_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    req: &script::interact::InteractReq,
    lineage: Option<u64>,
    mirror_owner: Option<u64>,
) -> WIPOffset<Interact<'b>> {
    use script::interact::InteractReq;
    let op_off = b.create_string(match req {
        InteractReq::OpenBooth { .. } => "open-booth",
        InteractReq::OpenStand { .. } => "open-stand",
        InteractReq::Walk { .. } => "walk",
        InteractReq::WalkNear { .. } => "walk-near",
        InteractReq::WalkNearestBank => "walk-nearest-bank",
        InteractReq::GatherRun { .. }
        | InteractReq::GatherStop { .. }
        | InteractReq::CombatFight { .. }
        | InteractReq::CombatStop { .. } => unreachable!("gather/combat families are Luau-only"),
        InteractReq::CastNpc { .. } => "cast-npc",
        InteractReq::ProgressRead { .. } => "progress-read",
        InteractReq::AbortWalk { .. } => "abort-walk",
        InteractReq::InspectRoute { .. } => "inspect-route",
        InteractReq::InspectAck { .. } => "inspect-ack",
        InteractReq::WalkTo { .. } => "walk-to",
        InteractReq::Deposit { .. } => "deposit",
        InteractReq::Withdraw { .. } => "withdraw",
        InteractReq::WithdrawX { .. } => "withdraw-x",
        InteractReq::Held { .. } => "held",
        InteractReq::HeldOp { .. } => "held-op",
        InteractReq::InvButton { .. } => "inv-button",
        InteractReq::PuzzleMove { .. } => "puzzle-move",
        InteractReq::BankDrag { .. } => "bank-drag",
        InteractReq::ShopButton { .. } => "shop-button",
        InteractReq::MakePanel { .. } => "make-panel",
        InteractReq::Close => "close",
        InteractReq::Npc { .. } => "npc",
        InteractReq::Loc { .. } => "loc",
        InteractReq::Obj { .. } => "obj",
        InteractReq::Player { .. } => "player",
        InteractReq::UseOn { .. } => "use-on",
        InteractReq::UseWidgetOn { .. } => "use-widget-on",
        InteractReq::ContinueDialog { .. } => "continue",
        InteractReq::Answer { .. } => "answer",
        InteractReq::AnswerCount { .. } => "answer-count",
        InteractReq::IfButton { .. } => "if-button",
        InteractReq::DuelAccept { .. } => "duel-accept",
        InteractReq::CloseModal => "close-modal",
        InteractReq::SideTab { .. } => "side-tab",
        InteractReq::Wear { .. } => "wear",
        InteractReq::Unequip { .. } => "unequip",
        InteractReq::SetRun { .. } => "set-run",
        InteractReq::SetRetaliate { .. } => "set-retaliate",
        InteractReq::SetNoteMode { .. } => "set-note-mode",
        InteractReq::SetCameraYaw { .. } => "set-camera-yaw",
        InteractReq::NoteProgress => "note-progress",
        InteractReq::LoopSettled => "loop-settled",
        InteractReq::WaitEnqueued => "wait-enqueued",
        InteractReq::WaitSettled => "wait-settled",
        InteractReq::RecoveryAnchor { .. } => "recovery-anchor",
        InteractReq::RecoveryAnchorNone => "recovery-anchor-none",
        InteractReq::ChannelOpen { .. } => "channel-open",
        InteractReq::ChannelPost { .. } => "channel-post",
        InteractReq::ChannelClose { .. } => "channel-close",
        InteractReq::ChannelMessage { .. } => "channel-message",
        InteractReq::ChannelStatus { .. } => "channel-status",
        InteractReq::Key { .. } => "key",
        InteractReq::KeyGesture { .. } => "key-gesture",
        InteractReq::Mouse { .. } => "mouse",
        InteractReq::RunPolicyOverride { .. } => "run-policy",
        InteractReq::SayPublic { .. } => "say-public",
    });
    let kind_off = match req {
        InteractReq::OpenStand { kind, .. }
        | InteractReq::UseOn { kind, .. }
        | InteractReq::UseWidgetOn { kind, .. }
        | InteractReq::ShopButton { kind, .. } => Some(b.create_string(kind)),
        InteractReq::Key { code, .. } if !code.is_empty() => Some(b.create_string(code)),
        _ => None,
    };
    let name_off = match req {
        InteractReq::OpenBooth { name, .. } | InteractReq::OpenStand { name, .. } => {
            name.as_deref().map(|n| b.create_string(n))
        }
        InteractReq::Deposit { name, .. }
        | InteractReq::Withdraw { name, .. }
        | InteractReq::WithdrawX { name, .. }
        | InteractReq::Held { name, .. }
        | InteractReq::Npc { name, .. }
        | InteractReq::Player { name, .. }
        | InteractReq::UseOn { name, .. }
        | InteractReq::ShopButton { name, .. }
        | InteractReq::Wear { name, .. }
        | InteractReq::Unequip { name }
        | InteractReq::ChannelOpen { name, .. }
        | InteractReq::ChannelPost { name, .. }
        | InteractReq::ChannelClose { name, .. }
        | InteractReq::ChannelMessage { sender: name, .. }
        | InteractReq::DuelAccept { partner: name, .. } => Some(b.create_string(name)),
        InteractReq::ProgressRead { name, .. } => Some(b.create_string(name)),
        InteractReq::SayPublic { text } => Some(b.create_string(text)),
        InteractReq::Obj { name, .. } => name.as_deref().map(|n| b.create_string(n)),
        _ => None,
    };
    let choose_off = match req {
        InteractReq::OpenStand { choose, .. } => choose.as_deref().map(|c| b.create_string(c)),
        InteractReq::UseOn { target_name, .. } | InteractReq::UseWidgetOn { target_name, .. } => {
            target_name.as_deref().map(|n| b.create_string(n))
        }
        _ => None,
    };
    let action_off = match req {
        InteractReq::OpenBooth { action, .. } => {
            action.as_deref().map(|action| b.create_string(action))
        }
        InteractReq::Withdraw { action, .. }
        | InteractReq::WithdrawX { action, .. }
        | InteractReq::Held { action, .. } => Some(b.create_string(action)),
        InteractReq::Npc { action, .. }
        | InteractReq::Loc { action, .. }
        | InteractReq::Obj { action, .. }
        | InteractReq::Player { action, .. } => Some(b.create_string(action)),
        InteractReq::SetRun { on }
        | InteractReq::SetRetaliate { on }
        | InteractReq::SetNoteMode { on } => Some(b.create_string(if *on { "on" } else { "off" })),
        InteractReq::Walk {
            allow_teleports: true,
            ..
        }
        | InteractReq::WalkNear {
            allow_teleports: true,
            ..
        } => Some(b.create_string("tele")),
        InteractReq::Key { key, .. } | InteractReq::KeyGesture { key, .. } => {
            Some(b.create_string(key))
        }
        InteractReq::ChannelStatus { message, .. } => Some(b.create_string(message)),
        InteractReq::DuelAccept { screen, .. } => Some(b.create_string(screen)),
        _ => None,
    };
    let avoid_off = match req {
        InteractReq::InspectRoute { avoid, .. }
        | InteractReq::Walk { avoid, .. }
        | InteractReq::WalkNear { avoid, .. }
            if !avoid.is_empty() || matches!(req, InteractReq::InspectRoute { .. }) =>
        {
            let offs: Vec<_> = avoid
                .iter()
                .map(|entry| match entry {
                    script::interact::InspectAvoidWire::Rect {
                        min_x,
                        max_x,
                        min_z,
                        max_z,
                        level,
                    } => avoid_rect_off(b, *min_x, *max_x, *min_z, *max_z, *level),
                    script::interact::InspectAvoidWire::Catalog(id) => avoid_catalog_off(b, id),
                    script::interact::InspectAvoidWire::Unsupported => avoid_invalid_off(b),
                })
                .collect();
            Some(b.create_vector(&offs))
        }
        _ => None,
    };
    let cross_off = match req {
        InteractReq::Walk { cross, .. }
        | InteractReq::WalkNear { cross, .. }
        | InteractReq::InspectRoute { cross, .. }
            if !cross.is_empty() =>
        {
            let names: Vec<_> = cross.iter().map(|name| b.create_string(name)).collect();
            Some(b.create_vector(&names))
        }
        _ => None,
    };
    let data_off = match req {
        InteractReq::ChannelPost { data, .. } | InteractReq::ChannelMessage { data, .. } => {
            Some(b.create_vector(data))
        }
        _ => None,
    };
    let mut table = InteractBuilder::new(b);
    table.add_op(op_off);
    if let Some(lineage) = lineage {
        table.add_lineage(lineage);
    }
    if let Some(mirror_owner) = mirror_owner {
        table.add_mirror_owner(mirror_owner);
    }
    match req {
        InteractReq::GatherRun { .. }
        | InteractReq::GatherStop { .. }
        | InteractReq::CombatFight { .. }
        | InteractReq::CombatStop { .. } => unreachable!("gather/combat families are Luau-only"),
        InteractReq::ProgressRead {
            request_id,
            journal_only,
            ..
        } => {
            table.add_request_id(*request_id);
            table.add_name(name_off.expect("progress-read quest id encoded"));
            table.add_progress_journal_only(*journal_only);
        }
        InteractReq::CastNpc { .. } => {
            unreachable!("cast-npc starts must use typed seat starts")
        }
        InteractReq::ChannelOpen { channel_id, .. }
        | InteractReq::ChannelClose { channel_id, .. } => {
            table.add_channel_id(*channel_id);
            table.add_name(name_off.expect("channel name encoded"));
        }
        InteractReq::ChannelPost { channel_id, .. } => {
            table.add_channel_id(*channel_id);
            table.add_name(name_off.expect("channel post name encoded"));
            table.add_data(data_off.expect("channel post data encoded"));
        }
        InteractReq::ChannelMessage {
            channel_id, seq, ..
        } => {
            table.add_channel_id(*channel_id);
            table.add_name(name_off.expect("channel message sender encoded"));
            table.add_seq(*seq);
            table.add_data(data_off.expect("channel message data encoded"));
        }
        InteractReq::ChannelStatus { channel_id, .. } => {
            table.add_channel_id(*channel_id);
            table.add_action(action_off.expect("channel status message encoded"));
        }
        InteractReq::DuelAccept { rules, .. } => {
            table.add_name(name_off.expect("duel partner name encoded"));
            table.add_action(action_off.expect("duel screen encoded"));
            table.add_x(*rules);
        }
        InteractReq::ShopButton {
            id,
            slot,
            component,
            chunk,
            ..
        } => {
            table.add_kind(kind_off.expect("shop-button kind encoded"));
            table.add_name(name_off.expect("shop-button item name encoded"));
            table.add_index(*slot);
            table.add_bank_item_id(*id);
            table.add_component_id(*component);
            table.add_stand_op(*chunk);
        }
        InteractReq::OpenBooth {
            x, z, level, id, ..
        } => {
            table.add_x(*x);
            table.add_z(*z);
            table.add_level(*level);
            table.add_index(*id);
            if let Some(off) = name_off {
                table.add_name(off);
            }
            if let Some(off) = action_off {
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
            table.add_kind(kind_off.expect("open-stand kind encoded"));
            if let Some(off) = name_off {
                table.add_name(off);
            }
            if let Some(op) = stand_op {
                table.add_stand_op(*op);
            }
            if let Some(off) = choose_off {
                table.add_choose(off);
            }
        }
        InteractReq::WalkNear {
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
        } => {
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
            if let Some(off) = action_off {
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
        InteractReq::WalkNearestBank => {}
        InteractReq::AbortWalk { request_id } => {
            table.add_request_id(*request_id);
        }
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
        InteractReq::Walk {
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
        } => {
            table.add_x(*x);
            table.add_z(*z);
            table.add_level(*level);
            if *request_id != 0 {
                table.add_request_id(*request_id);
            }
            if *track_door_crossing {
                table.add_track_door_crossing(true);
            }
            if let Some(off) = action_off {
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
        InteractReq::WalkTo { x, z, level } | InteractReq::RecoveryAnchor { x, z, level } => {
            table.add_x(*x);
            table.add_z(*z);
            table.add_level(*level);
            if let Some(off) = action_off {
                table.add_action(off);
            }
        }
        InteractReq::Deposit { id, .. } => {
            table.add_name(name_off.expect("deposit item name encoded"));
            if let Some(id) = id {
                table.add_bank_item_id(*id);
            }
        }
        InteractReq::Withdraw { .. } => {
            table.add_name(name_off.expect("withdraw item name encoded"));
            table.add_action(action_off.expect("withdraw action encoded"));
        }
        InteractReq::WithdrawX {
            count,
            bank_item_id,
            lands_as_id,
            bank_generation,
            ..
        } => {
            table.add_name(name_off.expect("withdraw-x item name encoded"));
            table.add_x(*count);
            table.add_bank_item_id(*bank_item_id);
            table.add_lands_as_id(*lands_as_id);
            table.add_action(action_off.expect("withdraw-x action encoded"));
            table.add_bank_generation(*bank_generation);
        }
        InteractReq::Held { slot, .. } => {
            debug_assert!(slot.is_none(), "slot-exact Held is native-only");
            table.add_name(name_off.expect("held item name encoded"));
            table.add_action(action_off.expect("held action encoded"));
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
        InteractReq::Close => {}
        InteractReq::Npc { index, .. } => {
            table.add_name(name_off.expect("npc name encoded"));
            table.add_action(action_off.expect("npc action encoded"));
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
            table.add_action(action_off.expect("loc action encoded"));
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
            if let Some(off) = name_off {
                table.add_name(off);
            }
            table.add_action(action_off.expect("object action encoded"));
            if let Some(id) = id {
                table.add_index(*id);
            }
        }
        InteractReq::Player { .. } => {
            table.add_name(name_off.expect("player name encoded"));
            table.add_action(action_off.expect("player action encoded"));
        }
        InteractReq::UseOn {
            x,
            z,
            level,
            index,
            source_item_id,
            source_item_slot,
            target_item_id,
            target_item_slot,
            ..
        } => {
            table.add_name(name_off.expect("use-on item name encoded"));
            table.add_kind(kind_off.expect("use-on kind encoded"));
            table.add_x(*x);
            table.add_z(*z);
            table.add_level(*level);
            if let Some(off) = choose_off {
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
        InteractReq::UseWidgetOn {
            component_id,
            x,
            z,
            level,
            index,
            target_id,
            target_item_id,
            target_item_slot,
            ..
        } => {
            table.add_component_id(*component_id);
            table.add_kind(kind_off.expect("use-widget-on kind encoded"));
            table.add_x(*x);
            table.add_z(*z);
            table.add_level(*level);
            if let Some(off) = choose_off {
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
        InteractReq::ContinueDialog { component_id } => {
            if let Some(component_id) = component_id {
                table.add_component_id(*component_id);
            }
        }
        InteractReq::SayPublic { .. } => {
            table.add_name(name_off.expect("say-public text encoded"));
        }
        InteractReq::CloseModal
        | InteractReq::NoteProgress
        | InteractReq::LoopSettled
        | InteractReq::WaitEnqueued
        | InteractReq::WaitSettled
        | InteractReq::RecoveryAnchorNone => {}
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
        InteractReq::Wear { id, slot, .. } => {
            table.add_name(name_off.expect("wear item name encoded"));
            if let Some(id) = id {
                table.add_target_item_id(*id);
            }
            if let Some(slot) = slot {
                table.add_target_item_slot(*slot);
            }
        }
        InteractReq::Unequip { .. } => {
            table.add_name(name_off.expect("unequip item name encoded"));
        }
        InteractReq::SetRun { .. }
        | InteractReq::SetRetaliate { .. }
        | InteractReq::SetNoteMode { .. } => {
            table.add_action(action_off.expect("setting value encoded"));
        }
        InteractReq::SetCameraYaw { yaw } => {
            table.add_x(*yaw);
        }
        InteractReq::RunPolicyOverride { policy } => match policy {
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
        },
        InteractReq::Key { down, .. } => {
            table.add_action(action_off.expect("key identifier encoded"));
            if let Some(off) = kind_off {
                table.add_kind(off);
            }
            table.add_index(if *down { 1 } else { 0 });
        }
        InteractReq::KeyGesture {
            duration_ms,
            identity,
            ..
        } => {
            table.add_action(action_off.expect("key identifier encoded"));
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
    }
    // Inspect routes and world walks carry their avoid rectangles.
    if let Some(off) = avoid_off {
        table.add_avoid(off);
    }
    if let Some(off) = cross_off {
        table.add_cross(off);
    }
    table.finish()
}
