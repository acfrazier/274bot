//! Lamp auto-use: Rub, the skill IF, Confirm and the award-dialogue drain,
/// with the pause/stall history that outlives the episode.
use super::*;

use api::hostlog::{Category, Level};

/// One lamp redemption in flight (Rub, skill, Confirm, award). Its attempt
/// history, which outlives the episode, is [`LampHistory`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct LampFlow {
    /// Rub went out: do not Rub again until the skill IF closes.
    pub(super) rubbed: bool,
    /// The skill button went out: the next tick on the IF presses confirm
    /// (2831).
    pub(super) skill_sent: bool,
    /// Confirm went out: the redemption is in flight (the server closes the
    /// IF, consumes the lamp, advances the skill and opens the award
    /// dialogue).
    pub(super) confirmed: bool,
    /// The configured skill's (xp, base) as the Confirm tick's snapshot read
    /// them: the reward is witnessed by the advance past this baseline, never
    /// by a later stale read.
    pub(super) reward: Option<(i32, i32)>,
    /// Award-dialogue continues sent since Confirm ([`MAX_LAMP_DIALOGUE`]).
    pub(super) dialog: u32,
    /// Ticks the current phase has waited without progress
    /// ([`MAX_LAMP_WAIT`] cap).
    pub(super) wait: u32,
    /// The lamp count when Confirm went out. One unstacked lamp leaves the
    /// pack per redemption, so the consume is a drop below this baseline.
    pub(super) confirm_count: Option<i32>,
}

/// The lamp's attempt history. It outlives the episode: a Confirm is never
/// replayed, so the stall latch and the Rub budget survive another family's
/// event until the lamp leaves the pack or `lamp_auto` goes off. It holds no
/// command authority: it only suppresses `ours` and the next Rub.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct LampHistory {
    /// Rub attempts sent in the current redemption (re-Rubs after a missed
    /// skill IF, [`MAX_LAMP_RUBS`] cap; reset when a pause starts a new
    /// episode and when the redemption resolves).
    pub(super) rubs: u32,
    /// Fresh ticks left in a pause before the next Rub. Inert while it counts
    /// down (no act, no hold, no `ours`), so the script runs between Rub
    /// attempts.
    pub(super) park: u32,
    /// The redemption failed after Confirm (or the skill is unclickable) with
    /// the lamp still held: no act and no hold (the status row still detects
    /// it) until the lamp leaves the pack or `lamp_auto` is switched off.
    pub(super) stalled: bool,
}

impl Guardian {
    pub(super) fn lamp_flow(&self) -> LampFlow {
        match self.family() {
            Family::Lamp(flow) => *flow,
            _ => LampFlow::default(),
        }
    }

    pub(super) fn lamp_flow_mut(&mut self) -> &mut LampFlow {
        let family = &mut self.active_mut().family;
        if !matches!(family, Family::Lamp(_)) {
            *family = Family::Lamp(LampFlow::default());
        }
        let Family::Lamp(flow) = family else {
            unreachable!("the family was just made a lamp flow")
        };
        flow
    }

    /// Lamp auto-use, driven to a real redemption: Rub (held op 1,
    /// `opheld1`), wait for the skill IF (2808), press the vault
    /// `lamp_skill` button, then Confirm (2831). A redemption completes on
    /// the count drop below the Confirm-tick count, the observed reward and
    /// the drained award dialogue. A Rub whose skill IF never opens is paused
    /// and re-Rubbed from a fresh snapshot. `lamp_auto` off: detect only.
    pub(super) fn step_lamp<D: Driver>(
        &mut self,
        driver: &mut D,
        snap: &GameSnapshot,
        settings: &ProfileSettings,
    ) {
        if !settings.lamp_auto {
            self.clear_lamp();
            self.end_solver();
            return;
        }
        let lamp_here = lamp_held(snap);
        if self.lamp_flow().confirmed {
            self.step_lamp_redeem(driver, snap, settings);
            return;
        }
        if !lamp_here {
            self.clear_lamp();
            self.end_solver();
            return;
        }
        if snap.modals().main == LAMP_IF_ROOT {
            self.step_lamp_if(driver, snap, settings);
            return;
        }
        self.step_lamp_rub(driver, snap, settings);
    }

    /// The Rub half of [`Guardian::step_lamp`]: press the skill button on the
    /// open IF, or Rub a held lamp.
    fn step_lamp_rub<D: Driver>(
        &mut self,
        driver: &mut D,
        snap: &GameSnapshot,
        settings: &ProfileSettings,
    ) {
        self.lamp_flow_mut().skill_sent = false;
        if self.lamp_flow().rubbed {
            self.wait_for_skill_if(settings);
            return;
        }
        self.send_rub(driver, snap);
    }

    /// Waiting for the skill IF to open after the Rub. After
    /// [`MAX_LAMP_WAIT`] ticks the Rub may have raced an in-flight script
    /// `p_delay` or stale slot: keep the script held and re-Rub from a fresh
    /// snapshot so the script cannot re-arm another delay between attempts.
    /// After [`MAX_LAMP_RUBS`] misses the episode pauses for
    /// [`LAMP_STALL_COOLDOWN`]. Confirm is never replayed.
    fn wait_for_skill_if(&mut self, _settings: &ProfileSettings) {
        self.lamp_flow_mut().wait += 1;
        if self.lamp_flow().wait <= MAX_LAMP_WAIT {
            return;
        }
        if self.lamp.rubs < MAX_LAMP_RUBS {
            api::host_log!(
                Category::RandomEvent,
                Level::Info,
                "lamp: the skill interface never opened; re-rubbing while holding (rub {} of {})",
                self.lamp.rubs + 1,
                MAX_LAMP_RUBS,
            );
            let flow = self.lamp_flow_mut();
            flow.rubbed = false;
            flow.wait = 0;
            return;
        }
        api::host_log!(
            Category::RandomEvent,
            Level::Warn,
            "lamp: the skill interface never opened in {} rubs; pausing {} ticks",
            MAX_LAMP_RUBS,
            LAMP_STALL_COOLDOWN,
        );
        self.lamp.rubs = 0;
        self.pause_lamp(LAMP_STALL_COOLDOWN);
    }

    /// Rub the held lamp; a refusal ends the solver.
    fn send_rub<D: Driver>(&mut self, driver: &mut D, snap: &GameSnapshot) {
        let Some(lamp) = snap.inventory().iter().find(|item| item.def.id == LAMP_OBJ) else {
            self.end_solver();
            return;
        };
        let mut ix = Interactions::new(snap, driver);
        match ix.interact(OpTarget::Item(lamp), ActionSpec::Label("Rub".to_string())) {
            SendResult::Sent { .. } => {
                let flow = self.lamp_flow_mut();
                flow.rubbed = true;
                flow.wait = 0;
                self.lamp.rubs += 1;
            }
            SendResult::Refused { .. } => self.end_solver(),
        }
    }

    /// The skill IF half of [`Guardian::step_lamp`]: press the skill button
    /// once, then Confirm and take the reward baseline from this tick.
    fn step_lamp_if<D: Driver>(
        &mut self,
        driver: &mut D,
        snap: &GameSnapshot,
        settings: &ProfileSettings,
    ) {
        self.lamp_flow_mut().wait = 0;
        if !self.lamp_flow().skill_sent {
            self.press_skill_button(driver, settings);
            return;
        }
        self.confirm_redemption(driver, snap, settings);
    }

    /// Press the configured skill's button. An unknown `lamp_skill` cannot
    /// be clicked at all: no click (fail closed) and no endless hold behind a
    /// lamp the host will not redeem.
    fn press_skill_button<D: Driver>(&mut self, driver: &mut D, settings: &ProfileSettings) {
        let Some(btn) = lamp_skill_button(&settings.lamp_skill) else {
            api::host_log!(
                Category::RandomEvent,
                Level::Warn,
                "lamp: unknown skill {:?}",
                settings.lamp_skill
            );
            self.stall_lamp();
            return;
        };
        press(driver, btn);
        self.lamp_flow_mut().skill_sent = true;
    }

    /// The skill press has settled: confirm, and take the reward baseline
    /// from this tick's snapshot.
    fn confirm_redemption<D: Driver>(
        &mut self,
        driver: &mut D,
        snap: &GameSnapshot,
        settings: &ProfileSettings,
    ) {
        let reward = stat_by_name(snap, &settings.lamp_skill).map(|s| (s.xp, s.base));
        let flow = self.lamp_flow_mut();
        flow.reward = reward;
        flow.dialog = 0;
        flow.wait = 0;
        flow.confirmed = true;
        flow.confirm_count = Some(lamp_count(snap));
        press(driver, LAMP_IF_CONFIRM);
    }

    /// The post-Confirm half of [`Guardian::step_lamp`]. The redemption is
    /// complete when the pack count dropped below the Confirm-tick count
    /// (one lamp consumed), the chosen skill's stat advanced past the
    /// Confirm-tick baseline, and the award dialogue drained. Nothing here
    /// replays a confirmation or drains a dialogue the Confirm did not open.
    pub(super) fn step_lamp_redeem<D: Driver>(
        &mut self,
        driver: &mut D,
        snap: &GameSnapshot,
        settings: &ProfileSettings,
    ) {
        let flow = self.lamp_flow();
        let consumed = flow
            .confirm_count
            .is_some_and(|before| lamp_count(snap) < before);
        let rewarded = reward_landed(snap, &settings.lamp_skill, flow.reward);
        let chat = chat_is_open(snap);
        if consumed {
            if rewarded && !chat {
                self.release_lamp();
                return;
            }
            if chat && flow.dialog < MAX_LAMP_DIALOGUE {
                let mut ix = Interactions::new(snap, driver);
                if matches!(ix.continue_dialog(None), SendResult::Sent { .. }) {
                    let flow = self.lamp_flow_mut();
                    flow.dialog += 1;
                    flow.wait = 0;
                    return;
                }
            }
        }
        self.lamp_flow_mut().wait += 1;
        if self.lamp_flow().wait <= MAX_LAMP_WAIT {
            return;
        }
        if consumed {
            api::host_log!(
                Category::RandomEvent,
                Level::Warn,
                "lamp: the reward never completed; releasing the hold"
            );
            self.release_lamp();
            return;
        }
        api::host_log!(
            Category::RandomEvent,
            Level::Warn,
            "lamp: redemption did not complete; giving up"
        );
        self.stall_lamp();
    }

    /// Drop the lamp flow and its history (a resolved, consumed or abandoned
    /// lamp).
    pub(super) fn clear_lamp(&mut self) {
        self.lamp = LampHistory::default();
        self.end_family(RandomKind::Lamp);
    }

    fn release_lamp(&mut self) {
        self.clear_lamp();
        self.end_solver();
    }

    /// Pause the Rub flow for `ticks` fresh ticks: the lamp is inert while
    /// the pause counts down, so the script runs between attempts. The Rub
    /// budget `rubs` survives the pause.
    fn pause_lamp(&mut self, ticks: u32) {
        self.end_family(RandomKind::Lamp);
        self.lamp.park = ticks;
        self.end_solver();
    }

    /// A stalled redemption or a paused Rub: detected, but not acted on or
    /// held until it resolves.
    pub(super) fn lamp_inert(&self) -> bool {
        self.lamp.stalled || self.lamp.park > 0
    }

    /// Give up on this lamp: release the hold, keep the latch that stops
    /// `tick` from acting/holding again until the lamp leaves the pack or
    /// `lamp_auto` goes off.
    fn stall_lamp(&mut self) {
        self.clear_lamp();
        self.lamp.stalled = true;
        self.end_solver();
    }
}

#[cfg(test)]
#[path = "lamp_tests.rs"]
mod tests;
