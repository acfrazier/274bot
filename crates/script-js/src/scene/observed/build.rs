//! Row builders that read one posted snapshot table into the owned rows the
//! scene keeps. Each one is a loop or a single iterator chain over the
//! snapshot's own rows.

use super::*;

pub(super) fn npc_rows(snap: &Snapshot<'_>, strings: &mut Interner) -> Vec<EntityRow> {
    snap.npcs()
        .into_iter()
        .flat_map(|rows| rows.iter())
        .map(|row| EntityRow::read(&row, strings))
        .collect()
}

pub(super) fn player_rows(snap: &Snapshot<'_>, strings: &mut Interner) -> Vec<PlayerRow> {
    snap.players()
        .into_iter()
        .flat_map(|rows| rows.iter())
        .map(|row| PlayerRow::read(&row, strings))
        .collect()
}

pub(super) fn projectile_rows(snap: &Snapshot<'_>) -> Vec<ProjectileRow> {
    snap.projectiles()
        .into_iter()
        .flat_map(|rows| rows.iter())
        .map(|row| ProjectileRow {
            spotanim: row.spotanim(),
            target_player_index: row.target_player_index(),
        })
        .collect()
}

pub(super) fn varp_rows(snap: &Snapshot<'_>) -> Vec<VarpRow> {
    snap.varps()
        .into_iter()
        .flat_map(|rows| rows.iter())
        .map(|row| VarpRow {
            index: row.index(),
            value: row.value(),
        })
        .collect()
}

/// The posted root of the combat side tab, or `-1` when no row carries it.
pub(super) fn combat_tab_root(snap: &Snapshot<'_>) -> i32 {
    snap.side_tab_ifaces()
        .into_iter()
        .flat_map(|rows| rows.iter())
        .find(|row| row.index() == COMBAT_TAB)
        .map_or(-1, |row| row.id())
}

pub(super) fn chat_option_texts(snap: &Snapshot<'_>) -> Vec<String> {
    snap.chat_options()
        .into_iter()
        .flat_map(|rows| rows.iter())
        .map(|row| row.text().unwrap_or_default().to_string())
        .collect()
}

pub(super) fn chat_option_ids(snap: &Snapshot<'_>) -> Vec<i32> {
    snap.chat_options()
        .into_iter()
        .flat_map(|rows| rows.iter())
        .map(|row| row.com_id())
        .collect()
}

pub(super) fn chat_line_rows(snap: &Snapshot<'_>) -> Vec<ChatLine> {
    snap.chat_lines()
        .into_iter()
        .flat_map(|rows| rows.iter())
        .map(|line| ChatLine {
            seq: line.seq(),
            text: Text::from(line.text().unwrap_or_default()),
        })
        .collect()
}

/// Each make product with its button rows; a loop keeps the button chain
/// out of the product closure.
pub(super) fn make_product_rows(snap: &Snapshot<'_>) -> Vec<MakeProduct> {
    let mut out = Vec::new();
    for product in snap
        .make_products()
        .into_iter()
        .flat_map(|rows| rows.iter())
    {
        out.push(MakeProduct {
            object_id: product.object_id(),
            name: product.name().unwrap_or_default().to_string(),
            buttons: product
                .buttons()
                .into_iter()
                .flat_map(|buttons| buttons.iter())
                .map(|button| MakeButton {
                    qty: button.qty(),
                    com_id: button.com_id(),
                })
                .collect(),
        });
    }
    out
}

pub(super) fn booth_stands(snap: &Snapshot<'_>) -> bool {
    snap.banks()
        .into_iter()
        .flat_map(|stands| stands.iter())
        .any(|stand| stand.kind() == Some("booth"))
}

/// Bank approach rows; a loop keeps the destination tile out of the row
/// closure.
pub(super) fn bank_approach_rows(snap: &Snapshot<'_>) -> Vec<BankApproach> {
    let mut out = Vec::new();
    for row in snap
        .bank_approaches()
        .into_iter()
        .flat_map(|rows| rows.iter())
    {
        out.push(BankApproach {
            loc_id: row.loc_id(),
            tile: Tile {
                x: row.x(),
                z: row.z(),
                level: row.level(),
            },
            can_operate: row.can_operate(),
            dest: row.dest_ok().then(|| Tile {
                x: row.dest_x(),
                z: row.dest_z(),
                level: row.dest_level(),
            }),
        });
    }
    out
}

pub(super) fn widget_rows(snap: &Snapshot<'_>, strings: &mut Interner) -> Vec<WidgetRow> {
    snap.widgets()
        .into_iter()
        .flat_map(|rows| rows.iter())
        .map(|row| WidgetRow {
            component_id: row.component_id(),
            text: strings.text(row.text().unwrap_or_default()),
            item_count: row.item_count(),
        })
        .collect()
}

fn quest_rows(snap: &Snapshot<'_>, strings: &mut Interner) -> Vec<QuestStatusRow> {
    snap.quest_statuses()
        .into_iter()
        .flat_map(|rows| rows.iter())
        .map(|row| QuestStatusRow::read(&row, strings))
        .collect()
}

/// The quest tab this post carries, if it carries one: a bound journal, an
/// unbound tab, or the older bound-only table.
pub(super) fn quest_tab(snap: &Snapshot<'_>, strings: &mut Interner) -> Option<QuestTab> {
    if snap.has_quest_statuses_available() {
        return Some(if snap.quest_statuses_available() {
            QuestTab::Bound(quest_rows(snap, strings))
        } else {
            QuestTab::Unbound
        });
    }
    snap.has_quest_statuses()
        .then(|| QuestTab::Bound(quest_rows(snap, strings)))
}

pub(super) fn carry_rows(snap: &Snapshot<'_>, strings: &mut Interner) -> Vec<CarryRow> {
    let mut out = Vec::new();
    for row in snap
        .walk_missing_carry()
        .into_iter()
        .flat_map(|rows| rows.iter())
    {
        out.push(CarryRow {
            id: row.id(),
            count: row.count(),
            name: row.name().map(|name| strings.text(name)),
        });
    }
    out
}

pub(super) fn walk_outcome_row(snap: &Snapshot<'_>) -> WalkOutcome {
    WalkOutcome {
        seq: snap.walk_outcome_seq(),
        generation: snap.walk_outcome_generation(),
        request_id: snap.walk_outcome_request_id(),
        failed: snap.walk_outcome_failed(),
        tile: Tile {
            x: snap.walk_outcome_x(),
            z: snap.walk_outcome_z(),
            level: snap.walk_outcome_level(),
        },
        radius: snap.walk_outcome_radius(),
        allow_teleports: snap.walk_outcome_allow_teleports(),
        blocked: snap.walk_outcome_blocked(),
        no_path: snap.walk_outcome_no_path(),
        remaining_request_id: snap.walk_remaining_request_id(),
        remaining: snap.walk_remaining(),
    }
}
