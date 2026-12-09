//! The head row: the title and the bot, its status, and the view's toggles.

use tern_sdk::ui::{self, Row};
use tern_sdk::{nodes, spans};

use super::{muted, tone};
use crate::tern::cockpit::Cockpit;
use crate::tern::intent::Intent;

fn toggle(key: &str, label: &str, on: bool, keys: [&str; 1], intent: Intent) -> ui::Button<Intent> {
    ui::button(label)
        .key(key)
        .on(on)
        .keys(keys)
        .on_click(intent)
}

fn action(key: &str, label: &str, keys: [&str; 1], intent: Intent) -> ui::Button<Intent> {
    ui::button(label)
        .key(key)
        .variant("quiet")
        .keys(keys)
        .on_click(intent)
}

pub(super) fn head(cockpit: &Cockpit) -> Row<Intent> {
    let bot = cockpit.bot.as_deref().unwrap_or("no bot selected");
    let title = ui::text(spans![ui::span("274bot").style("title"), " ", muted(bot)]).key("title");
    let mode = if cockpit.control { "CONTROL" } else { "WATCH" };
    let (state, look) = &cockpit.status;
    ui::row()
        .key("head")
        .justify("between")
        .align("center")
        .child(title)
        .child(
            ui::row()
                .key("end")
                .gap("sm")
                .align("center")
                .children(nodes![
                    ui::badge(state.clone()).tone(tone(*look)).key("status"),
                    toggle("mode", mode, cockpit.control, ["g"], Intent::Control),
                    toggle("xray", "X-Ray", cockpit.xray, ["x"], Intent::Xray),
                    ui::button("Simple")
                        .key("simple")
                        .on(cockpit.simple)
                        .on_click(Intent::Simple(!cockpit.simple)),
                    action("new", "New profile", ["N"], Intent::NewProfile),
                    action("quit", "Quit", ["q"], Intent::Quit)
                ]),
        )
}
