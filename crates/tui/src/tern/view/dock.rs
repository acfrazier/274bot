//! The dock: the message line, an open confirmation or overlay, and the key
//! legend.

use tern_sdk::ui::{self, Tone};
use tern_sdk::{nodes, spans, Node};

use super::muted;
use crate::tern::cockpit::{Cockpit, ModalStrip};
use crate::tern::intent::Intent;

/// Keys the legend names, with what they do.
const LEGEND: [(&str, &str); 9] = [
    ("g", "control"),
    ("x", "x-ray"),
    (". ,", "targets"),
    ("w a s d", "step"),
    ("enter", "act"),
    ("m", "menu"),
    ("W", "walk to"),
    ("F2-F9", "panes"),
    ("q", "quit"),
];

fn buttons(yes: &str, no: &str) -> ui::Row<Intent> {
    ui::row().gap("sm").children(nodes![
        ui::button(no)
            .key("no")
            .variant("quiet")
            .keys(["esc"])
            .on_click(Intent::ConfirmNo),
        ui::button(yes)
            .key("yes")
            .variant("primary")
            .keys(["enter"])
            .on_click(Intent::ConfirmYes)
    ])
}

fn strip(modal: &ModalStrip) -> ui::Card<Intent> {
    let mut card = ui::card()
        .key("confirm")
        .head(modal.title.clone())
        .meta(modal.hints.clone());
    if let Some((yes, no)) = &modal.confirm {
        card = card.tone(Tone::Warning).end(buttons(yes, no));
    }
    modal
        .lines
        .iter()
        .enumerate()
        .fold(card, |card, (index, line)| {
            card.child(ui::text(line.as_str()).key(format!("line{index}")))
        })
}

fn legend() -> ui::Row<Intent> {
    let keys = LEGEND.iter().map(|(keys, what)| {
        let caps: Vec<&str> = keys.split(' ').collect();
        ui::row()
            .key(*what)
            .gap("xs")
            .align("center")
            .children(nodes![ui::kbd(caps), ui::text(spans![muted(*what)])])
    });
    ui::row().key("legend").gap("md").wrap(true).children(keys)
}

pub(super) fn dock(cockpit: &Cockpit) -> Vec<Node<Intent>> {
    let mut dock: Vec<Node<Intent>> = Vec::new();
    if let Some(message) = &cockpit.message {
        dock.push(ui::text(muted(message.as_str())).key("message").into());
    }
    if let Some(modal) = &cockpit.modal {
        dock.push(strip(modal).into());
    }
    dock.push(legend().into());
    dock
}
