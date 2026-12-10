//! The View pane (centre), the Large minimap and the Config tab.

use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::{Block, Borders, Paragraph, Widget, Wrap};
use ratatui::Frame;

use crate::app::{Control, TuiApp};
use crate::layout::Pane;
use crate::text::put;
use crate::theme::Depth;
use crate::vector::radar::{view_centre, RadarView};
use crate::vector::ramp::Ramp;
use crate::vector::scene::models::ModelFeed;
use crate::vector::scene::{Pointer, SceneView};

use crate::app::{draw_map_inactive, map_info_lines, render_info};

use super::{dim, mark_focus, CONFIG_BUTTONS, MAP_BUTTONS};

impl TuiApp {
    /// The View pane: the walk map while the Map tab is shown and the mode
    /// is Map; the live 3D viewport in mode 3D; otherwise a quiet
    /// placeholder that projects nothing.
    pub(super) fn draw_view(&mut self, frame: &mut Frame<'_>, area: Rect) {
        if self.map_split() {
            self.draw_map_view(frame, area);
        } else if self.view_hosts_map() {
            self.draw_map(frame, area);
        } else if self.view_shows_scene() {
            self.draw_scene_view(frame, area);
        } else {
            self.draw_view_placeholder(frame, area);
        }
        if self.key_focus == Pane::View {
            mark_focus(frame.buffer_mut(), area);
        }
    }

    /// The 3D viewport: the scene while the bot's scene is ready, else one
    /// line saying what it waits for. A pane that waits still asks the core
    /// for the scene.
    fn draw_scene_view(&mut self, frame: &mut Frame<'_>, area: Rect) {
        let inner = crate::text::bordered(frame.buffer_mut(), area, " VIEW · 3D ");
        if let Some(waiting) = self.scene_waiting(inner) {
            Paragraph::new(Line::styled(waiting, dim()))
                .wrap(Wrap { trim: true })
                .render(inner, frame.buffer_mut());
            return;
        }
        self.refresh_hover();
        let line = self.hover_line();
        let pointer = Pointer {
            hover: self.hover(),
            selected: self.selected(),
            line: &line,
            control: Some(self.control() == Control::Control),
        };
        let source = self.wire_source();
        let view = SceneView {
            world: self.world.as_deref(),
            route: self.route.as_deref(),
            ramp: Ramp::for_theme(self.look.theme, Depth::detect()),
            models: source.as_deref().map(|source| ModelFeed {
                cache: &mut self.wires,
                source,
            }),
            pointer,
        };
        self.scene.paint(frame.buffer_mut(), inner, view);
    }

    fn draw_view_placeholder(&self, frame: &mut Frame<'_>, area: Rect) {
        let block = Block::default()
            .borders(Borders::ALL)
            .title(format!(" VIEW · {} ", self.arrange.view_mode.label()));
        let inner = block.inner(area);
        block.render(area, frame.buffer_mut());
        let selected = match self.focused_name() {
            Some(name) => format!("BOT {name}"),
            None => "no BOT selected: F2, then Enter on a row".to_owned(),
        };
        let lines = vec![
            Line::from(selected),
            Line::from("Nothing is drawn here and nothing is requested of the bots."),
            Line::styled(
                "v switches the View mode (3D, Map, Off); F6 opens the map.",
                dim(),
            ),
        ];
        Paragraph::new(lines)
            .wrap(Wrap { trim: true })
            .render(inner, frame.buffer_mut());
    }

    /// The Large minimap: the radar centred on the selected bot, above the
    /// Inspector tab (`M` hides it).
    pub(super) fn draw_minimap(&mut self, frame: &mut Frame<'_>, area: Rect) {
        let scope = crate::text::bordered(frame.buffer_mut(), area, " MINIMAP · M hides ");
        let Some(world) = self.world.clone() else {
            if scope.is_empty() {
                return;
            }
            let mut x = scope.x;
            put(
                frame.buffer_mut(),
                &mut x,
                scope.y,
                scope.right(),
                "collision unavailable (nav pack not loaded)",
                Style::default(),
            );
            return;
        };
        let mut centre = view_centre(self.here, (0, 0));
        centre.level = self
            .here
            .map_or(i32::from(self.map.plane), |here| here.level);
        self.minimap_radar.paint(
            frame.buffer_mut(),
            scope,
            &world,
            RadarView {
                here: self.here,
                route: self.route.as_deref(),
                centre,
                selection: None,
                zoom: self.map.zoom,
            },
        );
    }

    /// The Map tab beside the View pane: the buttons and the selection,
    /// search and legend rows (the map itself is in the View pane).
    pub(super) fn draw_map_controls(&mut self, frame: &mut Frame<'_>, area: Rect) {
        if !self.map_active {
            draw_map_inactive(frame, area);
            return;
        }
        self.refresh_walk_permissions();
        self.sync_walk_label();
        let block = Block::default().borders(Borders::ALL).title(" MAP ");
        let inner = block.inner(area);
        block.render(area, frame.buffer_mut());
        let rows = self.bar_height(inner.width, &MAP_BUTTONS).min(inner.height);
        self.draw_buttons(
            frame.buffer_mut(),
            Rect::new(inner.x, inner.y, inner.width, rows),
            &MAP_BUTTONS,
        );
        let rest = Rect::new(inner.x, inner.y + rows, inner.width, inner.height - rows);
        render_info(frame, rest, map_info_lines(self));
    }

    /// The Config tab: the popups, the layout choice and the colours.
    pub(super) fn draw_config(&mut self, frame: &mut Frame<'_>, area: Rect) -> Rect {
        let block = Block::default().borders(Borders::ALL).title(" CONFIG ");
        let inner = block.inner(area);
        block.render(area, frame.buffer_mut());
        let rows = self
            .bar_height(inner.width, &CONFIG_BUTTONS)
            .min(inner.height);
        self.draw_buttons(
            frame.buffer_mut(),
            Rect::new(inner.x, inner.y, inner.width, rows),
            &CONFIG_BUTTONS,
        );
        let rest = Rect::new(inner.x, inner.y + rows, inner.width, inner.height - rows);
        let layout = if self.look.simple_mode {
            "Layout: simple (L): Fleet and the tab, no View pane, no minimap"
        } else {
            "Layout: full (L): Fleet, View and Inspector"
        };
        let lines = vec![
            Line::from(layout),
            Line::from(format!("Theme: {} (c)", self.look.theme.as_str())),
            Line::from(format!(
                "Viewport residency: {} (o settings)",
                self.viewport_residency.label()
            )),
            Line::styled("o settings · l loadouts · S servers", dim()),
        ];
        Paragraph::new(lines)
            .wrap(Wrap { trim: true })
            .render(rest, frame.buffer_mut());
        area
    }
}
