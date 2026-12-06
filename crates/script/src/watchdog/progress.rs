//! Progress reads of [`ProgressWatchdog`]: the levels a run has gained and the
//! experience the watchdog observes.
use super::*;

impl ProgressWatchdog {
    /// Record the current base levels (one per skill slot, in slot order).
    /// The first call of a run fixes its baseline. Call only from a
    /// game-ready observation.
    pub fn note_levels(&mut self, levels: impl Iterator<Item = i32>) {
        let Some(progress) = self.progress.as_deref_mut() else {
            return;
        };
        for (slot, level) in progress.latest.iter_mut().zip(levels) {
            *slot = level.clamp(0, i32::from(u8::MAX)) as u8;
        }
        if !progress.seen {
            progress.baseline = progress.latest;
            progress.seen = true;
        }
    }
    /// The Fleet window's view of the armed run, or `None` when none is
    /// armed. Reads clocks only; it never stamps them.
    pub fn progress(&self, now: Instant) -> Option<ScriptProgress> {
        let run = self.progress.as_deref()?;
        let mut gained = [0u8; SKILL_SLOTS];
        if run.seen {
            for (slot, (latest, base)) in
                gained.iter_mut().zip(run.latest.iter().zip(&run.baseline))
            {
                *slot = latest.saturating_sub(*base);
            }
        }
        Some(ScriptProgress {
            running_for: now.saturating_duration_since(run.started),
            idle_for: (self.state != WatchdogState::Idle
                && !self.frozen
                && self.pair_wait_since.is_none())
            .then(|| self.gameplay_elapsed(now)),
            gained,
        })
    }
    pub fn on_xp(&mut self, now: Instant, xp: &[i32]) {
        if self.state == WatchdogState::Idle {
            self.last_xp = xp.to_vec();
            return;
        }
        if self.last_xp != xp {
            let increased = xp.iter().enumerate().any(|(i, v)| self.xp_raised(i, *v));
            self.last_xp = xp.to_vec();
            if increased {
                self.stamp_gameplay(now);
            }
        }
    }

    /// Whether skill `index` at `value` is above the last observed experience.
    fn xp_raised(&self, index: usize, value: i32) -> bool {
        self.last_xp.get(index).is_none_or(|prev| value > *prev)
    }
}
