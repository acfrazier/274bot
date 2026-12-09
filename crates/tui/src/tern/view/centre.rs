//! The View pane: the SVG scope with its HUD and target chips over it, or
//! why there is none.

use tern_sdk::ui::{self, Actions, MenuEntry, MenuItem};
use tern_sdk::{nodes, Node};

use crate::tern::cockpit::{Centre, Cockpit};
use crate::tern::intent::Intent;
use crate::tern::viewport::Chip;

/// The viewport's uploaded document.
#[derive(Clone, Copy, Debug)]
pub struct Scope<'a> {
    pub blob: &'a str,
    pub size: (u32, u32),
}

fn pill(control: bool) -> ui::Badge<Intent> {
    if control {
        ui::badge("● CONTROL").tone("warning")
    } else {
        ui::badge("○ WATCH").tone("muted")
    }
    .key("pill")
}

fn chip(index: usize, chip: &Chip) -> ui::Button<Intent> {
    let mut menu = Actions::new().click("click");
    let mut button = ui::button(chip.name.clone())
        .key(format!("chip{index}"))
        .size("sm")
        .variant("quiet")
        .title(chip.primary.clone())
        .on_click(Intent::Target(chip.target));
    for (row, label) in &chip.rows {
        let act = format!("row{row}");
        menu = menu.menu(MenuEntry::Item(MenuItem::new(act.clone(), label.clone())));
        button = button.on_action(act, Intent::TargetRow(chip.target, *row, label.clone()));
    }
    button.actions(menu)
}

fn hud(cockpit: &Cockpit) -> Vec<Node<Intent>> {
    let line = if cockpit.hud.is_empty() {
        "Pick a target: click a chip, or . and , step through them"
    } else {
        cockpit.hud.as_str()
    };
    let top = ui::row()
        .key("top")
        .justify("between")
        .align("start")
        .children(nodes![
            ui::text(ui::span(line).style(if cockpit.hud.is_empty() {
                "muted"
            } else {
                "strong"
            }))
            .key("line"),
            pill(cockpit.control)
        ]);
    let chips = ui::row().key("chips").gap("sm").wrap(true).children(
        cockpit
            .chips
            .iter()
            .enumerate()
            .map(|(index, c)| chip(index, c)),
    );
    nodes![top, ui::col().key("fill").grow(1.0), chips]
}

fn scope(cockpit: &Cockpit, scope: Scope<'_>) -> Node<Intent> {
    let image: Node<Intent> = ui::image()
        .key("scope")
        .role("scope")
        .blob(scope.blob)
        .alt("3D viewport")
        .w(f64::from(scope.size.0))
        .h(f64::from(scope.size.1))
        .into();
    image.children(hud(cockpit))
}

fn placeholder(title: &str, why: &str) -> Node<Intent> {
    ui::empty(title).key("empty").text(why).into()
}

pub(super) fn pane(cockpit: &Cockpit, uploaded: Option<Scope<'_>>) -> Node<Intent> {
    let body = match (&cockpit.centre, uploaded) {
        (Centre::Scope, Some(uploaded)) => scope(cockpit, uploaded),
        (Centre::Scope, None) => placeholder("Drawing the scene", "The first frame is on its way."),
        (Centre::Waiting(why), _) => placeholder("No scene yet", why),
        (Centre::Simple, _) => placeholder(
            "Simple layout",
            "No viewport is drawn and nothing is asked of the bots. Turn Simple off to bring it back.",
        ),
        (Centre::Off, _) => placeholder("View is off", "Nothing is drawn here."),
    };
    ui::col()
        .key("view")
        .gap("sm")
        .children(nodes![
            super::title("View", muted_note(cockpit)).key("title"),
            body
        ])
        .into()
}

fn muted_note(cockpit: &Cockpit) -> String {
    let xray = if cockpit.xray {
        "x-ray on"
    } else {
        "x-ray off"
    };
    format!("3D · {xray}")
}
