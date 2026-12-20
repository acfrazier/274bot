// Focused Client implementation slice.
use super::*;

#[path = "runtime_loops/chat.rs"]
mod chat;
#[path = "runtime_loops/title.rs"]
mod title;

impl Client {
    pub fn title_screen_loop(&mut self) {
        self.title_screen_loop_impl();
    }

    pub fn chat_mode_loop(&mut self) {
        self.chat_mode_loop_impl();
    }

    pub fn handle_chat_input(&mut self) {
        // J274 Client.java:10193-10199: count poll calls, not queued characters.
        self.tick_cyclelogic4();
        loop {
            let key = self.shell.poll_key();
            if key == -1 {
                break;
            }
            self.consume_chat_key(key);
        }
    }

    pub fn consume_chat_key(&mut self, key: i32) {
        self.consume_chat_key_impl(key);
    }
}
