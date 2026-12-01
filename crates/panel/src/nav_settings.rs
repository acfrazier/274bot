/// Persisted nav-debug settings (`PanelUiState.nav`, rs2b0t Path-paint
/// defaults) plus the live-harness overlay that forces paint layers on
/// for a run without writing prefs.
///
/// `#[serde(default)]`: supported partial preferences can omit nav members;
/// missing fields take [`Default`] without wiping focus, collapsed sections
/// or other saved preferences.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct NavSettings {
    /// Durable global permission for every walk to use teleports.
    pub allow_teleports: bool,
    /// Durable global permission for every walk to enter the wilderness.
    pub allow_wilderness: bool,
    /// Durable global permission for manual WalkTo to use BankBudget fetch.
    pub allow_bank_fetch: bool,
    /// Durable global permission for every walk to run dialogue steps.
    pub allow_prereq_dialogue: bool,
    /// Durable global permission for every walk to start quests.
    pub allow_quest_start: bool,
    /// Durable global override for every walk to route through danger zones.
    pub allow_danger_zones: bool,
    /// Durable middle-level bit, paired with `allow_danger_zones`.
    pub survivable_routing: bool,
    /// The shared one-time script-scope explanation was dismissed.
    pub script_scope_notice_ack: bool,
    pub show_nav_path: bool,
    pub hop_labels: bool,
    /// 11px default; the settings UI clamps writes to 8..=28.
    pub hop_label_px: i32,
    pub color_path: String,
    pub color_transport: String,
    pub color_click: String,
    pub color_text: String,
    pub collision_fill: bool,
    pub nsew_labels: bool,
    pub client_trail: bool,
    pub color_collision: String,
    pub color_client: String,
    pub color_client_run_alt: String,
    pub component_flood: bool,
    /// Persisted WalkTo map tint for content-defined special areas.
    pub show_special_areas: bool,
    /// Ease orbit yaw toward the remaining path (rs2b0t `navCameraFollow`).
    pub camera_follow: bool,
    /// Pause the owning script after qualifying manual movement cancels its walk.
    pub pause_script_on_manual_walk_abort: bool,
}

impl Default for NavSettings {
    /// rs2b0t Path-paint defaults: path red, transport green, click/text
    /// white, collision reserved blue, client cyan, run-alt yellow.
    fn default() -> Self {
        let walk_globals = frontend_core::WalkGlobals::default();
        Self {
            allow_teleports: false,
            allow_wilderness: false,
            allow_bank_fetch: false,
            allow_prereq_dialogue: true,
            allow_quest_start: true,
            allow_danger_zones: walk_globals.allow_danger_zones(),
            survivable_routing: walk_globals.survivable_routing(),
            script_scope_notice_ack: false,
            show_nav_path: false,
            hop_labels: true,
            hop_label_px: 11,
            color_path: "#FF0000".into(),
            color_transport: "#00FF00".into(),
            color_click: "#FFFFFF".into(),
            color_text: "#FFFFFF".into(),
            collision_fill: false,
            nsew_labels: false,
            client_trail: false,
            color_collision: "#0080FF".into(),
            color_client: "#00D4FF".into(),
            color_client_run_alt: "#FFFF00".into(),
            component_flood: false,
            show_special_areas: false,
            camera_follow: false,
            pause_script_on_manual_walk_abort: true,
        }
    }
}

impl NavSettings {
    pub fn walk_globals(&self) -> frontend_core::WalkGlobals {
        frontend_core::WalkGlobals::new(
            self.allow_teleports,
            self.allow_wilderness,
            self.allow_bank_fetch,
            self.allow_danger_zones,
            self.allow_prereq_dialogue,
            self.allow_quest_start,
        )
        .with_survivable_routing(self.survivable_routing)
    }

    pub fn danger_level(&self) -> frontend_core::DangerLevel {
        self.walk_globals().danger_level()
    }

    pub fn set_danger_level(&mut self, level: frontend_core::DangerLevel) {
        let globals = self.walk_globals().with_danger_level(level);
        self.allow_danger_zones = globals.allow_danger_zones();
        self.survivable_routing = globals.survivable_routing();
    }

    pub fn refresh_walk_globals(
        &mut self,
        preferences: &frontend_core::UiPreferences,
    ) -> std::io::Result<()> {
        let view = frontend_core::WalkGlobalsView::read(preferences);
        let globals = view.globals();
        self.allow_teleports = globals.allow_teleports();
        self.allow_wilderness = globals.allow_wilderness();
        self.allow_bank_fetch = globals.allow_bank_fetch();
        self.allow_prereq_dialogue = globals.allow_prereq_dialogue();
        self.allow_quest_start = globals.allow_quest_start();
        self.allow_danger_zones = globals.allow_danger_zones();
        self.survivable_routing = globals.survivable_routing();
        self.script_scope_notice_ack = view.script_scope_notice_ack();
        Ok(())
    }
}
/// Live harness overlay: when `live_force_layers`, force the paint-layer
/// toggles on for this session without writing prefs. Teleports and
/// colours still come from `saved`. Prefer a full [`NavSettings`] overlay
/// from the scenario bag (`Session::nav_overlay`) over this bool.
pub fn effective(saved: &NavSettings, live_force_layers: bool) -> NavSettings {
    let mut e = saved.clone();
    if live_force_layers {
        e.show_nav_path = true;
        e.collision_fill = true;
        e.client_trail = true;
        e.hop_labels = true;
        e.camera_follow = true;
    }
    e
}

/// Apply a session-only headed live paint choice without changing routing.
pub fn apply_paint_override(saved: &NavSettings, choice: Option<bool>) -> NavSettings {
    let Some(enabled) = choice else {
        return saved.clone();
    };
    if enabled {
        return effective(saved, true);
    }
    let mut out = saved.clone();
    out.show_nav_path = false;
    out.hop_labels = false;
    out.collision_fill = false;
    out.nsew_labels = false;
    out.client_trail = false;
    out.component_flood = false;
    out.camera_follow = false;
    out
}

/// Map a scenario's session-only nav bag onto panel settings. Colours stay
/// the rs2b0t Path-paint defaults (the scenario does not author HTML).
pub fn from_scenario(n: &frontend_core::live::ScenarioNav, saved: &NavSettings) -> NavSettings {
    NavSettings {
        allow_teleports: n.allow_teleports(),
        allow_wilderness: n.allow_wilderness(),
        allow_bank_fetch: false,
        show_nav_path: n.show_nav_path(),
        hop_labels: n.hop_labels(),
        hop_label_px: n.hop_label_px(),
        collision_fill: n.collision_fill(),
        nsew_labels: n.nsew_labels(),
        client_trail: n.client_trail(),
        component_flood: n.component_flood(),
        camera_follow: n.camera_follow(),
        pause_script_on_manual_walk_abort: saved.pause_script_on_manual_walk_abort,
        ..NavSettings::default()
    }
}

/// `#RGB` / `#RRGGBB` (leading `#` optional) to RGB bytes; any other
/// input falls back to `fallback`.
pub fn parse_html_color(raw: &str, fallback: [u8; 3]) -> [u8; 3] {
    let hex = raw.trim().trim_start_matches('#');
    let nibble = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    };
    let bytes = hex.as_bytes();
    match bytes.len() {
        3 => {
            let mut out = [0u8; 3];
            for (i, b) in bytes.iter().enumerate() {
                match nibble(*b) {
                    Some(d) => out[i] = d * 17, // doubled digit: 0xF -> 0xFF
                    None => return fallback,
                }
            }
            out
        }
        6 => {
            let mut out = [0u8; 3];
            for (i, pair) in bytes.chunks(2).enumerate() {
                match (nibble(pair[0]), nibble(pair[1])) {
                    (Some(hi), Some(lo)) => out[i] = hi * 16 + lo,
                    _ => return fallback,
                }
            }
            out
        }
        _ => fallback,
    }
}
