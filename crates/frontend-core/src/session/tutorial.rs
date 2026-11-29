//! The tutorial skip and the tutorial probe, one owner for both front ends.
//!
//! A Local profile caches whether its account is still in the tutorial
//! (`ProfileSettings::tutorial_skipped`). The core learns it with one
//! `getvar tutorial` probe per slot and session, sent when the focused bot is
//! in a loaded scene and the cached state is unknown; the engine answers with
//! `messageGame("get tutorial: N")` (engine `ClientCheatHandler.ts:279-318`),
//! which every pump adopts from the slot's chat head. The operator's skip is
//! one command, [`crate::OperatorCommand::SkipTutorial`]: it queues
//! `setvar tutorial 1000` (`ClientCheatHandler.ts:192-245`) and saves the
//! profile as skipped, and it saves nothing when the cheat cannot be queued.
//!
//! Both engine replies are type-0 game messages. While the 289 tutorial
//! overlay is up the client captures each of them into its pending-text box
//! (`Client::add_chat`), which shows "Click to continue" until a left click
//! (`Client::handle_chat_if_clicks`) or a cold login clears it. The core
//! clicks a box its own probe or skip filled away through the capture
//! channel of the focused slot ([`MapDesk::input_connected`]): one
//! Move/Down/Up at [`BOX_ACK_POINT`], gated on that slot's own pending-box
//! fact, once per box. A front end without a capture channel (the TUI draws
//! no game image and sends no pointer input) never clicks: its box stays on
//! that client, where nothing shows it and no bot action reads it, until the
//! slot's next cold login clears it (`Client` cold-login reset of
//! `tut_com_message`) or a later capture channel acks it.

use std::collections::HashSet;

use api::hostlog::{Category, Level, Source};

use super::{GameInputEvent, MapDesk, OperatorSession, SubmitError, Submitted};
use crate::launch::ProfileClass;
use crate::operations::OperationId;
use crate::surface::InputEv;

/// The skip's name, the first words of every refusal and failure line both
/// front ends show for it.
pub const TUTORIAL_SKIP_LABEL: &str = "Skip tutorial";
/// The cheat the skip sends: the completed tutorial value.
pub const TUTORIAL_SKIP_CHEAT: &str = "setvar tutorial 1000";
/// The probe that reads the cached state.
const TUTORIAL_PROBE: &str = "getvar tutorial";
/// The `tutorial` value at which the content treats the tutorial as done.
const TUTORIAL_DONE: i32 = 1000;
/// Applet point of the box ack, inside the chat surface. Position carries no
/// safety: the click fires only while the clicked slot's own pending box is
/// present, and `handle_chat_if_clicks` consumes any left click to ack it
/// (zeroing the button before the minimenu pass), so the ack can never
/// select a chat option, a trade/duel line, walk, bank, or flip a mode.
const BOX_ACK_POINT: (i32, i32) = (250, 400);

/// Why the focused bot cannot skip the tutorial now
/// ([`OperatorSession::tutorial_skip`]): the first missing precondition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TutorialSkipRefusal {
    /// The bound profile is not Local.
    NotLocal,
    /// No bot is focused.
    NoFocusedBot,
    /// The focused bot's tutorial state has not been read yet.
    StateUnknown,
    /// The focused bot's profile already reads as past the tutorial.
    NotInTutorial,
    /// There is no play session to send the cheat on.
    NoPlaySession,
}

impl TutorialSkipRefusal {
    /// The reason, in the operator's words.
    pub const fn text(self) -> &'static str {
        match self {
            Self::NotLocal => "needs a Local profile",
            Self::NoFocusedBot => "no bot selected",
            Self::StateUnknown => "the bot's tutorial state is not read yet",
            Self::NotInTutorial => "the bot is not in the tutorial",
            Self::NoPlaySession => "no active play session",
        }
    }

    /// The line both front ends show: `Skip tutorial: <reason>`
    /// ([`TUTORIAL_SKIP_LABEL`], then [`Self::text`]).
    pub const fn line(self) -> &'static str {
        match self {
            Self::NotLocal => "Skip tutorial: needs a Local profile",
            Self::NoFocusedBot => "Skip tutorial: no bot selected",
            Self::StateUnknown => "Skip tutorial: the bot's tutorial state is not read yet",
            Self::NotInTutorial => "Skip tutorial: the bot is not in the tutorial",
            Self::NoPlaySession => "Skip tutorial: no active play session",
        }
    }

    /// Whether the control is drawn (disabled) for this refusal. Only a
    /// focused Local bot known to be in the tutorial is offered the skip;
    /// it waits, drawn, only for a play session.
    pub const fn shows_control(self) -> bool {
        matches!(self, Self::NoPlaySession)
    }
}

/// The probe's per-session bookkeeping.
#[derive(Debug, Default)]
pub(crate) struct TutorialProbe {
    /// Slots whose pending-text box our own cheat may have filled this
    /// session: the probe went out, or a skip queued its `setvar`. Only a
    /// box on one of them is ever clicked away.
    sent: HashSet<String>,
    /// The subset of `sent` whose present box was already clicked away.
    /// A slot leaves it when its box goes away, so the next box still
    /// drains exactly once. An unfocused slot or one without a capture
    /// channel is never added, so its box waits for a later pump.
    drained: HashSet<String>,
}

/// An engine `::getvar <name>` reply, `get tutorial: 1000`.
fn parse_getvar_line(text: &str) -> Option<(&str, i32)> {
    let rest = text.strip_prefix("get ")?;
    let (name, value) = rest.rsplit_once(':')?;
    Some((name.trim(), value.trim().parse().ok()?))
}

impl<Io> OperatorSession<Io> {
    /// The focused bot that can skip the tutorial now, or why none can: a
    /// Local `class`, a focused bot, a cached "still in the tutorial" and a
    /// play session. Both front ends draw their control from this answer
    /// ([`TutorialSkipRefusal::shows_control`]); a click or key asks it again,
    /// then either refuses with [`TutorialSkipRefusal::line`] through
    /// [`Self::refuse_unsubmitted`] (one line at the command boundary) or
    /// submits [`crate::OperatorCommand::SkipTutorial`] for the bot it names and
    /// shows [`Self::tutorial_skip_outcome`].
    pub fn tutorial_skip(&self, class: ProfileClass) -> Result<&str, TutorialSkipRefusal> {
        if class != ProfileClass::Local {
            return Err(TutorialSkipRefusal::NotLocal);
        }
        let name = self.selected().ok_or(TutorialSkipRefusal::NoFocusedBot)?;
        match self.tutorial_state(name) {
            None => return Err(TutorialSkipRefusal::StateUnknown),
            Some(true) => return Err(TutorialSkipRefusal::NotInTutorial),
            Some(false) => {}
        }
        if !self.has_play() {
            return Err(TutorialSkipRefusal::NoPlaySession);
        }
        Ok(name)
    }

    /// What a front end shows for a submitted
    /// [`crate::OperatorCommand::SkipTutorial`]: `Ok` when the cheat went out and the
    /// save was queued, else `Skip tutorial: <reason>` (the refused
    /// submission, or the owner's refusal of the cheat, which saves nothing).
    /// The command boundary already logged either refusal.
    pub fn tutorial_skip_outcome(
        &self,
        submitted: &Result<Submitted, SubmitError>,
    ) -> Result<(), String> {
        let reason = match submitted {
            Ok(submitted) => match self.command_failure(submitted.request()) {
                Some(reason) => reason.to_owned(),
                None => return Ok(()),
            },
            Err(error) => error.to_string(),
        };
        Err(format!("{TUTORIAL_SKIP_LABEL}: {reason}"))
    }

    /// One admitted member of [`crate::OperatorCommand::SkipTutorial`]: `Err` is
    /// the owner's refusal (the profile is not known to be in the tutorial,
    /// or the cheat could not be queued: nothing is saved); `Ok` is the
    /// profile write that records the skip.
    pub(super) fn skip_tutorial_member(
        &mut self,
        name: &str,
    ) -> Result<Result<Option<OperationId>, String>, String> {
        match self.tutorial_state(name) {
            None => return Err(TutorialSkipRefusal::StateUnknown.text().to_owned()),
            Some(true) => return Err(TutorialSkipRefusal::NotInTutorial.text().to_owned()),
            Some(false) => {}
        }
        self.debug_command_internal(name, TUTORIAL_SKIP_CHEAT)?;
        // The `setvar` reply fills the box like the probe's.
        self.tutorial.sent.insert(name.to_owned());
        Ok(self.record_tutorial_state(name, true))
    }

    /// The cached tutorial state of `name`'s profile: `None` unknown,
    /// `Some(false)` still in the tutorial, `Some(true)` past it.
    pub fn tutorial_state(&self, name: &str) -> Option<bool> {
        self.vault.as_ref()?.get(name)?.settings.tutorial_skipped
    }

    /// The per-pump tutorial work, after [`Self::poll_host`]: adopt every
    /// slot's `get tutorial: N` reply as its cached state, then (Local
    /// `class`, unless a File scenario `owned` the accounts' game effects)
    /// probe the focused bot once and click a box our own cheat filled away
    /// through `desk`'s capture channel. `Err` is the last refused write of
    /// an adopted reading.
    pub fn pump_tutorial(
        &mut self,
        class: ProfileClass,
        owned: bool,
        desk: &mut MapDesk,
    ) -> Result<(), String> {
        let adopted = self.adopt_tutorial_replies();
        if !owned && class == ProfileClass::Local {
            self.send_tutorial_probe();
            self.drain_tutorial_box(desk);
        }
        adopted
    }

    /// Cache the engine's reading on each slot whose chat head is a
    /// `get tutorial: N` reply: an owner result, not an operator decision.
    fn adopt_tutorial_replies(&mut self) -> Result<(), String> {
        let statuses = std::mem::take(&mut self.statuses);
        let mut result = Ok(());
        for status in &statuses {
            let Some(("tutorial", value)) = parse_getvar_line(&status.chat_head) else {
                continue;
            };
            if let Err(error) = self.record_tutorial_state(&status.username, value >= TUTORIAL_DONE)
            {
                result = Err(crate::profile_saves::ProfileWriteRefused(error).to_string());
            }
        }
        self.statuses = statuses;
        result
    }

    /// Send the probe for the focused bot once per session, when its state
    /// is unknown and it is in a loaded scene.
    fn send_tutorial_probe(&mut self) {
        let Some(name) = self.selected.as_deref() else {
            return;
        };
        if self.tutorial_state(name).is_some() || self.tutorial.sent.contains(name) {
            return;
        }
        let ready = self
            .statuses
            .iter()
            .any(|status| status.username == name && status.ingame && status.scene_state == 2);
        if !ready {
            return;
        }
        self.tutorial.sent.insert(name.to_owned());
        if self.has_play() {
            // A refused probe is retried by nobody: the operator still has
            // the debug command, and the next session probes again.
            let _ = self.debug_command_internal(name, TUTORIAL_PROBE);
        }
    }

    /// Click the focused slot's pending-text box away once, when our own
    /// cheat may have filled it and the capture channel feeds that slot.
    /// The click is gated on the slot's own pending-box fact, never on its
    /// chat head, so chat turnover cannot hide the box and an absent box is
    /// never clicked into the chat minimenu. A missing capture channel or an
    /// unfocused slot only defers.
    fn drain_tutorial_box(&mut self, desk: &mut MapDesk) {
        // Bookkeeping needs no focus or capture: a slot whose box is gone
        // is ready to drain its next box exactly once.
        for status in &self.statuses {
            if !status.tutorial_pending {
                self.tutorial.drained.remove(status.username.as_str());
            }
        }
        let Some(name) = self.selected.as_deref() else {
            return;
        };
        if !self.tutorial.sent.contains(name) || self.tutorial.drained.contains(name) {
            return;
        }
        let pending = self
            .statuses
            .iter()
            .any(|status| status.username == name && status.tutorial_pending);
        if !pending || !desk.input_connected() {
            return;
        }
        let (x, y) = BOX_ACK_POINT;
        let staged = desk.stage_game_input(GameInputEvent::Captured(InputEv::Move { x, y }))
            && desk.stage_game_input(GameInputEvent::Captured(InputEv::Down { button: 1, x, y }))
            && desk.stage_game_input(GameInputEvent::Captured(InputEv::Up));
        if !staged {
            return;
        }
        self.tutorial.drained.insert(name.to_owned());
        // Rare (once per box) and operator-visible both in the app log and
        // on stderr, so live runs can pin the drain instant against shots.
        const ACKED: &str = "getvar drain: acked the tutorial reply's pending-text box";
        crate::log::global().slot_line(name, Source::Host, Level::Info, ACKED);
        api::host_log!(stderr; Category::Echo, Level::Info, slot = name, "{ACKED}");
    }
}

#[cfg(test)]
#[path = "tutorial_tests.rs"]
mod tests;
