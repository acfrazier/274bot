//! The cockpit as a Tern view: a head row, a draggable three-pane workspace
//! (Fleet, View, Inspector) and the dock. Built from Tern's own kinds and
//! tones (tables, tabs, meters, cards, buttons, keycaps), so it looks like
//! part of Tern; the only sheet is the scope's frame and the thumbnails'.

use tern_sdk::ui::{self, Extent, Tone, View};
use tern_sdk::{nodes, spans, Node};

use super::cockpit::{Cockpit, Look};
use super::intent::Intent;

mod bot;
mod centre;
mod dock;
mod fleet;
mod head;
mod inspector;
mod panes;
mod script;

pub use centre::Scope;

/// The panes' starting shares: Fleet, View, Inspector.
const SIZES: [f64; 3] = [0.24, 0.46, 0.30];

/// The tone a status look draws in.
pub(super) fn tone(look: Look) -> Tone {
    match look {
        Look::Good => Tone::Success,
        Look::Busy => Tone::Pending,
        Look::Bad => Tone::Error,
        Look::Quiet => Tone::Muted,
    }
}

/// A muted run of text.
pub(super) fn muted(text: impl Into<String>) -> ui::Span {
    ui::span(text).style("muted")
}

/// The whole screen. `scope` is the viewport's uploaded blob while it is on.
pub fn build(cockpit: &Cockpit, scope: Option<Scope<'_>>) -> View<Intent> {
    let workspace = ui::split()
        .key("workspace")
        .grow(1.0)
        .variant("hairline")
        .sizes(SIZES.to_vec())
        .min(Extent::Ch(22.0))
        .children(panes_of(cockpit, scope));
    View::new()
        .main(nodes![head::head(cockpit), workspace])
        .dock(dock::dock(cockpit))
}

fn panes_of(cockpit: &Cockpit, scope: Option<Scope<'_>>) -> Vec<Node<Intent>> {
    nodes![
        fleet::pane(cockpit),
        centre::pane(cockpit, scope),
        inspector::pane(cockpit)
    ]
}

/// A pane's title: the name in strong text, a muted count or note after it.
pub(super) fn title(name: &str, note: impl Into<String>) -> ui::TextNode<Intent> {
    ui::text(spans![ui::span(name).style("strong"), " ", muted(note)])
}

#[cfg(test)]
#[path = "view_tests.rs"]
mod tests;
