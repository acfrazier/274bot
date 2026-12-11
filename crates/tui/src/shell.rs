//! Shell drawing: the two header rows (title and counts; the tab bar and
//! the selected bot), the Fleet, View and Inspector panes (the simple
//! layout has no View pane), the log drawer, the footer that always names
//! the keyboard scope, then the open overlay.
//! Every draw records the hit regions the router reads, so a resize never
//! leaves a stale click target.

use std::fmt::Write as _;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::Frame;

use frontend_core::views::script_status_label;
use frontend_core::{state_label, Phase};

use crate::app::TuiApp;
use crate::commands::Command;
use crate::layout::{shell_rects, Pane, Screen, ShellRects, SizeClass};
use crate::settings::SettingsPane;
use crate::text::put;

#[cfg(test)]
mod frame_budget_tests;
mod header;
#[cfg(test)]
mod interact_tests;
#[cfg(test)]
mod layout_tests;
mod panes;
#[cfg(test)]
mod scene_tests;
#[cfg(test)]
mod tests;
mod view;

const BOT_BUTTONS: [Command; 9] = [
    Command::Login,
    Command::Logout,
    Command::Remove,
    Command::Settings,
    Command::Loadouts,
    Command::ManualWalk,
    Command::DismissNotice,
    Command::SkipTutorial,
    Command::PaneMenu,
];
/// The Fleet action bar, in priority order: the last (`[More .]`) is always
/// kept; what does not fit ahead of it is left to its menu and the keybar.
const FLEET_BUTTONS: [Command; 7] = [
    Command::NewProfile,
    Command::Fleet(frontend_core::FleetAction::Login),
    Command::Fleet(frontend_core::FleetAction::Logout),
    Command::Fleet(frontend_core::FleetAction::Start),
    Command::Fleet(frontend_core::FleetAction::Stop),
    Command::PickWorld,
    Command::PaneMenu,
];
/// The Config tab: the popups, the layout and the colours.
const CONFIG_BUTTONS: [Command; 6] = [
    Command::Settings,
    Command::Loadouts,
    Command::Servers,
    Command::ToggleSimpleMode,
    Command::CycleTheme,
    Command::PaneMenu,
];
const MAP_BUTTONS: [Command; 6] = [
    Command::MapWalk,
    Command::MapTeleport,
    Command::MapGroup,
    Command::MapSearch,
    Command::MapWilderness,
    Command::PaneMenu,
];

fn dim() -> Style {
    Style::default().add_modifier(Modifier::DIM)
}

/// Most rows the host-capacity banner takes.
const BANNER_MAX_ROWS: u16 = 3;

/// Greedy word wrap: the next row of `rest` within `width` columns and
/// what follows it. Borrows, so the banner draws without allocating.
fn wrap_row(rest: &str, width: usize) -> (&str, &str) {
    let rest = rest.trim_start_matches(' ');
    match rest.char_indices().nth(width) {
        None => (rest, ""),
        Some((cut, ' ')) => (&rest[..cut], &rest[cut + 1..]),
        Some((cut, _)) => match rest[..cut].rfind(' ') {
            Some(space) if space > 0 => (&rest[..space], &rest[space + 1..]),
            _ => (&rest[..cut], &rest[cut..]),
        },
    }
}

/// Rows `text` wraps to in `width` columns.
fn wrapped_rows(text: &str, width: u16) -> u16 {
    let mut rows = 0;
    let mut rest = text;
    while width > 0 && !rest.trim_start_matches(' ').is_empty() {
        rest = wrap_row(rest, usize::from(width)).1;
        rows += 1;
    }
    rows
}

/// Emphasise the border of the pane that has keyboard focus and write a
/// plain `[keys]` label into it (focus is never shown by colour alone).
fn mark_focus(buf: &mut Buffer, area: Rect) {
    if area.width < 2 || area.height < 2 {
        return;
    }
    let style = Style::default()
        .fg(Color::Yellow)
        .add_modifier(Modifier::BOLD);
    let right = area.x + area.width - 1;
    let bottom = area.y + area.height - 1;
    for x in area.x..=right {
        buf[(x, area.y)].set_style(style);
        buf[(x, bottom)].set_style(style);
    }
    for y in area.y..=bottom {
        buf[(area.x, y)].set_style(style);
        buf[(right, y)].set_style(style);
    }
    let label = "[keys]";
    if area.width > label.len() as u16 + 4 {
        buf.set_string(right - label.len() as u16, area.y, label, style);
    }
}

impl TuiApp {
    /// Render the whole shell for the frame's size.
    pub fn draw(&mut self, frame: &mut Frame<'_>) {
        let full = frame.area();
        self.radar.scope = Rect::default();
        self.minimap_radar.scope = Rect::default();
        self.scene.area = Rect::default();
        let banner_h = self.capacity_banner_height(full.width, full.height);
        let area = Rect::new(
            full.x,
            full.y + banner_h,
            full.width,
            full.height - banner_h,
        );
        if banner_h > 0 {
            self.draw_capacity_banner(
                frame.buffer_mut(),
                Rect::new(full.x, full.y, full.width, banner_h),
            );
        }
        let class = SizeClass::of(area);
        if self.key_focus == Pane::Drawer
            && (class == SizeClass::Compact || self.screen == Screen::Logs)
        {
            self.focus_main();
        }
        let rects = self.settled_rects(area, class);
        self.prepare_regions(area, class, rects);
        self.draw_header(frame.buffer_mut(), rects.header, class);
        self.draw_panes(frame, rects, class);
        if self.settings_state.open {
            self.draw_settings_pane(frame, area);
        }
        self.draw_modal(frame);
    }

    /// The rectangles for `area`, with the keyboard moved onto a pane that
    /// is on screen (laid out again once when it had to move).
    fn settled_rects(&mut self, area: Rect, class: SizeClass) -> ShellRects {
        let rects = shell_rects(area, class, &self.layout_spec(class));
        if !self.settle_focus(&rects) {
            return rects;
        }
        shell_rects(area, class, &self.layout_spec(class))
    }

    fn capacity_banner_height(&self, width: u16, height: u16) -> u16 {
        self.capacity
            .as_deref()
            .map_or(0, |line| wrapped_rows(line, width))
            .min(BANNER_MAX_ROWS)
            .min(height / 4)
    }

    fn prepare_regions(&mut self, area: Rect, class: SizeClass, rects: ShellRects) {
        self.regions.begin(area, class, rects);
        self.chat_area = Rect::default();
        self.script_area = Rect::default();
        let focused = self.focused.and_then(|i| self.names.get(i));
        self.log.refresh(focused.map(String::as_str));
        if self.screen == Screen::Logs && self.key_focus == Pane::Detail {
            self.log.mark_seen();
        }
    }

    fn draw_panes(&mut self, frame: &mut Frame<'_>, rects: ShellRects, class: SizeClass) {
        if !rects.fleet.is_empty() {
            self.draw_fleet(frame.buffer_mut(), rects.fleet);
        }
        if !rects.view.is_empty() {
            self.draw_view(frame, rects.view);
        }
        if !rects.detail.is_empty() {
            self.draw_detail(frame, rects.detail);
        }
        if !rects.minimap.is_empty() {
            self.draw_minimap(frame, rects.minimap);
        }
        self.draw_drawer(frame.buffer_mut(), rects.drawer, class);
        self.draw_keybar(frame.buffer_mut(), rects.footer);
    }

    fn draw_settings_pane(&mut self, frame: &mut Frame<'_>, area: Rect) {
        let mut pane = SettingsPane::new(
            &self.settings,
            &mut self.nav,
            &mut self.map_bake,
            &mut self.settings_state,
        )
        .pause_script_on_manual_walk_abort(&mut self.pause_script_on_manual_walk_abort)
        .pvp_start_fights(&mut self.pvp_start_fights)
        .friendly_targets(&mut self.friendly_targets, &mut self.friendly_edit_buf)
        .luau_setting(&mut self.luau_setting)
        .viewport_residency(&mut self.viewport_residency)
        .script_scope_notice_ack(&mut self.script_scope_notice_ack)
        .quester_paths(&mut self.quester_paths);
        pane.title = &self.settings_title;
        pane.notice = self.settings_save.notice();
        pane.memory = self.settings_memory;
        pane.feedback = &self.setting_feedback;
        pane.preferences_refused = self.preferences_refused.as_deref();
        pane.quester_paths_notice = self
            .quester_paths_controller
            .notice_text()
            .and_then(|notice| notice.lines().next());
        pane.quester_paths_notice_error = self.quester_paths_controller.notice_is_error();
        pane.quester_paths_reloading = self.quester_paths_controller.is_running();
        let settings_area = if self.regions.message.is_empty() {
            area
        } else {
            Rect {
                height: self.regions.message.y.saturating_sub(area.y),
                ..area
            }
        };
        frame.render_widget(pane, settings_area);
    }

    fn draw_capacity_banner(&self, buf: &mut Buffer, area: Rect) {
        let Some(mut rest) = self.capacity.as_deref() else {
            return;
        };
        let style = Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD);
        let right = area.x + area.width;
        for y in area.y..area.y + area.height {
            let (row, next) = wrap_row(rest, usize::from(area.width));
            let mut x = area.x;
            put(buf, &mut x, y, right, row, style);
            rest = next;
        }
    }

    /// `BOT <name> | world | phase | script …`, the line above the detail
    /// (compact: `BOT <name> @world <status>`), appended to `out`.
    pub(crate) fn write_bot_line(&self, out: &mut String, compact: bool) {
        let Some(index) = self.focused.filter(|&i| i < self.names.len()) else {
            out.push_str("BOT none: select one in the Fleet (F2, Enter)");
            return;
        };
        let name = &self.names[index];
        let row = self
            .fleet_model
            .index_of_name(name)
            .map(|index| &self.fleet_model.rows()[index]);
        let _ = write!(out, "BOT {name} ");
        let world_sep = if compact { "@" } else { "│ " };
        match row.and_then(|row| row.world()) {
            Some(world) => {
                let _ = write!(out, "{world_sep}w{world}");
            }
            None => {
                let _ = write!(out, "{world_sep}local");
            }
        }
        if compact {
            let _ = write!(out, " {}", state_label(row));
        } else {
            let _ = write!(
                out,
                " │ {} │ script {}",
                row.map_or(Phase::Offline, |row| row.phase()).label(),
                script_status_label(
                    self.script_state,
                    self.focused_detail()
                        .and_then(|detail| detail.native_status())
                )
            );
        }
        if self.chat_data.is_modal_open() {
            out.push_str(if compact {
                " DIALOGUE"
            } else {
                " │ DIALOGUE open (Chat F6)"
            });
        }
    }

    /// Map buttons over the map info rows (the second, explicit step after
    /// a click or Enter selects a tile).
    pub(crate) fn draw_map_buttons(&mut self, buf: &mut Buffer, area: Rect) {
        self.draw_buttons(buf, area, &MAP_BUTTONS);
    }
}
