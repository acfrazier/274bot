//! The Bot tab: the stats strip, the selected target's card, the inventory
//! (SVG thumbnails, or text without them) and the skills.

use tern_sdk::ui::{self, StatItem};
use tern_sdk::{nodes, Node};

use super::{muted, title};
use crate::tern::cockpit::{Cockpit, TargetCard};
use crate::tern::intent::Intent;
use crate::tern::svg_inventory::Slot;
use crate::vector::inventory::count_text;

/// Skills the summary lists.
const SKILLS: usize = 8;
/// A thumbnail's size in pixels.
const THUMB: f64 = 56.0;
/// Characters of an item's name drawn over its thumbnail.
const NAME_CHARS: usize = 6;

fn stats(cockpit: &Cockpit) -> ui::Stats<Intent> {
    let items = cockpit.stats.iter().map(|stat| {
        let item = StatItem::new(stat.label, stat.value.as_str());
        match &stat.sub {
            Some(sub) => item.sub(sub.as_str()),
            None => item,
        }
    });
    ui::stats(items).key("stats")
}

fn target(card: &TargetCard) -> ui::Card<Intent> {
    let mut view = ui::card()
        .key("target")
        .head(card.name.clone())
        .meta(card.place.clone());
    if let Some(op) = card.op {
        view = view.end(
            ui::button(card.primary.clone())
                .key("primary")
                .variant("primary")
                .size("sm")
                .on_click(Intent::TargetRow(op, 0, card.primary.clone())),
        );
    }
    let more = format!("{} more options in its menu", card.more);
    view.child(ui::text(muted(more)).key("more"))
}

fn thumb(index: usize, slot: &Slot, blob: &str) -> Node<Intent> {
    let image: Node<Intent> = ui::image()
        .key(format!("slot{index}"))
        .role("thumb")
        .blob(blob)
        .alt(slot.name.clone())
        .w(THUMB)
        .h(THUMB)
        .title(format!("{} x{}", slot.name, slot.count))
        .into();
    let count = if slot.count > 1 {
        count_text(slot.count)
    } else {
        String::new()
    };
    image.children(nodes![
        ui::text(ui::span(count).style("strong")).key("count"),
        ui::col().key("fill").grow(1.0),
        ui::text(muted(
            slot.name.chars().take(NAME_CHARS).collect::<String>()
        ))
        .key("name")
    ])
}

fn grid(cockpit: &Cockpit) -> Node<Intent> {
    let cells = cockpit
        .inventory
        .iter()
        .enumerate()
        .filter_map(|(index, (slot, blob))| Some(thumb(index, slot, blob.as_deref()?)));
    ui::row()
        .key("grid")
        .role("inv-grid")
        .gap("sm")
        .wrap(true)
        .children(cells)
        .into()
}

fn text_list(cockpit: &Cockpit) -> Node<Intent> {
    let rows = cockpit
        .inventory
        .iter()
        .enumerate()
        .map(|(index, (slot, _))| {
            ui::item(slot.name.clone())
                .key(index)
                .value(count_text(slot.count))
        });
    ui::list().key("list").children(rows).into()
}

fn inventory(cockpit: &Cockpit) -> Node<Intent> {
    let thumbs = cockpit.inventory.iter().any(|(_, blob)| blob.is_some());
    let body = match (cockpit.inventory.is_empty(), thumbs) {
        (true, _) => ui::empty("Inventory is empty").key("none").into(),
        (false, true) => grid(cockpit),
        (false, false) => text_list(cockpit),
    };
    ui::section()
        .key("inventory")
        .head(format!("Inventory {}", cockpit.inventory.len()))
        .child(body)
        .into()
}

fn skills(cockpit: &Cockpit) -> Node<Intent> {
    let kv = cockpit
        .skills
        .iter()
        .take(SKILLS)
        .fold(ui::kv(), |kv, (name, level)| {
            kv.item(name.as_str(), level.to_string())
        });
    ui::section()
        .key("skills")
        .head("Skills")
        .child(kv.key("kv"))
        .into()
}

pub(super) fn view(cockpit: &Cockpit) -> Node<Intent> {
    let mut parts: Vec<Node<Intent>> = nodes![
        title("Bot", cockpit.bot.clone().unwrap_or_default()),
        stats(cockpit)
    ];
    if let Some(card) = &cockpit.target {
        parts.push(target(card).into());
    }
    parts.push(inventory(cockpit));
    parts.push(skills(cockpit));
    ui::col().key("bot").gap("md").children(parts).into()
}
