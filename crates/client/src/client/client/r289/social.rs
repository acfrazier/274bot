use super::super::*;

pub(super) fn apply(client: &mut Client, operation: R289SocialOperation) -> R289Publication {
    match operation {
        R289SocialOperation::IgnoreList(hashes) => {
            client.ignore_count = hashes.len() as i32;
            client.ignore_userhash[..hashes.len()].copy_from_slice(&hashes);
            R289Publication::default()
        }
        R289SocialOperation::Private {
            from,
            message_id,
            staff_mod_level,
            body,
        } => private_message(client, from, message_id, staff_mod_level, body),
        R289SocialOperation::Friend { username, world } => friend(client, username, world),
        R289SocialOperation::FriendLoaded(status) => friend_loaded(client, status),
        R289SocialOperation::ChatFilter {
            public,
            private,
            trade,
        } => chat_filter(client, public, private, trade),
        R289SocialOperation::MessageGame(message) => message_game(client, message),
        R289SocialOperation::SetPlayerOp {
            index,
            priority,
            option,
        } => set_player_op(client, index, priority, option),
    }
}

fn private_message(
    client: &mut Client,
    from: i64,
    message_id: i32,
    staff_mod_level: i32,
    body: Vec<u8>,
) -> R289Publication {
    let before = client.chat_seq;
    let mut body_packet = Packet::new(body);
    let duplicate = client.private_message_ids[..100].contains(&message_id);
    let ignored = staff_mod_level <= 1
        && client.ignore_userhash[..client.ignore_count as usize].contains(&from);
    if !duplicate && !ignored && client.chat_disabled == 0 {
        client.private_message_ids[client.private_message_count as usize] = message_id;
        client.private_message_count = (client.private_message_count + 1) % 100;
        let body_len = body_packet.length();
        let text = WordFilter::filter(&WordPack::unpack(&mut body_packet, body_len));
        let sender = JString::to_screen_name(&JString::to_raw_username(from));
        add_private_chat(client, staff_mod_level, &text, &sender);
    }
    R289Publication {
        chat: client.chat_seq != before,
        ..Default::default()
    }
}

fn add_private_chat(client: &mut Client, staff_mod_level: i32, text: &str, sender: &str) {
    if staff_mod_level == 2 || staff_mod_level == 3 {
        client.add_chat(7, text, &format!("@cr2@{sender}"));
    } else if staff_mod_level == 1 {
        client.add_chat(7, text, &format!("@cr1@{sender}"));
    } else {
        client.add_chat(3, text, sender);
    }
}

fn friend(client: &mut Client, username: i64, world: i32) -> R289Publication {
    let before = client.chat_seq;
    let mut packet = Packet::new(vec![0; 9]);
    packet.p8(username);
    packet.p1(world);
    packet.pos = 0;
    client.apply_update_friendlist(&mut packet);
    R289Publication {
        chat: client.chat_seq != before,
        ..Default::default()
    }
}

fn friend_loaded(client: &mut Client, status: i32) -> R289Publication {
    client.friend_server_status = status;
    client.redraw_side = true;
    R289Publication::default()
}

fn chat_filter(client: &mut Client, public: i32, private: i32, trade: i32) -> R289Publication {
    client.chat_public_mode = public;
    client.chat_private_mode = private;
    client.chat_trade_mode = trade;
    client.redraw_chat_mode = true;
    client.redraw_chat = true;
    R289Publication {
        chat: true,
        ..Default::default()
    }
}

fn message_game(client: &mut Client, message: String) -> R289Publication {
    let before = client.chat_seq;
    client.apply_message_game_text_289(&message);
    R289Publication {
        chat: client.chat_seq != before,
        ..Default::default()
    }
}

fn set_player_op(
    client: &mut Client,
    index: i32,
    priority: i32,
    option: String,
) -> R289Publication {
    if (1..=5).contains(&index) {
        client.player_op[(index - 1) as usize] =
            (!option.eq_ignore_ascii_case("null")).then_some(option);
        client.player_op_priority[(index - 1) as usize] = priority == 0;
    }
    R289Publication::default()
}
