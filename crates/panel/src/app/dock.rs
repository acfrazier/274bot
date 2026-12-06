//! Dock-space layout, OS-window fitting and the dock host window.

use super::*;

/// Dock layouts for [`dock_host`]: single-bot `[game | panel]` or the
/// MultiBox `[game | panel | rail]` strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DockLayout {
    Single,
    Rail,
}

pub(super) struct AppliedDockLayout {
    pub(super) layout: DockLayout,
    pub(super) size: [f32; 2],
    pub(super) scale: f32,
    pub(super) context: ContextId,
}

/// Dockspace: no splitter, no extra splits; the tab bar hides on a single-window leaf.
/// `NO_UNDOCKING` stays off, which would lock the panel against config tabs.
pub(super) fn dock_flags() -> DockNodeFlags {
    DockNodeFlags::AUTO_HIDE_TAB_BAR | DockNodeFlags::NO_RESIZE | DockNodeFlags::NO_DOCKING_SPLIT
}

fn panel_class_flags() -> WindowClassDockNodeFlags {
    WindowClassDockNodeFlags::NO_RESIZE | WindowClassDockNodeFlags::NO_DOCKING_SPLIT
}

/// Game leaves: locked in the split, tab bar hidden while they host one window. Scripts may dock
/// onto Game but do not spawn there. The rail keeps a visible tab for its close X.
pub(super) fn game_window_class() -> WindowClass {
    WindowClass::new(Id::from(1u32))
        .dock_node_flags_override_set(
            panel_class_flags()
                | WindowClassDockNodeFlags::AUTO_HIDE_TAB_BAR
                | WindowClassDockNodeFlags::NO_UNDOCKING,
        )
        .docking_always_tab_bar(false)
}

/// MultiBox sidecar: locked like Game, but the tab bar stays up so the `.opened` X is visible.
/// Closing it turns MultiBox off; [`ensure_window_fits`] then shrinks the OS window.
pub(super) fn rail_window_class() -> WindowClass {
    WindowClass::new(Id::from(3u32))
        .dock_node_flags_override_set(panel_class_flags() | WindowClassDockNodeFlags::NO_UNDOCKING)
        .docking_always_tab_bar(true)
}

/// Panel: fixed width, no splits, visible tab bar so General/Nav config can spawn as sibling tabs.
pub(super) fn panel_window_class() -> WindowClass {
    WindowClass::new(Id::from(2u32))
        .dock_node_flags_override_set(panel_class_flags())
        .docking_always_tab_bar(true)
        .docking_allow_unclassed(true)
}

pub(super) struct DockWindowKeys {
    pub(super) game: WindowKey,
    pub(super) panel: WindowKey,
    pub(super) rail: WindowKey,
    pub(super) profiles: WindowKey,
    pub(super) general: WindowKey,
    pub(super) nav: WindowKey,
    pub(super) script: WindowKey,
    pub(super) log: WindowKey,
    pub(super) debug: WindowKey,
}

/// Builds every dock window key once; the `key`/`tab` helpers stay at one
/// nesting level inside this function (kiss: closures nested in the
/// `LazyLock` closure would be depth 2).
fn build_dock_window_keys() -> DockWindowKeys {
    let key = |id, title| WindowKey::new(id, title).expect("valid panel window key");
    let tab = |window: PanelWindow| key(window.title(), window.title());
    DockWindowKeys {
        game: key("Game", "Game"),
        panel: key(PANEL_WINDOW, PANEL_WINDOW),
        rail: key(RAIL_WINDOW, RAIL_WINDOW),
        profiles: tab(PanelWindow::Profiles),
        general: tab(PanelWindow::GeneralConfig),
        nav: tab(PanelWindow::NavConfig),
        script: tab(PanelWindow::ScriptPrefs),
        log: tab(PanelWindow::Log),
        debug: tab(PanelWindow::Debug),
    }
}

pub(super) fn dock_window_keys() -> &'static DockWindowKeys {
    static KEYS: LazyLock<DockWindowKeys> = LazyLock::new(build_dock_window_keys);
    &KEYS
}

fn panel_dock_tree(layout: DockLayout, width: f32, scale: f32) -> ImGuiDockLayout {
    let keys = dock_window_keys();
    let panel = ImGuiDockLayout::tabs([
        &keys.panel,
        &keys.profiles,
        &keys.general,
        &keys.nav,
        &keys.script,
        &keys.log,
        &keys.debug,
    ]);
    let game = ImGuiDockLayout::tabs([&keys.game]);
    let rail = layout == DockLayout::Rail;
    let main_width = if rail { width - RAIL_W * scale } else { width };
    let main = ImGuiDockLayout::split(
        DockSplit::Right,
        panel_split_ratio(main_width, scale),
        panel,
        game,
    );
    if rail {
        ImGuiDockLayout::split(
            DockSplit::Right,
            rail_split_ratio(width, scale),
            ImGuiDockLayout::tabs([&keys.rail]),
            main,
        )
    } else {
        main
    }
}

/// The OS window as the panel frame drives it. `winit::Window` in
/// production; tests stand in a recording frame for the rail fit.
pub(super) trait OsWindow {
    fn set_title(&self, title: &str);
    fn request_redraw(&self);
    /// Fit the OS frame to a logical inner-size need, clamped into the monitor work area.
    fn fit_to_work_area(&self, need_logical: (f64, f64));
}

impl OsWindow for winit::window::Window {
    fn set_title(&self, title: &str) {
        winit::window::Window::set_title(self, title);
    }
    fn request_redraw(&self) {
        winit::window::Window::request_redraw(self);
    }
    fn fit_to_work_area(&self, need_logical: (f64, f64)) {
        window::fit_window_to_work_area(self, need_logical);
    }
}

/// Grow the OS window when the rail would cover the native blit; shrink it back when the strip
/// leaves (MultiBox off, Grid, or the rail tab X). Falling edge of [`DockLayout::Rail`].
///
/// `current_physical` is ImGui `display_size` in framebuffer pixels (DPI applies to layout).
/// Do not call `Window::inner_size()` here: it is a per-frame X11 `GetGeometry` round trip that
/// panics with BadDrawable once the drawable is gone. The need is clamped into the work area, so
/// a small screen repositions the window instead of pushing it off the right edge.
pub(super) fn ensure_window_fits(
    state: &mut PanelState,
    rail_open: bool,
    current_physical: [f32; 2],
    scale: f32,
) {
    let Some(window) = state.os_window.as_ref() else {
        return;
    };
    let current = (current_physical[0] / scale, current_physical[1] / scale);
    let rail_was_open = state
        .dock_layout
        .as_ref()
        .is_some_and(|applied| applied.layout == DockLayout::Rail);
    let need = next_os_window_size(
        current,
        RailOpenState {
            rail_was_open,
            rail_open,
        },
    );
    if take_fit_need(&mut state.last_fit_need, need, current) {
        window.fit_to_work_area((f64::from(need.0), f64::from(need.1)));
    }
}

/// Whether [`ensure_window_fits`] fits for `need` this frame. A window that meets the need clears
/// `last`. Otherwise the fit runs only when the need changed: a work-area clamp, or a platform
/// that applies the size without a `Resized` (Wayland), would snap a dragged window back each frame.
fn take_fit_need(last: &mut Option<(f32, f32)>, need: (f32, f32), current: (f32, f32)) -> bool {
    let close = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() <= 1.0 && (a.1 - b.1).abs() <= 1.0;
    if close(need, current) {
        *last = None;
        return false;
    }
    if last.is_some_and(|fitted| close(fitted, need)) {
        return false;
    }
    *last = Some(need);
    true
}

/// Fullscreen dock host: game left, 330 logical px panel, optional 264 px rail. Widths scale with
/// monitor DPI and stay fixed as the OS window grows.
pub(super) fn dock_host(ui: &Ui, state: &mut PanelState) {
    let rail_open = state.session.multibox && !state.session.wall.grid;
    let scale = ui_scale(ui);
    ensure_window_fits(state, rail_open, ui.io().display_size(), scale);
    let viewport = ui.main_viewport();
    let pos = viewport.pos();
    let vs = viewport.size();
    let (need_w, _) = os_window_size(rail_open);
    // Until winit applies a grow, lay out against the need so the blit
    // is not parked under the panel/rail for a frame.
    let size = [vs[0].max(need_w * scale), vs[1].max(1.0)];
    // Zero host padding: the split ratio divides the viewport width, so the dockspace must span it.
    // Default 8px padding (16px total) starves the game leaf below the 765px blit, which then
    // clamps flush-left.
    let _host_pad = ui.push_style_var(StyleVar::WindowPadding(DOCKHOST_PADDING));
    ui.window("##274bot-dockhost")
        .flags(
            WindowFlags::NO_TITLE_BAR
                | WindowFlags::NO_RESIZE
                | WindowFlags::NO_MOVE
                | WindowFlags::NO_COLLAPSE
                | WindowFlags::NO_BRING_TO_FRONT_ON_FOCUS
                | WindowFlags::NO_NAV_FOCUS
                | WindowFlags::NO_DOCKING,
        )
        .position([pos[0], pos[1]], Condition::Always)
        .size([size[0], size[1]], Condition::Always)
        .build(|| dock_host_body(ui, state, rail_open, scale, size));
}

/// The dockspace itself: rebuild the layout only when the rail state, the
/// dock context, the scale or the host size moved; otherwise just submit it.
fn dock_host_body(ui: &Ui, state: &mut PanelState, rail_open: bool, scale: f32, size: [f32; 2]) {
    let dock_id = ui.get_id("274bot-dockspace");
    let want = if rail_open {
        DockLayout::Rail
    } else {
        DockLayout::Single
    };
    let context = ui.context_id();
    let rebuild = state.dock_layout.as_ref().is_none_or(|applied| {
        applied.layout != want
            || applied.context != context
            || applied.scale != scale
            || (applied.size[0] - size[0]).abs() > 1.0
            || (applied.size[1] - size[1]).abs() > 1.0
    });
    let dockspace = ui
        .dockspace()
        .root_id(dock_id)
        .current_window(size)
        .flags(dock_flags());
    if rebuild {
        let layout = panel_dock_tree(want, size[0], scale);
        dockspace
            .layout(&layout, DockLayoutApply::Replace)
            .build()
            .expect("apply the panel dock layout");
        state.dock_layout = Some(AppliedDockLayout {
            layout: want,
            size,
            scale,
            context,
        });
        state.panel_dock_node = None;
    } else {
        dockspace.build().expect("submit the panel dockspace");
    }
}
