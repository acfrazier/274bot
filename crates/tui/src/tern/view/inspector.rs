//! The Inspector pane: tabs for the selected bot, one view at a time.

use tern_sdk::ui;
use tern_sdk::{nodes, spans, Node};

use super::{bot, muted, panes, script};
use crate::layout::Screen;
use crate::tern::cockpit::Cockpit;
use crate::tern::intent::Intent;

fn screen_of(id: &str) -> Screen {
    Screen::ALL
        .into_iter()
        .find(|screen| screen.label() == id)
        .unwrap_or_default()
}

fn tabs(cockpit: &Cockpit) -> ui::Tabs<Intent> {
    let count = |n: usize| muted(n.to_string());
    let mut tabs = ui::tabs()
        .key("tabs")
        .active(cockpit.tab.label())
        .on_select(|id| Intent::Tab(screen_of(id)));
    for screen in Screen::ALL {
        let label = match screen {
            Screen::Script => spans!["Script ", count(cockpit.scripts.len())],
            Screen::Chat => spans!["Chat ", count(cockpit.chat.len())],
            other => spans![other.label()],
        };
        tabs = tabs.tab(screen.label(), label);
    }
    tabs
}

fn view(cockpit: &Cockpit) -> Node<Intent> {
    match cockpit.tab {
        Screen::Bot => bot::view(cockpit),
        Screen::Script => script::view(cockpit),
        Screen::Map => panes::map(cockpit),
        Screen::Chat => panes::chat(cockpit),
        Screen::Config => panes::config(cockpit),
        Screen::Logs => panes::log(cockpit),
    }
}

pub(super) fn pane(cockpit: &Cockpit) -> Node<Intent> {
    ui::col()
        .key("inspector")
        .gap("md")
        .children(nodes![tabs(cockpit).key("nav"), view(cockpit)])
        .into()
}
