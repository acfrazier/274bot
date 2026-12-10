/// Panel focus policy: which bot the panel is locked onto and whether the
/// game renderer / capture should run for it.
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Focus {
    pub focused: Option<String>,
    /// "game renderer" checkbox.
    pub renderer: bool,
    pub game_pane_open: bool,
    /// This focused bot's capture checkbox.
    pub capture: bool,
    /// When false, wall members also draw (wall policy below).
    pub only_render_selected: bool,
    /// Sidecar-50 pref: wall/grid members render at 50 fps instead of the
    /// 1 fps watch cadence.
    pub sidecar_50: bool,
    /// Ephemeral live overlay: every drawing slot at 50 fps, focused
    /// included. Not sidecar-50. Not persisted.
    pub live_full_rate: bool,
    /// Game-pane (focused) slot at 50 fps. Does not follow that client
    /// onto the rail — rail cadence is [`Focus::sidecar_50`] only.
    pub focused_50: bool,
    /// Whether the wall draw policy is active.
    pub wall_open: bool,
    /// Wall members eligible to draw when `only_render_selected` is off.
    pub wall: Vec<String>,
    /// Per-slot renderer overrides; absent names fall back to `renderer`.
    pub renderer_by: HashMap<String, bool>,
    residency: frontend_core::ViewportResidency,
}

impl Default for Focus {
    fn default() -> Self {
        Self::with_residency(frontend_core::ViewportResidency::ActiveOnly)
    }
}

impl Focus {
    /// Focus state initialized with `residency` and standard panel defaults.
    pub fn with_residency(residency: frontend_core::ViewportResidency) -> Self {
        Self {
            focused: None,
            renderer: true,
            game_pane_open: true,
            capture: true,
            only_render_selected: true,
            sidecar_50: false,
            live_full_rate: false,
            focused_50: true,
            wall_open: false,
            wall: Vec::new(),
            renderer_by: HashMap::new(),
            residency,
        }
    }

    /// Active 3D world and render-head residency policy.
    pub const fn residency(&self) -> frontend_core::ViewportResidency {
        self.residency
    }

    /// Apply a durable [`frontend_core::ViewportResidency`]; returns whether it changed.
    pub fn set_residency(&mut self, residency: frontend_core::ViewportResidency) -> bool {
        std::mem::replace(&mut self.residency, residency) != residency
    }
}

/// Whether this slot has the renderer enabled: per-slot override if present,
/// else the focused bot's `renderer` checkbox.
///
/// The focused slot ignores a per-slot Off: that bit is the **rail**
/// (stress50 members must not grow heads while unfocused). The Game pane's
/// one seat follows focus so a −1 on s00 can still show a working member.
pub fn renderer_for(f: &Focus, name: &str) -> bool {
    if f.focused.as_deref() == Some(name) {
        return f.renderer;
    }
    f.renderer_by.get(name).copied().unwrap_or(f.renderer)
}

/// The game renderer draws only when a bot is focused, its pane is open,
/// and the renderer is enabled.
pub fn should_draw(f: &Focus) -> bool {
    match f.focused.as_deref() {
        Some(name) => draw_for_slot(f, name),
        None => false,
    }
}

/// Whether this specific slot draws: governed by [`Focus::residency`], the
/// game pane, the renderer checkbox, focus, and (in `Pinned`) wall membership.
pub fn draw_for_slot(f: &Focus, name: &str) -> bool {
    use frontend_core::ViewportResidency;
    match f.residency {
        ViewportResidency::Headless => false,
        ViewportResidency::ActiveOnly => {
            f.game_pane_open && f.renderer && f.focused.as_deref() == Some(name)
        }
        ViewportResidency::Pinned => {
            if !f.game_pane_open || !renderer_for(f, name) {
                return false;
            }
            f.focused.as_deref() == Some(name)
                || (!f.only_render_selected && f.wall_open && f.wall.iter().any(|n| n == name))
        }
    }
}

/// Whether this slot keeps its 3D `World` hydrated (`Client::set_render_world_wanted`).
pub fn world_wanted_for_slot(f: &Focus, name: &str) -> bool {
    use frontend_core::ViewportResidency;
    match f.residency {
        ViewportResidency::Headless => false,
        ViewportResidency::ActiveOnly => {
            f.game_pane_open && f.renderer && f.focused.as_deref() == Some(name)
        }
        ViewportResidency::Pinned => {
            if !renderer_for(f, name) {
                return false;
            }
            f.focused.as_deref() == Some(name)
                || (!f.only_render_selected && f.wall_open && f.wall.iter().any(|n| n == name))
                || f.renderer_by.get(name) == Some(&true)
        }
    }
}

/// Whether this slot owns the renderer's focused reservation priority.
///
/// Cadence is deliberately irrelevant: a sidecar or live full-rate request
/// must not make another drawing slot the focused head.
pub fn render_focused_for(f: &Focus, name: &str) -> bool {
    draw_for_slot(f, name) && f.focused.as_deref() == Some(name)
}

/// Whether this slot runs at the 50 fps frame cadence instead of the
/// 1 fps watch cadence. Capture does **not** raise fps. Focused 50 fps
/// is the Game pane only; sidecar-50 is every drawing rail/grid member.
pub fn full_rate_for(f: &Focus, name: &str) -> bool {
    if !draw_for_slot(f, name) {
        return false;
    }
    if f.live_full_rate {
        return true;
    }
    if f.focused.as_deref() == Some(name) {
        return f.focused_50;
    }
    f.sidecar_50
}

/// Capture (the focused bot's capture checkbox) additionally requires draw.
pub fn should_capture(f: &Focus) -> bool {
    should_draw(f) && f.capture
}

/// Opt-in benchmark draw policy from the requested [`frontend_core::bench::RenderPolicy`].
/// New low-end modes force Game pane, wall membership, cadence knobs and per-slot
/// renderer bits so adverse persisted prefs cannot change the requested cell.
/// Legacy fixed-one / rotating-all paths keep their historical field writes.
#[cfg(feature = "memory-profile")]
pub fn memory_draw_policy(
    f: &mut Focus,
    names: &[String],
    policy: frontend_core::bench::RenderPolicy,
) {
    use frontend_core::bench::RenderPolicy;
    f.renderer = true;
    f.residency = match policy {
        RenderPolicy::RotatingAll
        | RenderPolicy::FocusedPlusBackground
        | RenderPolicy::Stress50Full => frontend_core::ViewportResidency::Pinned,
        RenderPolicy::FixedOne | RenderPolicy::FocusedOne | RenderPolicy::Stress50 => {
            frontend_core::ViewportResidency::ActiveOnly
        }
    };
    match policy {
        RenderPolicy::RotatingAll => {
            f.only_render_selected = false;
            render_members(f, names, true);
        }
        RenderPolicy::FixedOne => {
            f.game_pane_open = true;
            f.only_render_selected = true;
            render_members(f, names, false);
        }
        RenderPolicy::FocusedOne => {
            force_wall_mode(
                f,
                names,
                ForcedMode {
                    only_render_selected: true,
                    focused_50: true,
                    live_full_rate: false,
                },
            );
            render_members(f, names, false);
        }
        RenderPolicy::FocusedPlusBackground => {
            force_wall_mode(
                f,
                names,
                ForcedMode {
                    only_render_selected: false,
                    focused_50: true,
                    live_full_rate: false,
                },
            );
            render_members(f, names, true);
        }
        RenderPolicy::Stress50 => {
            force_wall_mode(
                f,
                names,
                ForcedMode {
                    only_render_selected: true,
                    focused_50: true,
                    live_full_rate: false,
                },
            );
            for (index, name) in names.iter().enumerate() {
                f.renderer_by.insert(name.clone(), index == 0);
            }
        }
        RenderPolicy::Stress50Full => {
            force_wall_mode(
                f,
                names,
                ForcedMode {
                    only_render_selected: false,
                    focused_50: false,
                    live_full_rate: true,
                },
            );
            render_members(f, names, true);
        }
    }
}

/// The wall and cadence knobs a low-end memory-profile mode forces on.
#[cfg(feature = "memory-profile")]
struct ForcedMode {
    /// The wall's "only render selected" flag.
    only_render_selected: bool,
    /// The Game pane (focused) slot at 50 fps.
    focused_50: bool,
    /// Every drawing slot at 50 fps (the ephemeral live overlay).
    live_full_rate: bool,
}

/// Force the Game pane open, the wall policy on for every named member and
/// the cadence knobs of `mode` (`sidecar_50` is always cleared).
#[cfg(feature = "memory-profile")]
fn force_wall_mode(f: &mut Focus, names: &[String], mode: ForcedMode) {
    f.game_pane_open = true;
    f.only_render_selected = mode.only_render_selected;
    f.focused_50 = mode.focused_50;
    f.sidecar_50 = false;
    f.live_full_rate = mode.live_full_rate;
    f.wall_open = true;
    f.wall = names.to_vec();
}

/// Set every named member's per-slot renderer override to `on`.
#[cfg(feature = "memory-profile")]
fn render_members(f: &mut Focus, names: &[String], on: bool) {
    for name in names {
        f.renderer_by.insert(name.clone(), on);
    }
}

#[cfg(test)]
#[path = "focus_tests.rs"]
mod tests;
