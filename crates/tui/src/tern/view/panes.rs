//! The Map, Chat, Config and Log tabs.

use tern_sdk::ui::{self, Bound, Extent};
use tern_sdk::{nodes, Node};

use super::muted;
use crate::tern::cockpit::{Cockpit, LogLine};
use crate::tern::intent::Intent;
use frontend_core::ThemePreset;

/// The height the tail panes hold, in text lines.
const TAIL_LINES: f64 = 28.0;

fn tail() -> ui::Scroll<Intent> {
    ui::scroll()
        .stick("end")
        .variant("bar")
        .max(Bound::h(Extent::Lines(TAIL_LINES)))
}

fn shown(value: Option<&String>) -> String {
    value.cloned().unwrap_or_else(|| "-".to_owned())
}

pub(super) fn map(cockpit: &Cockpit) -> Node<Intent> {
    let facts = &cockpit.map;
    let kv = ui::kv()
        .item("Tile", shown(facts.tile.as_ref()))
        .item("Region", shown(facts.region.as_ref()))
        .item("Walk destination", shown(facts.destination.as_ref()));
    let mut cancel = ui::button("Cancel walk")
        .key("cancel")
        .variant("quiet")
        .on_click(Intent::CancelWalk);
    if facts.destination.is_none() {
        cancel = cancel.disabled("No walk destination is picked");
    }
    ui::col()
        .key("map")
        .gap("md")
        .children(nodes![kv.key("kv"), cancel])
        .into()
}

pub(super) fn chat(cockpit: &Cockpit) -> Node<Intent> {
    let lines = cockpit
        .chat
        .iter()
        .map(|(key, text)| ui::text(text.as_str()).key(*key));
    tail().key("chat").children(lines).into()
}

fn log_line(line: &LogLine) -> Node<Intent> {
    let span = match line.severity {
        2 => ui::span(line.text.as_str()).style("error"),
        1 => ui::span(line.text.as_str()).style("warning"),
        _ => ui::span(line.text.as_str()),
    };
    ui::text(span).key(line.key).into()
}

pub(super) fn log(cockpit: &Cockpit) -> Node<Intent> {
    tail()
        .key("log")
        .children(cockpit.log.iter().map(log_line))
        .into()
}

fn themes(cockpit: &Cockpit) -> ui::Tabs<Intent> {
    ThemePreset::ALL.into_iter().fold(
        ui::tabs()
            .key("theme")
            .variant("segmented")
            .active(cockpit.theme.as_str())
            .on_select(|id| Intent::Theme(ThemePreset::parse(id).unwrap_or_default())),
        |tabs, theme| tabs.tab(theme.as_str(), theme.as_str()),
    )
}

pub(super) fn config(cockpit: &Cockpit) -> Node<Intent> {
    let simple = ui::switch("Simple layout")
        .key("simple")
        .on(cockpit.simple)
        .hint("Only the fleet and the tab: no viewport, nothing asked of the bots")
        .on_change(|change| Intent::Simple(change.value.as_bool().unwrap_or(false)));
    let kv = cockpit
        .config
        .iter()
        .fold(ui::kv(), |kv, (name, value)| kv.item(*name, value.as_str()));
    ui::col()
        .key("config")
        .gap("md")
        .children(nodes![
            ui::text(muted("Theme")).key("theme-label"),
            themes(cockpit),
            simple,
            kv.key("kv")
        ])
        .into()
}
