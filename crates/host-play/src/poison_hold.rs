use api::condition::{PoisonWindow, WindowReset};

/// The route tile where an assessed poison hold must stop the follow.
#[derive(Debug, Default)]
pub(crate) struct PoisonHold {
    pub(crate) until_index: u16,
    pub(crate) wait: Option<HoldWait>,
    pub(crate) stand_sent: bool,
}

/// The observed-tick wait, with one bounded recovery for a missed observation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HoldWait {
    pub(crate) started: u16,
    pub(crate) deadline: u16,
    recovered_gap: bool,
}

impl HoldWait {
    pub(crate) fn start(started: u16, remaining: u8) -> Self {
        Self {
            started,
            deadline: started.wrapping_add(u16::from(remaining)),
            recovered_gap: false,
        }
    }

    pub(crate) fn recover_frame_gap(&mut self, now: u16, window: PoisonWindow) {
        if self.recovered_gap
            || !window.accepted
            || window.last_reset != WindowReset::FrameGap
            || self.elapsed(now) > self.deadline.wrapping_sub(self.started) + 1
        {
            return;
        }
        let deadline = now.wrapping_add(u16::from(window.remaining));
        let extension = deadline.wrapping_sub(self.deadline);
        // poison.rs2:29,72-75 needs 31 clean edges. Cover one missed deadline
        // update and one replacement window, never a second extension.
        if extension != 0 && extension <= u16::from(crate::slot_condition::CLEAN_TICKS) + 1 {
            self.deadline = deadline;
            self.recovered_gap = true;
        }
    }
    /// Short-window comparison that remains valid across `u16` wraparound.
    pub(crate) fn ended(self, now: u16) -> bool {
        now.wrapping_sub(self.deadline) < 0x8000
    }

    pub(crate) fn elapsed(self, now: u16) -> u16 {
        now.wrapping_sub(self.started)
    }

    pub(crate) fn waited(self, now: u16) -> u8 {
        self.elapsed(now).min(u16::from(u8::MAX)) as u8
    }

    pub(crate) fn remaining(self) -> u8 {
        self.deadline
            .wrapping_sub(self.started)
            .min(u16::from(u8::MAX)) as u8
    }
}

impl PoisonHold {
    /// Start the hold window once. A second publication cannot restart it.
    pub(crate) fn start_wait(&mut self, now: u16, remaining: u8) -> Option<HoldWait> {
        if self.wait.is_some() {
            return None;
        }
        let wait = HoldWait::start(now, remaining);
        self.wait = Some(wait);
        Some(wait)
    }
}
