//! Borrowed, scalar scenario views and the surface nav settings front ends read.
use std::time::Duration;

use super::{FleetStart, ScenarioNav, ScenarioView};

impl ScenarioView<'_> {
    pub fn name(&self) -> &str {
        self.name
    }

    pub fn profile_count(&self) -> usize {
        self.profile_count
    }

    pub fn mainland(&self) -> bool {
        self.mainland
    }

    pub fn renderer(&self) -> bool {
        self.renderer
    }

    pub fn only_render_selected(&self) -> bool {
        self.only_render_selected
    }

    pub fn capture(&self) -> bool {
        self.capture
    }

    pub fn full_rate(&self) -> bool {
        self.full_rate
    }

    pub fn deadline(&self) -> Duration {
        self.deadline
    }

    pub fn terminal_shot(&self) -> Option<&str> {
        self.terminal_shot
    }

    pub fn start_script(&self) -> Option<&str> {
        self.start_script
    }

    pub fn start_file(&self) -> Option<&str> {
        self.start_file
    }

    /// The guardian events the live profile saves as Fight.
    pub fn guardian_fight(&self) -> &'static [&'static str] {
        self.guardian_fight
    }

    pub fn fleet_start(&self) -> Option<FleetStart> {
        self.fleet_start
    }

    pub fn wait_script_stop(&self) -> Option<&str> {
        self.wait_script_stop
    }

    pub fn inject_companion_as(&self) -> Option<&str> {
        self.inject_companion_as
    }

    /// The seeded profiles' usernames, in seed order.
    pub fn seed_usernames(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.seed_profiles.iter().map(|(username, _)| *username)
    }

    /// How many companion slots the scenario drives beside its seed.
    pub fn companion_count(&self) -> usize {
        self.companion_count
    }

    /// Whether a step starts the scenario's script.
    pub fn has_start_script_step(&self) -> bool {
        self.has_start_script_step
    }

    pub fn nav(&self) -> ScenarioNav {
        self.nav
    }
}

impl From<&scenario::ScenarioNav> for ScenarioNav {
    fn from(nav: &scenario::ScenarioNav) -> Self {
        Self {
            allow_teleports: nav.allow_teleports,
            allow_wilderness: nav.allow_wilderness,
            show_nav_path: nav.show_nav_path,
            hop_labels: nav.hop_labels,
            hop_label_px: nav.hop_label_px,
            collision_fill: nav.collision_fill,
            nsew_labels: nav.nsew_labels,
            client_trail: nav.client_trail,
            component_flood: nav.component_flood,
            camera_follow: nav.camera_follow,
            engine_speed_ms: nav.engine_speed_ms,
        }
    }
}

impl ScenarioNav {
    pub fn allow_teleports(&self) -> bool {
        self.allow_teleports
    }
    pub fn allow_wilderness(&self) -> bool {
        self.allow_wilderness
    }
    pub fn show_nav_path(&self) -> bool {
        self.show_nav_path
    }
    pub fn hop_labels(&self) -> bool {
        self.hop_labels
    }
    pub fn hop_label_px(&self) -> i32 {
        self.hop_label_px
    }
    pub fn collision_fill(&self) -> bool {
        self.collision_fill
    }
    pub fn nsew_labels(&self) -> bool {
        self.nsew_labels
    }
    pub fn client_trail(&self) -> bool {
        self.client_trail
    }
    pub fn component_flood(&self) -> bool {
        self.component_flood
    }
    pub fn camera_follow(&self) -> bool {
        self.camera_follow
    }
    pub fn engine_speed_ms(&self) -> Option<u32> {
        self.engine_speed_ms
    }
}
