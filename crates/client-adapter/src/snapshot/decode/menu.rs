use super::super::*;
use super::track;
use client::client::MiniMenuAction;

/// Borrow the current minimenu's structured operation and target identities.
/// This reads only the published entry prefix and retains no per-tick state.
pub fn menu_entries(client: &Client) -> impl Iterator<Item = MenuEntryView> + '_ {
    let count = usize::try_from(client.menu_num_entries)
        .unwrap_or(0)
        .min(client.menu_action.len())
        .min(client.menu_param_a.len())
        .min(client.menu_param_b.len())
        .min(client.menu_param_c.len());
    (0..count).map(move |index| {
        let raw_action = client.menu_action[index];
        let priority = raw_action >= MiniMenuAction::_PRIORITY;
        let action = if priority {
            raw_action - MiniMenuAction::_PRIORITY
        } else {
            raw_action
        };
        let operation = menu_operation(action);
        let a = client.menu_param_a[index];
        let b = client.menu_param_b[index];
        let c = client.menu_param_c[index];
        let target = menu_target(client, operation, a, b, c);
        MenuEntryView {
            operation,
            target,
            priority,
        }
    })
}

const MENU_OPERATION_TABLE: [(i32, MenuOperation); 61] = [
    (MiniMenuAction::CANCEL, MenuOperation::Cancel),
    (MiniMenuAction::WALK, MenuOperation::Walk),
    (MiniMenuAction::OP_LOC1, MenuOperation::LocOption(1)),
    (MiniMenuAction::OP_LOC2, MenuOperation::LocOption(2)),
    (MiniMenuAction::OP_LOC3, MenuOperation::LocOption(3)),
    (MiniMenuAction::OP_LOC4, MenuOperation::LocOption(4)),
    (MiniMenuAction::OP_LOC5, MenuOperation::LocOption(5)),
    (MiniMenuAction::OP_LOC6, MenuOperation::LocExamine),
    (MiniMenuAction::TGT_LOC, MenuOperation::LocTarget),
    (MiniMenuAction::USEHELD_ONLOC, MenuOperation::UseItemOnLoc),
    (MiniMenuAction::OP_NPC1, MenuOperation::NpcOption(1)),
    (MiniMenuAction::OP_NPC2, MenuOperation::NpcOption(2)),
    (MiniMenuAction::OP_NPC3, MenuOperation::NpcOption(3)),
    (MiniMenuAction::OP_NPC4, MenuOperation::NpcOption(4)),
    (MiniMenuAction::OP_NPC5, MenuOperation::NpcOption(5)),
    (MiniMenuAction::OP_NPC6, MenuOperation::NpcExamine),
    (MiniMenuAction::TGT_NPC, MenuOperation::NpcTarget),
    (MiniMenuAction::USEHELD_ONNPC, MenuOperation::UseItemOnNpc),
    (MiniMenuAction::OP_OBJ1, MenuOperation::GroundItemOption(1)),
    (MiniMenuAction::OP_OBJ2, MenuOperation::GroundItemOption(2)),
    (MiniMenuAction::OP_OBJ3, MenuOperation::GroundItemOption(3)),
    (MiniMenuAction::OP_OBJ4, MenuOperation::GroundItemOption(4)),
    (MiniMenuAction::OP_OBJ5, MenuOperation::GroundItemOption(5)),
    (MiniMenuAction::OP_OBJ6, MenuOperation::GroundItemExamine),
    (MiniMenuAction::TGT_OBJ, MenuOperation::GroundItemTarget),
    (
        MiniMenuAction::USEHELD_ONOBJ,
        MenuOperation::UseItemOnGroundItem,
    ),
    (MiniMenuAction::OP_PLAYER1, MenuOperation::PlayerOption(1)),
    (MiniMenuAction::OP_PLAYER2, MenuOperation::PlayerOption(2)),
    (MiniMenuAction::OP_PLAYER3, MenuOperation::PlayerOption(3)),
    (MiniMenuAction::OP_PLAYER4, MenuOperation::PlayerOption(4)),
    (MiniMenuAction::OP_PLAYER5, MenuOperation::PlayerOption(5)),
    (
        MiniMenuAction::ACCEPT_DUELREQ,
        MenuOperation::AcceptDuelRequest,
    ),
    (
        MiniMenuAction::ACCEPT_TRADEREQ,
        MenuOperation::AcceptTradeRequest,
    ),
    (MiniMenuAction::TGT_PLAYER, MenuOperation::PlayerTarget),
    (
        MiniMenuAction::USEHELD_ONPLAYER,
        MenuOperation::UseItemOnPlayer,
    ),
    (MiniMenuAction::OP_HELD1, MenuOperation::InventoryOption(1)),
    (MiniMenuAction::OP_HELD2, MenuOperation::InventoryOption(2)),
    (MiniMenuAction::OP_HELD3, MenuOperation::InventoryOption(3)),
    (MiniMenuAction::OP_HELD4, MenuOperation::InventoryOption(4)),
    (MiniMenuAction::OP_HELD5, MenuOperation::InventoryOption(5)),
    (MiniMenuAction::OP_HELD6, MenuOperation::InventoryExamine),
    (MiniMenuAction::TGT_HELD, MenuOperation::InventoryTarget),
    (
        MiniMenuAction::USEHELD_ONHELD,
        MenuOperation::UseItemOnInventory,
    ),
    (
        MiniMenuAction::INV_BUTTON1,
        MenuOperation::InventoryButton(1),
    ),
    (
        MiniMenuAction::INV_BUTTON2,
        MenuOperation::InventoryButton(2),
    ),
    (
        MiniMenuAction::INV_BUTTON3,
        MenuOperation::InventoryButton(3),
    ),
    (
        MiniMenuAction::INV_BUTTON4,
        MenuOperation::InventoryButton(4),
    ),
    (
        MiniMenuAction::INV_BUTTON5,
        MenuOperation::InventoryButton(5),
    ),
    (MiniMenuAction::IF_BUTTON, MenuOperation::InterfaceButton),
    (MiniMenuAction::TGT_BUTTON, MenuOperation::TargetButton),
    (MiniMenuAction::CLOSE_BUTTON, MenuOperation::CloseButton),
    (MiniMenuAction::TOGGLE_BUTTON, MenuOperation::ToggleButton),
    (MiniMenuAction::SELECT_BUTTON, MenuOperation::SelectButton),
    (MiniMenuAction::PAUSE_BUTTON, MenuOperation::PauseButton),
    (MiniMenuAction::USEHELD_START, MenuOperation::UseHeldStart),
    (MiniMenuAction::ABUSE_REPORT, MenuOperation::ReportAbuse),
    (MiniMenuAction::FRIENDLIST_ADD, MenuOperation::FriendListAdd),
    (MiniMenuAction::IGNORELIST_ADD, MenuOperation::IgnoreListAdd),
    (
        MiniMenuAction::FRIENDLIST_DEL,
        MenuOperation::FriendListDelete,
    ),
    (
        MiniMenuAction::IGNORELIST_DEL,
        MenuOperation::IgnoreListDelete,
    ),
    (
        MiniMenuAction::MESSAGE_PRIVATE,
        MenuOperation::PrivateMessage,
    ),
];

fn menu_operation(action: i32) -> MenuOperation {
    MENU_OPERATION_TABLE
        .iter()
        .find(|(known, _)| *known == action)
        .map_or(MenuOperation::Unknown(action), |(_, operation)| *operation)
}

fn menu_target(
    client: &Client,
    operation: MenuOperation,
    a: i32,
    b: i32,
    c: i32,
) -> MenuTargetView {
    match operation {
        MenuOperation::NpcOption(_)
        | MenuOperation::NpcExamine
        | MenuOperation::NpcTarget
        | MenuOperation::UseItemOnNpc => npc_menu_target(client, a),
        MenuOperation::PlayerOption(_)
        | MenuOperation::PlayerTarget
        | MenuOperation::UseItemOnPlayer => MenuTargetView::Player { index: a },
        MenuOperation::AcceptDuelRequest | MenuOperation::AcceptTradeRequest => {
            MenuTargetView::Raw([a, b, c])
        }
        MenuOperation::LocOption(_) | MenuOperation::LocTarget | MenuOperation::UseItemOnLoc => {
            MenuTargetView::Loc {
                typecode: a,
                x: b,
                z: c,
            }
        }
        MenuOperation::LocExamine => MenuTargetView::Loc {
            typecode: (a >> 14) & 0x7fff,
            x: b,
            z: c,
        },
        MenuOperation::GroundItemOption(_)
        | MenuOperation::GroundItemExamine
        | MenuOperation::GroundItemTarget
        | MenuOperation::UseItemOnGroundItem => MenuTargetView::GroundItem { id: a, x: b, z: c },
        _ => other_menu_target(operation, a, b, c),
    }
}

fn other_menu_target(operation: MenuOperation, a: i32, b: i32, c: i32) -> MenuTargetView {
    match operation {
        MenuOperation::InventoryOption(_)
        | MenuOperation::InventoryExamine
        | MenuOperation::InventoryTarget
        | MenuOperation::UseItemOnInventory
        | MenuOperation::InventoryButton(_)
        | MenuOperation::UseHeldStart => MenuTargetView::InventoryItem {
            id: a,
            slot: b,
            component_id: c,
        },
        MenuOperation::InterfaceButton
        | MenuOperation::TargetButton
        | MenuOperation::CloseButton
        | MenuOperation::ToggleButton
        | MenuOperation::SelectButton
        | MenuOperation::PauseButton => MenuTargetView::Component { id: c },
        MenuOperation::Walk => MenuTargetView::CursorPosition { x: b, y: c },
        MenuOperation::Cancel => MenuTargetView::None,
        _ => MenuTargetView::Raw([a, b, c]),
    }
}

fn npc_menu_target(client: &Client, a: i32) -> MenuTargetView {
    MenuTargetView::Npc {
        index: a,
        type_id: usize::try_from(a)
            .ok()
            .and_then(|index| client.npc.get(index))
            .and_then(|npc| npc.as_ref())
            .and_then(|npc| npc.r#type)
            .and_then(|type_id| i32::try_from(type_id).ok()),
    }
}

impl Snap<'_> {
    /// Menu rebuild: the minimenu entries and the login message. The menu
    /// is rebuilt locally every frame (`build_minimenu`) with no packet,
    /// so the entries are compared against the cached copy before
    /// allocating; the login message is rebuilt only when its source
    /// fields differ from the cached rendering.
    pub(in crate::snapshot) fn rebuild_menu(&mut self, client: &Client) -> bool {
        let mut changed = track(client.gens.iface, &mut self.menu_gate);
        let n = client.menu_num_entries.max(0) as usize;
        if self.menu_entries.len() != n
            || !self
                .menu_entries
                .iter()
                .zip(client.menu_option.iter().take(n))
                .all(|(cached, live)| cached == live)
        {
            self.menu_entries = client.menu_option.iter().take(n).cloned().collect();
            changed = true;
        }
        if update_login_message(
            &mut self.login_message,
            &client.login_mes1,
            &client.login_mes2,
        ) {
            changed = true;
        }
        changed
    }
}

fn update_login_message(dst: &mut String, mes1: &str, mes2: &str) -> bool {
    let matches = match (mes1.is_empty(), mes2.is_empty()) {
        (true, true) => dst.is_empty(),
        (true, false) => dst == mes2,
        (false, true) => dst == mes1,
        (false, false) => {
            dst.len() == mes1.len() + 1 + mes2.len()
                && dst.starts_with(mes1)
                && dst.as_bytes().get(mes1.len()) == Some(&b'\n')
                && &dst[mes1.len() + 1..] == mes2
        }
    };
    if matches {
        return false;
    }
    dst.clear();
    if !mes1.is_empty() {
        dst.push_str(mes1);
    }
    if !mes2.is_empty() {
        if !dst.is_empty() {
            dst.push('\n');
        }
        dst.push_str(mes2);
    }
    true
}
