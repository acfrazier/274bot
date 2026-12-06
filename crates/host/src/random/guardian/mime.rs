//! The Mime stage: watch the mime NPC's performance and answer its emote
/// chat once per chat-open.
use super::*;

/// The Mime stage's watch and answer state. It ends with its episode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct MimeStage {
    /// The last emote anim seq the mime NPC showed.
    last_seen: Option<i32>,
    /// The emote button went out for the open chat: no repeat press until the
    /// chat closes.
    answered: bool,
}

impl Guardian {
    pub(super) fn mime_stage(&self) -> MimeStage {
        match self.family() {
            Family::Mime(stage) => *stage,
            _ => MimeStage::default(),
        }
    }

    pub(super) fn mime_mut(&mut self) -> &mut MimeStage {
        let family = &mut self.active_mut().family;
        if !matches!(family, Family::Mime(_)) {
            *family = Family::Mime(MimeStage::default());
        }
        let Family::Mime(stage) = family else {
            unreachable!("the family was just made a mime stage")
        };
        stage
    }

    /// Copy the mime's performance: watch the mime NPC's anim; when the
    /// emote chat (6543) opens, press the button for the last seen emote,
    /// once per chat-open (rs2b0t `performMimeStage`). The trapped hold is
    /// the square's; the act ends when the player leaves the stage.
    pub(super) fn step_mime<D: Driver>(&mut self, driver: &mut D, snap: &GameSnapshot) {
        if !on_mime_square(snap) {
            self.end_solver();
            return;
        }
        self.watch_mime(snap);
        if snap.modals().chat == MIME_IF_ROOT {
            self.answer_mime(driver);
            return;
        }
        self.mime_mut().answered = false;
    }

    /// Watch the mime NPC (rs2b0t watches every frame).
    fn watch_mime(&mut self, snap: &GameSnapshot) {
        for npc in snap.npcs() {
            if npc
                .name
                .as_deref()
                .is_some_and(|name| name.eq_ignore_ascii_case("mime"))
                && mime_answer(npc.animation).is_some()
            {
                self.mime_mut().last_seen = Some(npc.animation);
            }
        }
    }

    /// Emote chat up: answer with the last seen emote, then wait for the
    /// chat to close (a still-open chat must not re-press).
    fn answer_mime<D: Driver>(&mut self, driver: &mut D) {
        let stage = self.mime_stage();
        if stage.answered {
            return;
        }
        if let Some(answer) = stage.last_seen.and_then(mime_answer) {
            press(driver, MIME_IF_BUTTONS[answer]);
            self.mime_mut().answered = true;
        }
    }
}
