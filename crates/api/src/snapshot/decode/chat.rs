use super::super::*;
use super::{children_of, non_empty, track};

impl GameSnapshot {
    /// Chat-family rebuild: the ring head (`chat_text[0]`) is the most
    /// recent message, and the full ring becomes the `chat_lines` view
    /// (index 0 = newest). Each line's `sequence` is the client's own
    /// per-message counter (`chat_seq` bumps once per `add_chat`), so a
    /// burst in one gen bump still gets distinct sequences that only move
    /// forward.
    pub(in crate::snapshot) fn rebuild_chat(&mut self, client: &Client) -> bool {
        if !track(client.gens.chat, &mut self.gens.chat) {
            return false;
        }
        let latest = client.chat_text[0].clone();
        self.chat = (!latest.is_empty()).then_some(latest);
        let head_seq = client.chat_seq as i32;
        self.chat_lines.clear();
        for i in 0..100 {
            let text = client.chat_text[i].clone();
            if text.is_empty() {
                break;
            }
            self.chat_lines.push(ChatLineView {
                type_: client.chat_type[i],
                username: (!client.chat_username[i].is_empty())
                    .then(|| client.chat_username[i].clone()),
                text,
                sequence: head_seq - i as i32,
            });
        }
        true
    }

    /// Chat-options rebuild: the chat modal's BUTTON_OK choices and its
    /// BUTTON_CONTINUE component (the m8aq `chatOptions`/continue).
    pub(in crate::snapshot) fn rebuild_chat_options(&mut self, client: &Client) -> bool {
        if !track(client.gens.iface, &mut self.chat_options_gate) {
            if client.resumed_pause_button && self.chat_continue_component_id != -1 {
                self.chat_continue_component_id = -1;
                return true;
            }
            return false;
        }
        self.chat_options.clear();
        self.chat_continue_component_id = -1;
        if client.chat_modal_id == -1 {
            return true;
        }
        let (continue_id, options) = collect_chat_buttons(client, client.chat_modal_id);
        self.chat_continue_component_id = continue_id;
        self.chat_options = options;
        if client.resumed_pause_button {
            self.chat_continue_component_id = -1;
        }
        true
    }
}

fn collect_chat_buttons(client: &Client, root: i32) -> (i32, Vec<ChatOptionView>) {
    let mut continue_id = -1;
    let mut options = Vec::new();
    let mut queue = vec![root];
    let mut head = 0;
    while head < queue.len() {
        let id = queue[head];
        head += 1;
        let Some(com) = client.if_(id as usize) else {
            continue;
        };
        if com.button_type == ButtonType::BUTTON_CONTINUE && continue_id == -1 {
            continue_id = id;
        }
        if com.button_type == ButtonType::BUTTON_OK {
            let label = if !com.text.is_empty() {
                Some(com.text.to_string())
            } else {
                non_empty(&com.button_text)
            };
            if let Some(text) = label {
                options.push(ChatOptionView {
                    component_id: id,
                    text,
                });
            }
        }
        queue.extend(children_of(&com));
    }
    (continue_id, options)
}
