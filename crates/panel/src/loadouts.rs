//! Native loadout editor: labeled equipment slots, supply quantities, and
//! save/error feedback. Search uses generated wearpos facts; it does not
//! clone the foreign panel.
//!
//! The window edits the core's loadout form ([`frontend_core::scripts::LoadoutForm`],
//! lent to the command seam): a widget edits the staged draft in place and
//! then submits `EditLoadoutDraft`, the buttons submit the loadout rows, and
//! what a row says (`Saved.`, why a save failed) is the form's status. What
//! stays here is presentation: the item search, its picker rows and the
//! supply quantity text.

use dear_imgui_rs::{Condition, StyleVar, Ui, WindowFlags};

use crate::session::Session;
use crate::theme::{scale_px, scale_size, ui_scale};
use api::identity::Settlement;
use api::loadout::CarryEntry;
use api::loadout::WornSlot;
use frontend_core::command::{Completion, LoadoutField};
use frontend_core::scripts::{worn_slot_label, WORN_LAYOUT};
use frontend_core::{OperatorCommand, Targets};

const SEARCH_LIMIT: usize = 40;
const SEARCH_POPUP: &str = "##loadout-item-search";

/// Submit `command` for the loadout form; whether it settled `Done`. A row
/// that replaced the draft also rebuilds what the window derived from it
/// (the item search, the supply quantity text).
fn submit_row(session: &mut Session, command: OperatorCommand, targets: Targets<'_>) -> bool {
    let generation = session.loadouts.generation();
    let done = session
        .submit(command, targets)
        .is_some_and(|submitted| settled_done(session, submitted));
    if session.loadouts.generation() != generation {
        resync_presentation(session);
    }
    done
}

/// Whether the submitted command's report settled `Done`.
fn settled_done(session: &Session, submitted: frontend_core::Submitted) -> bool {
    let Some(report) = session.core.commands().report(submitted.request()) else {
        return false;
    };
    report.members().iter().all(|member| {
        matches!(
            member.terminal(),
            Some(Settlement::Completed(Completion::Done))
        )
    })
}

/// The window's own state that follows the draft: the item search closes and
/// the quantity text is read from the supplies again.
fn resync_presentation(session: &mut Session) {
    session.loadouts_search.clear();
    session.loadouts_search_slot = None;
    session.loadouts_search_supply = None;
    resync_qty_bufs(session);
}

fn resync_qty_bufs(session: &mut Session) {
    session.loadouts_qty_bufs = match session.loadouts.draft() {
        Some(draft) => draft.carry.iter().map(|row| row.qty.to_string()).collect(),
        None => Vec::new(),
    };
}

/// Select row `index` and make it the editing draft.
pub fn select(session: &mut Session, index: usize) {
    session.loadouts.stage_selection(index);
    submit_row(
        session,
        OperatorCommand::SelectLoadout,
        Targets::Application,
    );
}

/// Save the draft over the selected row.
pub fn save_draft(session: &mut Session) -> bool {
    submit_row(session, OperatorCommand::SaveLoadout, Targets::Application)
}

fn add_loadout(session: &mut Session) {
    submit_row(
        session,
        OperatorCommand::CreateLoadout,
        Targets::Application,
    );
}

fn duplicate_loadout(session: &mut Session) {
    submit_row(
        session,
        OperatorCommand::DuplicateLoadout,
        Targets::Application,
    );
}

fn delete_loadout(session: &mut Session) {
    submit_row(
        session,
        OperatorCommand::DeleteLoadout,
        Targets::Application,
    );
}

/// Copy the selected member's worn gear into the draft.
fn copy_equipment(session: &mut Session) {
    submit_row(
        session,
        OperatorCommand::CopyEquipmentToLoadout,
        Targets::Selected,
    );
}

/// Whether the selected member has equipment to copy.
fn can_copy_equipment(session: &Session) -> bool {
    session
        .core
        .selected()
        .is_some_and(|name| session.core.can_observe_equipment(name))
}

/// What the item slots and Add supply say while there is nothing to edit.
const NEEDS_A_LOADOUT: &str = "add a loadout first";

/// Whether the window has a loadout draft to edit. The controls that start an
/// edit draw disabled without one (the equipment slot buttons and Add supply,
/// the only ways into the item search), so a click never reaches the early
/// returns of [`assign_slot`] and the supply handlers for want of a draft.
fn has_draft(session: &Session) -> bool {
    session.loadouts.draft().is_some()
}

fn assign_slot(session: &mut Session, slot: WornSlot, item: Option<String>) {
    let two_handed = slot == WornSlot::RightHand && is_two_handed_item(session, item.as_deref());
    // The slot buttons that open the item search are disabled without a draft
    // (`has_draft`), so a click always has one: this only obtains it.
    let Some(draft) = session.loadouts.draft_mut() else {
        return;
    };
    if two_handed {
        draft.worn.remove(WornSlot::LeftHand.id());
    }
    draft.set_slot(slot.id(), item);
    submit_row(
        session,
        OperatorCommand::EditLoadoutDraft(LoadoutField::Equipment),
        Targets::Application,
    );
}

/// Whether `name` is a two-handed, non-certificate item of the selected
/// game data.
fn is_two_handed_item(session: &Session, name: Option<&str>) -> bool {
    let Some(name) = name else {
        return false;
    };
    let Some(data) = session.selected_game_data() else {
        return false;
    };
    data.items().iter().any(|row| {
        row.name.as_deref() == Some(name) && row.is_two_handed() && !row.is_certificate()
    })
}

/// Name the item of supply row `index`; `false` when there is no such row.
/// The search that calls this opens from a supply button, which is drawn only
/// for a row of the current draft, and a click anywhere outside the search
/// closes it first, so the row is still there when an item is picked.
fn set_supply_item(session: &mut Session, index: usize, item: String) -> bool {
    let Some(entry) = session
        .loadouts
        .draft_mut()
        .and_then(|draft| draft.carry.get_mut(index))
    else {
        return false;
    };
    entry.item = item;
    submit_row(
        session,
        OperatorCommand::EditLoadoutDraft(LoadoutField::Supplies),
        Targets::Application,
    );
    true
}

/// Stable ImGui id for a layout spacer cell (must be unique across the grid).
pub fn equipment_spacer_id(row: usize, col: usize) -> String {
    format!("##spacer-{row}-{col}")
}

/// Apply a typed quantity buffer to one supply row. Empty/invalid text does not
/// clobber the stored quantity; only positive parses commit.
pub fn apply_qty_text(qty_text: &str, current: u32) -> u32 {
    match qty_text.trim().parse::<u32>() {
        Ok(parsed) if parsed > 0 => parsed,
        _ => current,
    }
}

/// Commit a free-typed item name into the active slot or supply row.
pub fn apply_manual_item_name(session: &mut Session, name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return false;
    }
    if let Some(slot) = session.loadouts_search_slot {
        assign_slot(session, slot, Some(trimmed.to_string()));
        true
    } else if let Some(index) = session.loadouts_search_supply {
        set_supply_item(session, index, trimmed.to_string())
    } else {
        false
    }
}

pub fn window(ui: &Ui, session: &mut Session) {
    if !session.loadouts_open {
        return;
    }
    let mut open = true;
    let (position, size) = loadout_frame(ui);
    crate::app::focus_if_requested(ui, session, crate::session::PanelWindow::Loadouts);
    ui.window(crate::session::PanelWindow::Loadouts.title())
        .opened(&mut open)
        .flags(WindowFlags::NO_COLLAPSE)
        .position(position, Condition::FirstUseEver)
        .size(size, Condition::FirstUseEver)
        .build(|| {
            preset_list(ui, session);
            loadout_buttons(ui, session);
            ui.spacing();
            ensure_draft_selection(session);
            name_field(ui, session);
            ui.spacing();
            ui.text("Equipment");
            draw_equipment(ui, session);
            unassigned_block(ui, session);
            ui.spacing();
            ui.text("Supplies");
            draw_supplies(ui, session);
            footer_buttons(ui, session);
            search_popup(ui, session);
        });
    session.loadouts_open = open;
}

/// The loadouts window frame: position offset from the viewport corner and
/// the scaled size.
fn loadout_frame(ui: &Ui) -> ([f32; 2], [f32; 2]) {
    let viewport = ui.main_viewport();
    let position = viewport.pos();
    let scale = ui_scale(ui);
    let height = scale_px(ui, (viewport.size()[1] / scale - 40.0).clamp(240.0, 560.0));
    (
        [
            position[0] + scale_px(ui, 20.0),
            position[1] + scale_px(ui, 20.0),
        ],
        scale_size(ui, [520.0, height / scale]),
    )
}

/// The Presets heading, the saved-loadout list and its selection.
fn preset_list(ui: &Ui, session: &mut Session) {
    ui.text("Presets");
    if session.loadouts.loadouts().is_empty() {
        ui.text_wrapped("No loadouts yet — add one below.");
        return;
    }
    let mut clicked = None;
    ui.child_window("##loadout-list")
        .size([0.0, scale_px(ui, 88.0)])
        .build(ui, || {
            for (i, row) in session.loadouts.loadouts().iter().enumerate() {
                if ui
                    .selectable_config(&row.name)
                    .selected(i == session.loadouts.selected())
                    .build()
                {
                    clicked = Some(i);
                }
            }
        });
    if let Some(i) = clicked {
        select(session, i);
    }
}

/// The New, Duplicate and Delete row.
fn loadout_buttons(ui: &Ui, session: &mut Session) {
    if ui.button("New") {
        add_loadout(session);
    }
    ui.same_line();
    if ui.button("Duplicate") {
        duplicate_loadout(session);
    }
    ui.same_line();
    if ui.button("Delete") {
        delete_loadout(session);
    }
}

/// Stage the selected row as the draft when nothing is staged yet.
fn ensure_draft_selection(session: &mut Session) {
    let rows = session.loadouts.loadouts().len();
    if session.loadouts.draft().is_none() && rows > 0 {
        let index = session.loadouts.selected().min(rows - 1);
        select(session, index);
    }
}

/// The draft name field; edits submit the name row.
fn name_field(ui: &Ui, session: &mut Session) {
    let name_edited = session
        .loadouts
        .draft_mut()
        .is_some_and(|draft| ui.input_text("Name", &mut draft.name).build());
    if name_edited {
        submit_row(
            session,
            OperatorCommand::EditLoadoutDraft(LoadoutField::Name),
            Targets::Application,
        );
    }
}

/// The unassigned legacy gear list and its clear button.
fn unassigned_block(ui: &Ui, session: &mut Session) {
    let mut clear_unassigned = false;
    if let Some(draft) = session.loadouts.draft() {
        if !draft.unassigned.is_empty() {
            ui.spacing();
            ui.text("Unassigned legacy gear");
            ui.text_wrapped(draft.unassigned.join(", "));
            clear_unassigned = ui.button("Clear unassigned");
        }
    }
    if clear_unassigned {
        if let Some(draft) = session.loadouts.draft_mut() {
            draft.unassigned.clear();
        }
        submit_row(
            session,
            OperatorCommand::EditLoadoutDraft(LoadoutField::Unassigned),
            Targets::Application,
        );
    }
}

/// The copy-equipment, save and status rows.
fn footer_buttons(ui: &Ui, session: &mut Session) {
    let can_copy = can_copy_equipment(session);
    {
        let _off = ui.begin_disabled_with_cond(!can_copy);
        if ui.button("Copy current equipment") {
            copy_equipment(session);
        }
    }
    if !can_copy {
        ui.same_line();
        ui.text_disabled("(needs a focused ingame character)");
    }
    ui.same_line();
    if ui.button("Save") {
        save_draft(session);
    }
    if !session.loadouts.status().is_empty() {
        ui.text_wrapped(session.loadouts.status());
    }
}

fn draw_equipment(ui: &Ui, session: &mut Session) {
    let cell_w = scale_px(ui, 150.0);
    let mut open_slot: Option<WornSlot> = None;
    let editable = has_draft(session);
    for (row_i, row) in WORN_LAYOUT.iter().enumerate() {
        for (col, cell) in row.iter().enumerate() {
            if col > 0 {
                ui.same_line();
            }
            match cell {
                Some(slot) => {
                    let label = worn_slot_label(*slot);
                    let filled = session
                        .loadouts
                        .draft()
                        .and_then(|draft| draft.worn.get(slot.id()))
                        .map(String::as_str)
                        .unwrap_or_default();
                    let caption = if filled.is_empty() {
                        format!("{label}\n—")
                    } else {
                        format!("{label}\n{filled}")
                    };
                    let _pad = ui.push_style_var(StyleVar::ButtonTextAlign([0.5, 0.5]));
                    let _off = (!editable).then(|| ui.begin_disabled());
                    if ui.button_with_size(
                        format!("{caption}##slot-{}", slot.id()),
                        [cell_w, scale_px(ui, 42.0)],
                    ) {
                        open_slot = Some(*slot);
                    }
                    if !editable {
                        ui.set_item_tooltip(NEEDS_A_LOADOUT);
                    }
                }
                None => {
                    let _off = ui.begin_disabled_with_cond(true);
                    ui.button_with_size(
                        equipment_spacer_id(row_i, col),
                        [cell_w, scale_px(ui, 42.0)],
                    );
                }
            }
        }
    }
    if let Some(slot) = open_slot {
        session.loadouts_search_slot = Some(slot);
        session.loadouts_search_supply = None;
        session.loadouts_search.clear();
        ui.open_popup(SEARCH_POPUP);
    }
}

fn draw_supplies(ui: &Ui, session: &mut Session) {
    let mut remove = None;
    let mut open_supply = None;
    let mut edited = false;
    let editable = has_draft(session);
    let count = session
        .loadouts
        .draft()
        .map_or(0, |draft| draft.carry.len());
    if session.loadouts_qty_bufs.len() != count {
        resync_qty_bufs(session);
    }
    for i in 0..count {
        let (opened, removed) = supply_row(ui, session, i, &mut edited);
        if opened {
            open_supply = Some(i);
        }
        if removed {
            remove = Some(i);
        }
    }
    if let Some(i) = remove {
        remove_supply(session, i);
        edited = true;
    }
    if add_supply_block(ui, session, editable) {
        edited = true;
    }
    if edited {
        submit_row(
            session,
            OperatorCommand::EditLoadoutDraft(LoadoutField::Supplies),
            Targets::Application,
        );
    }
    if let Some(i) = open_supply {
        session.loadouts_search_supply = Some(i);
        session.loadouts_search_slot = None;
        session.loadouts_search.clear();
        ui.open_popup(SEARCH_POPUP);
    }
}

/// One supply row: its item button, quantity buffer and remove button.
/// Returns `(opened, removed)`: the item button opened the search, or the
/// remove button was clicked; `edited` records a committed quantity change.
fn supply_row(ui: &Ui, session: &mut Session, i: usize, edited: &mut bool) -> (bool, bool) {
    let item = session
        .loadouts
        .draft()
        .map(|draft| draft.carry[i].item.clone())
        .unwrap_or_default();
    let mut open = false;
    if ui.button_with_size(
        format!("{item}##supply-item-{i}"),
        [scale_px(ui, 220.0), 0.0],
    ) {
        open = true;
    }
    ui.same_line();
    if session.loadouts_qty_bufs.len() <= i {
        resync_qty_bufs(session);
    }
    let qty_buf = session
        .loadouts_qty_bufs
        .get_mut(i)
        .expect("qty bufs resynced");
    ui.set_next_item_width(scale_px(ui, 72.0));
    if ui.input_text(format!("##supply-qty-{i}"), qty_buf).build() {
        // Keep the typed buffer; only positive parses commit.
        if let Some(entry) = session
            .loadouts
            .draft_mut()
            .and_then(|draft| draft.carry.get_mut(i))
        {
            let typed = apply_qty_text(qty_buf, entry.qty);
            if typed != entry.qty {
                entry.qty = typed;
                *edited = true;
            }
        }
    }
    ui.same_line();
    let mut removed = false;
    if ui.button(format!("Remove##supply-{i}")) {
        removed = true;
    }
    (open, removed)
}

/// Remove supply row `i` from the draft and its quantity buffer.
fn remove_supply(session: &mut Session, i: usize) {
    if let Some(draft) = session.loadouts.draft_mut() {
        if i < draft.carry.len() {
            draft.carry.remove(i);
        }
    }
    if i < session.loadouts_qty_bufs.len() {
        session.loadouts_qty_bufs.remove(i);
    }
}

/// The disabled-aware Add supply button; returns `true` when a row was
/// added.
fn add_supply_block(ui: &Ui, session: &mut Session, editable: bool) -> bool {
    let mut added = false;
    {
        let _off = (!editable).then(|| ui.begin_disabled());
        if ui.button("Add supply") {
            // Disabled without a draft, so a click always has one.
            if let Some(draft) = session.loadouts.draft_mut() {
                draft.carry.push(CarryEntry::new("Lobster", 1));
                session.loadouts_qty_bufs.push("1".into());
                added = true;
            }
        }
        if !editable {
            ui.set_item_tooltip(NEEDS_A_LOADOUT);
        }
    }
    added
}

fn search_popup(ui: &Ui, session: &mut Session) {
    ui.popup(SEARCH_POPUP, || {
        let heading = if let Some(slot) = session.loadouts_search_slot {
            format!("Search {} items", worn_slot_label(slot))
        } else {
            "Search items".into()
        };
        ui.text(heading);
        ui.set_next_item_width(scale_px(ui, 460.0));
        ui.input_text("##loadout-search", &mut session.loadouts_search)
            .build();
        refresh_search_cache(ui, session);
        if session.selected_game_data().is_none() {
            no_catalog_block(ui, session);
        } else if session.loadouts_search_hits.is_empty() {
            ui.text_disabled("No matches.");
        }
        let picked = search_hit_rows(ui, session);
        if let Some((name, _)) = picked {
            apply_picked_item(session, name);
            ui.close_current_popup();
        }
        if let Some(slot) = session.loadouts_search_slot {
            if ui.button("Clear slot") {
                assign_slot(session, slot, None);
                ui.close_current_popup();
            }
        }
        if ui.button("Close") {
            ui.close_current_popup();
        }
    });
}

/// Re-run the item search when the query, slot or game data changed, and
/// keep the picker rows in step with the hits.
fn refresh_search_cache(ui: &Ui, session: &mut Session) {
    let data = session.selected_game_data();
    let data_key = data.as_ref().map(std::sync::Arc::downgrade);
    let cache_matches = session.loadouts_search_cache_key.as_ref().is_some_and(
        |(cached_data, cached_query, cached_slot)| {
            let same_data = match (cached_data, &data_key) {
                (Some(cached), Some(current)) => std::sync::Weak::ptr_eq(cached, current),
                (None, None) => true,
                _ => false,
            };
            same_data
                && cached_query == &session.loadouts_search
                && *cached_slot == session.loadouts_search_slot
        },
    );
    if cache_matches {
        session
            .loadouts_picker_rows
            .ensure(ui, &session.loadouts_search_hits);
        return;
    }
    let hits = data
        .as_ref()
        .map(|data| {
            if let Some(slot) = session.loadouts_search_slot {
                data.search_slot_items(slot.id(), &session.loadouts_search, SEARCH_LIMIT)
            } else {
                data.search_named_items(&session.loadouts_search, SEARCH_LIMIT)
            }
        })
        .unwrap_or_default();
    session.loadouts_search_cache_key = Some((
        data_key,
        session.loadouts_search.clone(),
        session.loadouts_search_slot,
    ));
    session.loadouts_search_hits = hits;
    session.loadouts_picker_rows.invalidate();
    session
        .loadouts_picker_rows
        .ensure(ui, &session.loadouts_search_hits);
}

/// The catalog-unavailable notice and the manual-name button.
fn no_catalog_block(ui: &Ui, session: &mut Session) {
    ui.text_wrapped(
        "Item catalog is unavailable for this profile's cache identity. Enter an exact item display name above, then use it below. Bind a profile whose cache matches the generated facts to enable search.",
    );
    let can_use = !session.loadouts_search.trim().is_empty();
    {
        let _off = ui.begin_disabled_with_cond(!can_use);
        if ui.button("Use entered name")
            && apply_manual_item_name(session, &session.loadouts_search.clone())
        {
            ui.close_current_popup();
        }
    }
}

/// The shared name-hit rows; the fixed Loadouts width is unchanged, while
/// strings and text measurements are cached. Returns the picked hit.
fn search_hit_rows(ui: &Ui, session: &mut Session) -> Option<(String, i32)> {
    let hits = &session.loadouts_search_hits;
    let picked_row: Option<usize> = ui
        .child_window("##loadout-search-hits")
        .size([scale_px(ui, 460.0), scale_px(ui, 180.0)])
        .build(ui, || {
            crate::name_picker::draw_hit_rows(ui, hits, &mut session.loadouts_picker_rows, None)
        })
        .flatten();
    if let Some(row) = picked_row {
        if let Some(hit) = hits.get(row) {
            return Some((hit.name.clone(), hit.id));
        }
    }
    None
}

/// Apply a picked hit to the slot or supply row the search opened from.
fn apply_picked_item(session: &mut Session, name: String) {
    if let Some(slot) = session.loadouts_search_slot {
        assign_slot(session, slot, Some(name));
    } else if let Some(index) = session.loadouts_search_supply {
        set_supply_item(session, index, name);
    }
}
