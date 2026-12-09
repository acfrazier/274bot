//! The Fleet pane: a selectable table of every shown profile with its
//! status, hitpoints, script and world, an inline action and a row menu.

use tern_sdk::ui::{self, BadgeSpec, ButtonCell, Column, MeterCell, TableRow, TextAlign, TextCell};
use tern_sdk::{nodes, Node};

use super::{muted, tone};
use crate::tern::cockpit::{Cockpit, FleetEntry, Look};
use crate::tern::intent::{FleetOp, Intent};

const MENU: [(&str, FleetOp); 4] = [
    ("Connect", FleetOp::Connect),
    ("Disconnect", FleetOp::Disconnect),
    ("Start", FleetOp::Start),
    ("Stop", FleetOp::Stop),
];

fn columns(table: ui::Table<Intent>) -> ui::Table<Intent> {
    table
        .col(Column::new("name", "Bot").grow(1.0).priority(9.0))
        .col(Column::new("status", "Status").priority(8.0))
        .col(Column::new("hp", "HP").priority(5.0))
        .col(Column::new("script", "Script").priority(4.0))
        .col(
            Column::new("world", "World")
                .align(TextAlign::End)
                .mono(true)
                .priority(3.0),
        )
        .col(Column::new("act", "").priority(7.0))
}

fn hp_cell(hp: Option<f64>) -> ui::Cell {
    match hp {
        Some(value) => MeterCell {
            value: Some(value),
            title: Some(format!("{:.0}%", value * 100.0)),
            ..MeterCell::default()
        }
        .into(),
        None => muted("-").into(),
    }
}

fn row_of(entry: &FleetEntry) -> TableRow {
    let online = entry.loaded && entry.look != Look::Quiet;
    let (label, act) = if online {
        ("Disconnect", "Disconnect")
    } else {
        ("Connect", "Connect")
    };
    let mut row = TableRow::new(&entry.name)
        .cell("name", TextCell::new(&entry.name).dot(tone(entry.look)))
        .cell(
            "status",
            BadgeSpec::new(&entry.state).tone(tone(entry.look)),
        )
        .cell("hp", hp_cell(entry.hp))
        .cell("script", entry.script.as_str())
        .cell("world", entry.world.as_str())
        .cell("act", ButtonCell::new(label, act));
    for (name, _) in MENU {
        row = row.menu(name);
    }
    row
}

fn table(cockpit: &Cockpit) -> ui::Table<Intent> {
    let mut table = columns(ui::table())
        .key("table")
        .selectable(true)
        .empty("No profiles: New profile (N)")
        .on_select(|name| Intent::Select(name.to_owned()));
    if let Some(entry) = cockpit.fleet.iter().find(|entry| entry.selected) {
        table = table.selected(entry.name.clone());
    }
    for (name, op) in MENU {
        table = table.on_action_with(name, move |action| {
            Intent::FleetOp(action.item.clone().unwrap_or_default(), op)
        });
    }
    cockpit
        .fleet
        .iter()
        .fold(table, |table, entry| table.row(row_of(entry)))
}

pub(super) fn pane(cockpit: &Cockpit) -> Node<Intent> {
    let count = format!("{} shown", cockpit.fleet.len());
    ui::col()
        .key("fleet")
        .gap("sm")
        .children(nodes![
            super::title("Fleet", count).key("title"),
            table(cockpit)
        ])
        .into()
}
