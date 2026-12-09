//! `tui-play --tern --vector-demo`: the demo scenes (or the NPC wireframes)
//! as a Tern screen, drawn through the SVG beam in the theme's phosphor
//! colours. It needs no vault, login or server, so the scope can be seen in
//! Tern at once.

use std::time::{Duration, Instant};

use frontend_core::ThemePreset;
use tern_sdk::ui::{self, View};
use tern_sdk::{nodes, spans, Font, Input, Key, Node, Options, Session, SurfaceOptions};

use super::palette::Palette;
use super::style::CSS;
use super::svg_scene::{document, Marks, DOTS, PATH_BUDGET};
use crate::vector::scene::svg::SvgBeam;
use crate::vector::{DemoShow, Scene};

/// A repaint every this long: a frame is a blob over the pty.
const FRAME: Duration = Duration::from_millis(66);
const LEGEND: [(&str, &str); 5] = [
    ("space", "next"),
    ("left", "previous"),
    ("1-4", "scene"),
    ("t", "theme"),
    ("q", "quit"),
];

/// What the demo's buttons and keys do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Msg {
    Next,
    Prev,
    Scene(u8),
    Theme(ThemePreset),
    Quit,
}

/// The demo's state.
pub struct Demo {
    show: DemoShow,
    theme: ThemePreset,
    started: Instant,
    pub quit: bool,
}

impl Demo {
    pub fn new(show: DemoShow) -> Self {
        Self {
            show,
            theme: ThemePreset::default(),
            started: Instant::now(),
            quit: false,
        }
    }

    pub fn theme(&self) -> ThemePreset {
        self.theme
    }

    pub fn update(&mut self, msg: Msg) {
        match msg {
            Msg::Next => self.show.step_next(),
            Msg::Prev => self.show.step_prev(),
            Msg::Scene(number) => {
                if let Some(digit) = char::from_digit(u32::from(number), 10) {
                    self.show.apply_digit(digit);
                }
            }
            Msg::Theme(theme) => self.theme = theme,
            Msg::Quit => self.quit = true,
        }
    }

    /// The message a key stands for.
    pub fn key(&self, key: &Key) -> Option<Msg> {
        if key.is("q") || key.is("escape") || key.is("ctrl+c") {
            return Some(Msg::Quit);
        }
        match key.name.as_str() {
            "space" | "right" => Some(Msg::Next),
            "left" => Some(Msg::Prev),
            "t" => Some(Msg::Theme(self.theme.next())),
            digit if digit.len() == 1 => digit.parse().ok().map(Msg::Scene),
            _ => None,
        }
    }

    /// The scene now, as an SVG document.
    pub fn svg(&mut self) -> String {
        let mut beam = SvgBeam::new(DOTS, false, PATH_BUDGET);
        self.show
            .paint(self.started.elapsed().as_secs_f32(), &mut beam);
        let size = beam.size();
        document(
            &beam.finish(),
            size,
            &Palette::of(self.theme),
            &Marks::default(),
        )
    }

    fn label(&self) -> String {
        let mut label = String::new();
        self.show.write_label(&mut label);
        label
    }

    /// The screen around the uploaded scope `blob`.
    pub fn view(&self, blob: &str, size: (u32, u32)) -> View<Msg> {
        let image: Node<Msg> = ui::image()
            .key("scope")
            .role("scope")
            .blob(blob)
            .alt("vector demo")
            .w(f64::from(size.0))
            .h(f64::from(size.1))
            .into();
        View::new()
            .main(nodes![self.head(), image])
            .dock(vec![legend().into()])
    }

    fn head(&self) -> ui::Row<Msg> {
        let title = ui::text(spans![
            ui::span("274bot").style("title"),
            " ",
            ui::span(format!("vector demo · {}", self.label())).style("muted")
        ]);
        let themes = ThemePreset::ALL.into_iter().fold(
            ui::tabs()
                .key("theme")
                .variant("segmented")
                .active(self.theme.as_str())
                .on_select(|id| Msg::Theme(ThemePreset::parse(id).unwrap_or_default())),
            |tabs, theme| tabs.tab(theme.as_str(), theme.as_str()),
        );
        ui::row()
            .key("head")
            .justify("between")
            .align("center")
            .child(title.key("title"))
            .child(
                ui::row()
                    .key("end")
                    .gap("sm")
                    .align("center")
                    .children(self.scenes().into_iter().chain(nodes![themes, buttons()])),
            )
    }

    /// The scene tabs, while the demo shows scenes (not model wireframes).
    fn scenes(&self) -> Option<Node<Msg>> {
        let label = self.label();
        let active = Scene::ALL.into_iter().find(|scene| scene.name() == label)?;
        let tabs = Scene::ALL.into_iter().fold(
            ui::tabs()
                .key("scenes")
                .variant("segmented")
                .active(active.name())
                .on_select(|id| Msg::Scene(scene_number(id))),
            |tabs, scene| tabs.tab(scene.name(), scene.name()),
        );
        Some(tabs.into())
    }
}

/// The 1-based scene `name` is, for the digit keys' message.
fn scene_number(name: &str) -> u8 {
    let at = Scene::ALL.iter().position(|scene| scene.name() == name);
    at.map_or(1, |index| index as u8 + 1)
}

fn buttons() -> ui::Row<Msg> {
    ui::row().key("buttons").gap("sm").children(nodes![
        ui::button("Previous")
            .key("prev")
            .keys(["left"])
            .on_click(Msg::Prev),
        ui::button("Next")
            .key("next")
            .keys(["space"])
            .on_click(Msg::Next),
        ui::button("Quit")
            .key("quit")
            .variant("quiet")
            .keys(["q"])
            .on_click(Msg::Quit)
    ])
}

fn legend() -> ui::Row<Msg> {
    let keys = LEGEND.iter().map(|(key, what)| {
        ui::row()
            .key(*what)
            .gap("xs")
            .align("center")
            .children(nodes![
                ui::kbd([*key]),
                ui::text(ui::span(*what).style("muted"))
            ])
    });
    ui::row().key("legend").gap("md").children(keys)
}

/// Whether Tern answers: the session, or `None` outside Tern.
pub fn connect() -> Result<Option<Session<Msg>>, String> {
    Session::connect(Options::new().app("274bot")).map_err(|error| error.to_string())
}

/// Run the demo on `session` until it quits.
pub fn run(mut session: Session<Msg>, show: DemoShow) -> Result<(), String> {
    let err = |error: tern_sdk::Error| error.to_string();
    let mut demo = Demo::new(show);
    let surface = session
        .open(
            SurfaceOptions::screen()
                .title("274bot vector demo")
                .font(Font::Sans)
                .keep(false),
        )
        .map_err(err)?;
    session
        .stylesheet(surface, "274bot", Some(CSS))
        .map_err(err)?;
    while !demo.quit && session.is_open(surface) {
        let svg = demo.svg();
        let blob = session
            .blob(svg.into_bytes(), Some("image/svg+xml"))
            .map_err(err)?;
        session
            .render(
                surface,
                demo.view(&blob, (DOTS.0 as u32 * 2, DOTS.1 as u32 * 2)),
            )
            .map_err(err)?;
        match session.next(Some(FRAME)).map_err(err)? {
            Some(Input::Msg(msg, _)) => demo.update(msg),
            Some(Input::Key(key)) => {
                if let Some(msg) = demo.key(&key) {
                    demo.update(msg);
                }
            }
            _ => {}
        }
    }
    session.close().map_err(err)
}

#[cfg(test)]
#[path = "demo_tests.rs"]
mod tests;
