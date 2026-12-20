use super::super::super::*;
use super::ComponentContext;

impl Client {
    pub(super) fn add_button_options(
        &mut self,
        child: &IfTypeView<'_>,
        child_x: i32,
        child_y: i32,
        context: &ComponentContext,
    ) {
        if !button_hit(child, child_x, child_y, context) {
            return;
        }
        match child.button_type {
            ButtonType::BUTTON_OK => self.add_ok_button_options(child),
            ButtonType::BUTTON_TARGET if self.target_mode == 0 => {
                self.add_target_button_option(child);
            }
            ButtonType::BUTTON_CLOSE => {
                self.push_option("Close".into(), MiniMenuAction::CLOSE_BUTTON, 0, 0, child.id);
            }
            ButtonType::BUTTON_TOGGLE if !child.button_text.is_empty() => {
                self.push_option(
                    child.button_text.clone(),
                    MiniMenuAction::TOGGLE_BUTTON,
                    0,
                    0,
                    child.id,
                );
            }
            ButtonType::BUTTON_SELECT if !child.button_text.is_empty() => {
                self.push_option(
                    child.button_text.clone(),
                    MiniMenuAction::SELECT_BUTTON,
                    0,
                    0,
                    child.id,
                );
            }
            ButtonType::BUTTON_CONTINUE
                if !self.resumed_pause_button && !child.button_text.is_empty() =>
            {
                self.push_option(
                    child.button_text.clone(),
                    MiniMenuAction::PAUSE_BUTTON,
                    0,
                    0,
                    child.id,
                );
            }
            _ => {}
        }
    }

    // TS 9798-9807: a friend/ignore-list component
    // overrides the button text with Remove/Message
    // options; otherwise the label fires IF_BUTTON.
    fn add_ok_button_options(&mut self, child: &IfTypeView<'_>) {
        let mut override_ = false;
        if child.client_code != 0 {
            override_ = self.add_social_options(child);
        }
        // Java 5962-5966: no empty-text gate. Emote
        // tiles on the player-controls panel are OK
        // graphics with empty option strings.
        if !override_ {
            self.push_option(
                child.button_text.clone(),
                MiniMenuAction::IF_BUTTON,
                0,
                0,
                child.id,
            );
        }
    }

    // prefix is the first word of `target_verb`
    // (TS 9808-9811)
    fn add_target_button_option(&mut self, child: &IfTypeView<'_>) {
        let mut prefix = child.target_verb.clone();
        if let Some(space) = prefix.find(' ') {
            prefix.truncate(space);
        }
        let option = format!("{} @gre@{}", prefix, child.target_base);
        self.push_option(option, MiniMenuAction::TGT_BUTTON, 0, 0, child.id);
    }
}

fn button_hit(
    child: &IfTypeView<'_>,
    child_x: i32,
    child_y: i32,
    context: &ComponentContext,
) -> bool {
    context.mouse_x >= child_x
        && context.mouse_y >= child_y
        && context.mouse_x < child_x + child.width
        && context.mouse_y < child_y + child.height
}
