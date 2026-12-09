//! The Script tab: the catalog as a selectable table and the run controls.

use tern_sdk::ui::{self, BadgeSpec, Column, TableRow};
use tern_sdk::{nodes, Node};

use super::muted;
use crate::tern::cockpit::Cockpit;
use crate::tern::intent::Intent;

fn table(cockpit: &Cockpit) -> ui::Table<Intent> {
    let mut table = ui::table()
        .key("catalog")
        .selectable(true)
        .empty("No scripts yet: Import catalog")
        .on_select(|id| Intent::Script(id.parse().unwrap_or(usize::MAX)))
        .col(Column::new("name", "Script").grow(1.0).priority(9.0))
        .col(Column::new("category", "Category").priority(5.0))
        .col(Column::new("kind", "Kind").priority(3.0));
    for entry in &cockpit.scripts {
        table = table.row(
            TableRow::new(entry.index.to_string())
                .cell("name", entry.name.as_str())
                .cell("category", entry.category.as_str())
                .cell("kind", BadgeSpec::new(entry.kind)),
        );
        if entry.selected {
            table = table.selected(entry.index.to_string());
        }
    }
    table
}

fn controls(cockpit: &Cockpit) -> ui::Row<Intent> {
    let paused = cockpit.script_state == "paused";
    ui::row()
        .key("controls")
        .gap("sm")
        .align("center")
        .wrap(true)
        .children(nodes![
            ui::button("Start")
                .key("start")
                .variant("primary")
                .keys(["t"])
                .on_click(Intent::ScriptStart),
            ui::button(if paused { "Resume" } else { "Pause" })
                .key("pause")
                .keys(["P"])
                .on_click(Intent::ScriptPause),
            ui::button("Stop")
                .key("stop")
                .keys(["e"])
                .on_click(Intent::ScriptStop),
            ui::button("Import catalog")
                .key("import")
                .variant("quiet")
                .on_click(Intent::ScriptImport),
            ui::text(muted(cockpit.script_state.clone())).key("state")
        ])
}

pub(super) fn view(cockpit: &Cockpit) -> Node<Intent> {
    ui::col()
        .key("script")
        .gap("md")
        .children(nodes![controls(cockpit), table(cockpit)])
        .into()
}
