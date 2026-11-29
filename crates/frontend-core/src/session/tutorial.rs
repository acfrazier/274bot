//! The tutorial skip and the tutorial probe, one owner for both front ends.
//!
//! A Local profile caches whether its account is still in the tutorial
//! (`ProfileSettings::tutorial_skipped`). The core learns it with one
//! `getvar tutorial` probe per slot and game session, sent when the focused
//! bot is in a loaded scene and the cached state is unknown; the engine
//! answers with `messageGame("get tutorial: N")` (engine
//! `ClientCheatHandler.ts:279-318`), which the core reads from the slot's
//! chat head. The operator's skip is one command,
//! [`crate::OperatorCommand::SkipTutorial`]: it queues `setvar tutorial 1000`
//! (`ClientCheatHandler.ts:192-245`) and saves the profile as skipped, and it
//! saves nothing when the cheat cannot be queued.
//!
//! Every reply is read once per slot, when the chat head turns to it, and in
//! the order the engine answers cheats (one client's packets are decoded in
//! order, `World.ts:356`): a head the core already read, or a `getvar` reply
//! that arrives before the skip's own `set tutorial: to 1000`, predates the
//! skip and never overwrites it.
//!
//! The skip is then checked against the engine. On a new account
//! (`%tutorial = 0`) login opens the character design, `player_kit`
//! (`tutorial.rs2:49-53`). The protected `setvar` closes it first
//! (`ClientCheatHandler.ts:226-233`); its close trigger queues
//! `tutorial_designed_character` (`Player.ts:780-789`, `tutorial.rs2:136-137`),
//! which the same tick's player phase runs after the cheat
//! (`World.ts:356,379`, `Player.ts:891-906`) and which sets `%tutorial` back
//! to 1 (`tutorial.rs2:139-141`, `tutorial.constant:2`). So once the setvar's
//! reply is seen, the core reads `getvar tutorial` again; a value below 1000
//! gets exactly one more `setvar tutorial 1000`, which stays because the
//! design is closed, and its own read-back. A value still below 1000 after
//! that saves the profile as in the tutorial again, so the skip is offered
//! again rather than retried. A check cut short by a new game session (the
//! host drops queued cheats at a session end, `play_slots.rs:836`) resumes
//! in the next one.
//!
//! All engine replies are type-0 game messages. While the 289 tutorial
//! overlay is up the client captures each of them into its pending-text box
//! (`Client::add_chat`), which shows "Click to continue" until a left click
//! (`Client::handle_chat_if_clicks`) or a cold login clears it. The core
//! clicks a box its own cheats filled away through the capture channel of
//! the focused slot ([`MapDesk::input_connected`]): one Move/Down/Up at
//! [`BOX_ACK_POINT`], gated on that slot's own pending-box fact, once per box,
//! and bound to the capture sender that fed that slot when it was staged. A
//! front end without a capture channel (the TUI draws no game image and
//! sends no pointer input) never clicks: its box stays on that client, where
//! nothing shows it and no bot action reads it, until the slot's next cold
//! login clears it (`Client` cold-login reset of `tut_com_message`) or a
//! later capture channel acks it.

use std::collections::HashMap;

use api::hostlog::{Category, Level, Source};
use host_play::SlotStatus;

use super::{MapDesk, OperatorSession, SubmitError, Submitted};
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

/// The skip cheat's engine reply (`ClientCheatHandler.ts:244`).
const TUTORIAL_SET_REPLY: &str = "set tutorial: to 1000";
/// The engine's refusal of a protected `setvar` while the player cannot act
/// (`ClientCheatHandler.ts:212,231`): the value did not change.
const SETVAR_BUSY_REPLY: &str = "Please finish what you are doing first.";

/// The tutorial bookkeeping of every slot, for one play session: a new
/// [`host_play::Play`] starts it empty.
#[derive(Debug, Default)]
pub(crate) struct TutorialProbe {
    slots: HashMap<String, SlotTutorial>,
}

impl TutorialProbe {
    /// `status`'s bookkeeping, rearmed when its row reports a new game
    /// session.
    fn slot(&mut self, status: &SlotStatus) -> Option<&mut SlotTutorial> {
        let name = status.username.as_str();
        if !self.slots.contains_key(name) {
            self.slots
                .insert(name.to_owned(), SlotTutorial::new(status.stream_epoch));
        }
        let slot = self.slots.get_mut(name)?;
        if slot.epoch != status.stream_epoch {
            slot.rearm(status.stream_epoch);
        }
        Some(slot)
    }
}

/// One slot's tutorial bookkeeping within one game session of that slot.
#[derive(Debug)]
struct SlotTutorial {
    /// The row's `stream_epoch` (bumped at every session boundary,
    /// `play_status.rs:674`): the session this belongs to.
    epoch: u32,
    /// The chat head last read. A reply is read once, when the head turns
    /// to it.
    head: String,
    /// The `chat_seq` last read alongside `head`. Distinguishes a newly
    /// received line whose text matches the previous head (for example, a
    /// second `"Please finish what you are doing first."`).
    chat_seq: u64,
    /// The probe was queued this session.
    probed: bool,
    /// What the core's own cheats on this slot wait for.
    step: Step,
    /// A cheat of ours was queued this session, so the pending-text box may
    /// be ours. Only a box on such a slot is ever clicked away.
    ours: bool,
    /// The present box was already clicked away. Cleared when the box goes
    /// away, so the next box still drains exactly once. An unfocused slot or
    /// one without a capture channel never sets it, so its box waits for a
    /// later pump.
    drained: bool,
}

/// The core's own cheat sequence on one slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Idle,
    /// `getvar tutorial` for `why`: owed until queued (`sent`), then its
    /// reply is read.
    Get {
        why: Why,
        sent: bool,
    },
    /// The skip's `setvar tutorial 1000`: owed until queued (`sent`), then
    /// its reply is awaited. `reseed` marks the one follow-up.
    Set {
        reseed: bool,
        sent: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Why {
    /// The focused bot's state is unknown.
    Probe,
    /// The skip's setvar was answered: read what stayed after the tick's
    /// queued scripts. `reseeded`: the one follow-up setvar went out.
    Verify { reseeded: bool },
}

impl SlotTutorial {
    fn new(epoch: u32) -> Self {
        Self {
            epoch,
            head: String::new(),
            chat_seq: 0,
            probed: false,
            step: Step::Idle,
            ours: false,
            drained: false,
        }
    }

    /// A new game session: its login cleared the chat and the box, and the
    /// host dropped the cheats still queued for the old one. The probe is
    /// armed again; a skip still being checked reads the engine again in
    /// this session, keeping its one follow-up.
    fn rearm(&mut self, epoch: u32) {
        self.epoch = epoch;
        self.head.clear();
        self.chat_seq = 0;
        self.probed = false;
        self.ours = false;
        self.drained = false;
        self.step = match self.step {
            Step::Set {
                reseed: reseeded,
                sent: true,
            }
            | Step::Get {
                why: Why::Verify { reseeded },
                ..
            } => Step::Get {
                why: Why::Verify { reseeded },
                sent: false,
            },
            owed @ Step::Set { sent: false, .. } => owed,
            Step::Idle
            | Step::Get {
                why: Why::Probe, ..
            } => Step::Idle,
        };
    }
}

/// Whether `status`'s session can take a cheat: in game, in a loaded scene.
fn ready(status: &SlotStatus) -> bool {
    status.ingame && status.scene_state == 2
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
    /// profile write that records the skip. The slot then waits for the
    /// setvar's own reply: every head it shows now, or a `getvar` reply
    /// before that reply, predates the skip.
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
        if let Some(status) = self.statuses.iter().find(|status| status.username == name) {
            if let Some(slot) = self.tutorial.slot(status) {
                slot.head.clone_from(&status.chat_head);
                slot.chat_seq = status.chat_seq;
                slot.step = Step::Set {
                    reseed: false,
                    sent: true,
                };
                // The `setvar` reply fills the box like the probe's.
                slot.ours = true;
            }
        }
        Ok(self.record_tutorial_state(name, true))
    }

    /// The cached tutorial state of `name`'s profile: `None` unknown,
    /// `Some(false)` still in the tutorial, `Some(true)` past it.
    pub fn tutorial_state(&self, name: &str) -> Option<bool> {
        self.vault.as_ref()?.get(name)?.settings.tutorial_skipped
    }

    /// The per-pump tutorial work, after [`Self::poll_host`]: read each
    /// slot's new `get tutorial: N` reply as its cached state, follow a skip
    /// through its read-back (one follow-up setvar at most), then (Local
    /// `class`, unless a File scenario `owned` the accounts' game effects)
    /// probe the focused bot once per game session and click a box our own
    /// cheat filled away through `desk`'s capture channel. `Err` is the last
    /// refused write of a reading.
    pub fn pump_tutorial(
        &mut self,
        class: ProfileClass,
        owned: bool,
        desk: &mut MapDesk,
    ) -> Result<(), String> {
        let statuses = std::mem::take(&mut self.statuses);
        let mut result = Ok(());
        for status in &statuses {
            if let Err(error) = self.step_tutorial(status) {
                result = Err(crate::profile_saves::ProfileWriteRefused(error).to_string());
            }
        }
        if !owned && class == ProfileClass::Local {
            self.send_tutorial_probe(&statuses);
            self.drain_tutorial_box(&statuses, desk);
        }
        self.statuses = statuses;
        result
    }

    /// Read `status`'s new chat head, if it has one, then queue a cheat the
    /// slot owes once its session can take it.
    fn step_tutorial(&mut self, status: &SlotStatus) -> Result<(), String> {
        let name = status.username.as_str();
        let Some(slot) = self.tutorial.slot(status) else {
            return Ok(());
        };
        let fresh = slot.chat_seq != status.chat_seq || slot.head != status.chat_head;
        if fresh {
            slot.chat_seq = status.chat_seq;
            slot.head.clone_from(&status.chat_head);
        }
        let step = slot.step;
        let mut result = Ok(());
        if fresh {
            let head = status.chat_head.as_str();
            let reading = match parse_getvar_line(head) {
                Some(("tutorial", value)) => Some(value),
                _ => None,
            };
            match (step, reading) {
                (Step::Set { reseed, sent: true }, _)
                    if head == TUTORIAL_SET_REPLY || head == SETVAR_BUSY_REPLY =>
                {
                    // The setvar ran (or was refused), and the tick's queued
                    // scripts with it: read what stayed.
                    slot.step = Step::Get {
                        why: Why::Verify { reseeded: reseed },
                        sent: false,
                    };
                }
                // Until the setvar's own reply, every reading was asked
                // before it.
                (Step::Set { .. }, _) => {}
                (
                    Step::Get {
                        why: Why::Verify { reseeded },
                        sent: true,
                    },
                    Some(value),
                ) => result = self.verify_tutorial_skip(name, value, reseeded),
                // A read-back not queued yet: this reading is older.
                (Step::Get { sent: false, .. }, _) => {}
                (
                    Step::Idle
                    | Step::Get {
                        why: Why::Probe, ..
                    },
                    Some(value),
                ) => {
                    slot.step = Step::Idle;
                    result = self
                        .record_tutorial_state(name, value >= TUTORIAL_DONE)
                        .map(drop);
                }
                (_, None) => {}
            }
        }
        self.send_owed_tutorial_cheat(status);
        result
    }

    /// The read-back of a skip: `value` is what stayed after the setvar's
    /// tick. Below 1000 the first time, the skip closed a new account's
    /// character design, whose queued script set the tutorial back to 1
    /// (module docs); the design is closed now, so one more setvar stays.
    fn verify_tutorial_skip(
        &mut self,
        name: &str,
        value: i32,
        reseeded: bool,
    ) -> Result<(), String> {
        let (step, level, line) = if value >= TUTORIAL_DONE {
            (
                Step::Idle,
                Level::Info,
                format!("tutorial skip held: the engine reads tutorial {value}"),
            )
        } else if !reseeded {
            (
                Step::Set {
                    reseed: true,
                    sent: false,
                },
                Level::Info,
                format!(
                    "tutorial skip: the engine reads tutorial {value} after the skip \
                     (a closed character design); sending {TUTORIAL_SKIP_CHEAT} once more"
                ),
            )
        } else {
            (
                Step::Idle,
                Level::Warn,
                format!(
                    "tutorial skip did not hold: the engine still reads tutorial {value}; \
                     the skip is offered again"
                ),
            )
        };
        if let Some(slot) = self.tutorial.slots.get_mut(name) {
            slot.step = step;
        }
        crate::log::global().slot_line(name, Source::Host, level, &line);
        api::host_log!(stderr; Category::Echo, level, slot = name, "{line}");
        match step {
            Step::Idle => self
                .record_tutorial_state(name, value >= TUTORIAL_DONE)
                .map(drop),
            _ => Ok(()),
        }
    }

    /// Queue the read-back or the follow-up setvar `status`'s slot owes,
    /// once its session can take a cheat. A refused cheat stays owed for
    /// the next pump.
    fn send_owed_tutorial_cheat(&mut self, status: &SlotStatus) {
        let name = status.username.as_str();
        let cheat = match self.tutorial.slots.get(name).map(|slot| slot.step) {
            Some(Step::Get { sent: false, .. }) => TUTORIAL_PROBE,
            Some(Step::Set { sent: false, .. }) => TUTORIAL_SKIP_CHEAT,
            _ => return,
        };
        if !ready(status) || self.debug_command_internal(name, cheat).is_err() {
            return;
        }
        if let Some(slot) = self.tutorial.slots.get_mut(name) {
            match &mut slot.step {
                Step::Get { sent, .. } | Step::Set { sent, .. } => *sent = true,
                Step::Idle => {}
            }
            slot.ours = true;
        }
    }

    /// Queue the probe for the focused bot once per game session, when its
    /// state is unknown and it is in a loaded scene. A refused probe was not
    /// sent: the next pump asks again.
    fn send_tutorial_probe(&mut self, statuses: &[SlotStatus]) {
        let Some(name) = self.selected.as_deref() else {
            return;
        };
        if self.tutorial_state(name).is_some() {
            return;
        }
        let Some(status) = statuses.iter().find(|status| status.username == name) else {
            return;
        };
        let idle = self
            .tutorial
            .slots
            .get(name)
            .is_some_and(|slot| !slot.probed && slot.step == Step::Idle);
        if !idle || !ready(status) || self.debug_command_internal(name, TUTORIAL_PROBE).is_err() {
            return;
        }
        if let Some(slot) = self.tutorial.slots.get_mut(name) {
            slot.probed = true;
            slot.ours = true;
            slot.step = Step::Get {
                why: Why::Probe,
                sent: true,
            };
        }
    }

    /// Click the focused slot's pending-text box away once, when our own
    /// cheat may have filled it and the capture channel feeds that slot.
    /// The click is gated on the slot's own pending-box fact, never on its
    /// chat head, so chat turnover cannot hide the box and an absent box is
    /// never clicked into the chat minimenu. It is bound to the capture
    /// sender that feeds the slot now, so a focus change before the frame
    /// submits cannot deliver it to another bot. A missing capture channel
    /// or an unfocused slot only defers.
    fn drain_tutorial_box(&mut self, statuses: &[SlotStatus], desk: &mut MapDesk) {
        // Bookkeeping needs no focus or capture: a slot whose box is gone
        // is ready to drain its next box exactly once.
        for status in statuses {
            if !status.tutorial_pending {
                if let Some(slot) = self.tutorial.slots.get_mut(status.username.as_str()) {
                    slot.drained = false;
                }
            }
        }
        let Some(name) = self.selected.as_deref() else {
            return;
        };
        let Some(slot) = self.tutorial.slots.get_mut(name) else {
            return;
        };
        if !slot.ours || slot.drained {
            return;
        }
        let pending = statuses
            .iter()
            .any(|status| status.username == name && status.tutorial_pending);
        if !pending {
            return;
        }
        let Some(sender) = desk.duplicate_input_sender() else {
            return;
        };
        let (x, y) = BOX_ACK_POINT;
        let staged = desk.stage_captured_input_to(&sender, InputEv::Move { x, y })
            && desk.stage_captured_input_to(&sender, InputEv::Down { button: 1, x, y })
            && desk.stage_captured_input_to(&sender, InputEv::Up);
        if !staged {
            return;
        }
        slot.drained = true;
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
