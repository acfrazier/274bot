//! `Interact` row wire-order string offsets and the grouped op-string
//! lookup used by `interact_off`.

use super::*;
use flatbuffers::{DefaultAllocator, ForwardsUOffset, Vector};

pub(super) type InteractTable<'a, 'b> = InteractBuilder<'a, 'b, DefaultAllocator>;

/// String/vector offsets for one `Interact` row, encoded in wire order so
/// string dedup and buffer layout stay byte-identical to the monolithic
/// encoder.
pub(super) struct InteractRowOffs<'b> {
    pub(super) kind: Option<WIPOffset<&'b str>>,
    pub(super) name: Option<WIPOffset<&'b str>>,
    pub(super) choose: Option<WIPOffset<&'b str>>,
    pub(super) action: Option<WIPOffset<&'b str>>,
    pub(super) avoid: Option<WIPOffset<Vector<'b, ForwardsUOffset<AvoidRect<'b>>>>>,
    pub(super) cross: Option<WIPOffset<Vector<'b, ForwardsUOffset<&'b str>>>>,
    pub(super) data: Option<WIPOffset<Vector<'b, u8>>>,
}

impl<'b> InteractRowOffs<'b> {
    pub(super) fn new(b: &mut FlatBufferBuilder<'b>, req: &script::interact::InteractReq) -> Self {
        Self {
            kind: interact_kind_off(b, req),
            name: interact_name_off(b, req),
            choose: interact_choose_off(b, req),
            action: interact_action_off(b, req),
            avoid: interact_avoid_off(b, req),
            cross: interact_cross_off(b, req),
            data: interact_data_off(b, req),
        }
    }
}

fn interact_op_open(req: &script::interact::InteractReq) -> Option<&'static str> {
    use script::interact::InteractReq;
    match req {
        InteractReq::OpenBooth { .. } => Some("open-booth"),
        InteractReq::OpenStand { .. } => Some("open-stand"),
        InteractReq::Close => Some("close"),
        InteractReq::CloseModal => Some("close-modal"),
        InteractReq::FlushOut => Some("flush-out"),
        InteractReq::SideTab { .. } => Some("side-tab"),
        _ => None,
    }
}

fn interact_op_locomotion(req: &script::interact::InteractReq) -> Option<&'static str> {
    use script::interact::InteractReq;
    match req {
        InteractReq::Walk { .. } => Some("walk"),
        InteractReq::WalkNear { .. } => Some("walk-near"),
        InteractReq::WalkNearestBank => Some("walk-nearest-bank"),
        InteractReq::AbortWalk { .. } => Some("abort-walk"),
        InteractReq::WalkTo { .. } => Some("walk-to"),
        InteractReq::RecoveryAnchor { .. } => Some("recovery-anchor"),
        InteractReq::RecoveryAnchorNone => Some("recovery-anchor-none"),
        _ => None,
    }
}

fn interact_op_inspect(req: &script::interact::InteractReq) -> Option<&'static str> {
    use script::interact::InteractReq;
    match req {
        InteractReq::InspectRoute { .. } => Some("inspect-route"),
        InteractReq::InspectAck { .. } => Some("inspect-ack"),
        InteractReq::CastNpc { .. } => Some("cast-npc"),
        InteractReq::ProgressRead { .. } => Some("progress-read"),
        _ => None,
    }
}

fn interact_op_bank(req: &script::interact::InteractReq) -> Option<&'static str> {
    use script::interact::InteractReq;
    match req {
        InteractReq::Deposit { .. } => Some("deposit"),
        InteractReq::Withdraw { .. } => Some("withdraw"),
        InteractReq::WithdrawX { .. } => Some("withdraw-x"),
        InteractReq::Held { .. } => Some("held"),
        InteractReq::HeldOp { .. } => Some("held-op"),
        _ => None,
    }
}

fn interact_op_inventory(req: &script::interact::InteractReq) -> Option<&'static str> {
    use script::interact::InteractReq;
    match req {
        InteractReq::InvButton { .. } => Some("inv-button"),
        InteractReq::PuzzleMove { .. } => Some("puzzle-move"),
        InteractReq::BankDrag { .. } => Some("bank-drag"),
        InteractReq::ShopButton { .. } => Some("shop-button"),
        InteractReq::MakePanel { .. } => Some("make-panel"),
        InteractReq::Wear { .. } => Some("wear"),
        InteractReq::Unequip { .. } => Some("unequip"),
        _ => None,
    }
}

fn interact_op_entity(req: &script::interact::InteractReq) -> Option<&'static str> {
    use script::interact::InteractReq;
    match req {
        InteractReq::Npc { .. } => Some("npc"),
        InteractReq::Loc { .. } => Some("loc"),
        InteractReq::Obj { .. } => Some("obj"),
        InteractReq::Player { .. } => Some("player"),
        InteractReq::UseOn { .. } => Some("use-on"),
        InteractReq::UseWidgetOn { .. } => Some("use-widget-on"),
        InteractReq::WoodcutBatch { .. } => Some("woodcut-batch"),
        _ => None,
    }
}

fn interact_op_dialog(req: &script::interact::InteractReq) -> Option<&'static str> {
    use script::interact::InteractReq;
    match req {
        InteractReq::ContinueDialog { .. } => Some("continue"),
        InteractReq::Answer { .. } => Some("answer"),
        InteractReq::AnswerCount { .. } => Some("answer-count"),
        InteractReq::IfButton { .. } => Some("if-button"),
        InteractReq::DuelAccept { .. } => Some("duel-accept"),
        InteractReq::SayPublic { .. } => Some("say-public"),
        _ => None,
    }
}

fn interact_op_settings(req: &script::interact::InteractReq) -> Option<&'static str> {
    use script::interact::InteractReq;
    match req {
        InteractReq::SetRun { .. } => Some("set-run"),
        InteractReq::SetRetaliate { .. } => Some("set-retaliate"),
        InteractReq::SetNoteMode { .. } => Some("set-note-mode"),
        InteractReq::SetCameraYaw { .. } => Some("set-camera-yaw"),
        InteractReq::RunPolicyOverride { .. } => Some("run-policy"),
        _ => None,
    }
}

fn interact_op_lifecycle(req: &script::interact::InteractReq) -> Option<&'static str> {
    use script::interact::InteractReq;
    match req {
        InteractReq::NoteProgress => Some("note-progress"),
        InteractReq::LoopSettled => Some("loop-settled"),
        InteractReq::WaitEnqueued => Some("wait-enqueued"),
        InteractReq::WaitSettled => Some("wait-settled"),
        _ => None,
    }
}

fn interact_op_channel(req: &script::interact::InteractReq) -> Option<&'static str> {
    use script::interact::InteractReq;
    match req {
        InteractReq::ChannelOpen { .. } => Some("channel-open"),
        InteractReq::ChannelPost { .. } => Some("channel-post"),
        InteractReq::ChannelClose { .. } => Some("channel-close"),
        InteractReq::ChannelMessage { .. } => Some("channel-message"),
        InteractReq::ChannelStatus { .. } => Some("channel-status"),
        _ => None,
    }
}

fn interact_op_input(req: &script::interact::InteractReq) -> Option<&'static str> {
    use script::interact::InteractReq;
    match req {
        InteractReq::Key { .. } => Some("key"),
        InteractReq::KeyGesture { .. } => Some("key-gesture"),
        InteractReq::Mouse { .. } => Some("mouse"),
        _ => None,
    }
}

/// The wire op string for a request. Gather/combat families are Luau-only
/// and unreachable here, exactly as in the monolithic encoder.
pub(super) fn interact_op_wire(req: &script::interact::InteractReq) -> &'static str {
    interact_op_open(req)
        .or_else(|| interact_op_locomotion(req))
        .or_else(|| interact_op_inspect(req))
        .or_else(|| interact_op_bank(req))
        .or_else(|| interact_op_inventory(req))
        .or_else(|| interact_op_entity(req))
        .or_else(|| interact_op_dialog(req))
        .or_else(|| interact_op_settings(req))
        .or_else(|| interact_op_lifecycle(req))
        .or_else(|| interact_op_channel(req))
        .or_else(|| interact_op_input(req))
        .expect("gather/combat families are Luau-only")
}

fn interact_kind_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    req: &script::interact::InteractReq,
) -> Option<WIPOffset<&'b str>> {
    use script::interact::InteractReq;
    match req {
        InteractReq::OpenStand { kind, .. }
        | InteractReq::UseOn { kind, .. }
        | InteractReq::UseWidgetOn { kind, .. }
        | InteractReq::ShopButton { kind, .. } => Some(b.create_string(kind)),
        InteractReq::Key { code, .. } if !code.is_empty() => Some(b.create_string(code)),
        _ => None,
    }
}

fn interact_name_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    req: &script::interact::InteractReq,
) -> Option<WIPOffset<&'b str>> {
    use script::interact::InteractReq;
    match req {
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
    }
}

fn interact_choose_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    req: &script::interact::InteractReq,
) -> Option<WIPOffset<&'b str>> {
    use script::interact::InteractReq;
    match req {
        InteractReq::OpenStand { choose, .. } => choose.as_deref().map(|c| b.create_string(c)),
        InteractReq::UseOn { target_name, .. } | InteractReq::UseWidgetOn { target_name, .. } => {
            target_name.as_deref().map(|n| b.create_string(n))
        }
        _ => None,
    }
}

fn interact_action_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    req: &script::interact::InteractReq,
) -> Option<WIPOffset<&'b str>> {
    use script::interact::InteractReq;
    match req {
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
    }
}

fn interact_avoid_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    req: &script::interact::InteractReq,
) -> Option<WIPOffset<Vector<'b, ForwardsUOffset<AvoidRect<'b>>>>> {
    use script::interact::InteractReq;
    match req {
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
    }
}

fn interact_cross_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    req: &script::interact::InteractReq,
) -> Option<WIPOffset<Vector<'b, ForwardsUOffset<&'b str>>>> {
    use script::interact::InteractReq;
    match req {
        InteractReq::Walk { cross, .. }
        | InteractReq::WalkNear { cross, .. }
        | InteractReq::InspectRoute { cross, .. }
            if !cross.is_empty() =>
        {
            let names: Vec<_> = cross.iter().map(|name| b.create_string(name)).collect();
            Some(b.create_vector(&names))
        }
        _ => None,
    }
}

fn interact_data_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    req: &script::interact::InteractReq,
) -> Option<WIPOffset<Vector<'b, u8>>> {
    use script::interact::InteractReq;
    match req {
        InteractReq::ChannelPost { data, .. } | InteractReq::ChannelMessage { data, .. } => {
            Some(b.create_vector(data))
        }
        _ => None,
    }
}
