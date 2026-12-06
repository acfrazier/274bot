//! Distance progress of a herd step: the windows of goal distance that show whether the NPC is
//! moving toward its goal.
use super::*;

#[derive(Clone, Copy, Debug)]
pub(super) struct DistanceWindow {
    pub(super) started: u64,
    pub(super) ended: u64,
    pub(super) from: i32,
    pub(super) to: i32,
}

impl std::fmt::Display for DistanceWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "ticks {}..{} distance {} to {}",
            self.started, self.ended, self.from, self.to,
        )
    }
}

pub(super) struct DistanceProgress {
    initial: i32,
    current: i32,
    window_distance: i32,
    window_started: u64,
    losing_started: u64,
    losing_from: Option<i32>,
}

impl DistanceProgress {
    pub(super) fn new(distance: i32, now: u64) -> Self {
        Self {
            initial: distance,
            current: distance,
            window_distance: distance,
            window_started: now,
            losing_started: 0,
            losing_from: None,
        }
    }

    pub(super) fn observe(
        &mut self,
        distance: i32,
        now: u64,
    ) -> Option<(DistanceWindow, Option<DistanceWindow>)> {
        self.current = distance;
        if now.saturating_sub(self.window_started) < PROGRESS_WINDOW_TICKS {
            return None;
        }
        let window = DistanceWindow {
            started: self.window_started,
            ended: now,
            from: self.window_distance,
            to: distance,
        };
        let regressed = distance > self.window_distance.saturating_add(REGRESSION_MARGIN_TILES);
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "herd-progress-window tick={now} ticks={} from_distance={} to_distance={distance} net_tiles={} regression_margin={REGRESSION_MARGIN_TILES} regressed={regressed}",
            now.saturating_sub(self.window_started),
            self.window_distance,
            self.window_distance - distance,
        );
        // A previous loss ends exactly where this window starts. Keep its
        // start only, rather than retain the shared boundary twice per bot.
        let previous = self.losing_from.map(|from| DistanceWindow {
            started: self.losing_started,
            ended: self.window_started,
            from,
            to: self.window_distance,
        });
        self.window_distance = distance;
        self.window_started = now;
        if regressed {
            // Each window includes a timer return. One loss can be recovered.
            // Two consecutive losses show a regain rate below the return rate.
            self.losing_started = window.started;
            self.losing_from = Some(window.from);
            Some((window, previous))
        } else {
            self.losing_from = None;
            None
        }
    }

    pub(super) fn improved(&self) -> bool {
        self.current < self.initial
    }
}
