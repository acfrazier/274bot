//! The Browse window: the refusal banner, the JS catalog-refresh and
//! transpile/failure sections, the category-chip strip, the filter box and the
//! card list, plus the window shell and its spawn placement.

use super::super::*;
use super::cards::browse_card_grid;
use super::categories::script_category_chips;

/// The full diagnostic of the last refused File Load (source path, line and column, reason,
/// migration example). The banner holds only its first line; this is the detail surface.
#[cfg(any(feature = "js", feature = "luau"))]
pub(crate) fn load_refusal_detail(ui: &Ui, session: &Session) {
    let Some(refusal) = session.scripts.latest_load_refusal() else {
        return;
    };
    ui.text_colored(ERROR, "The last Load was refused");
    ui.text_wrapped(refusal.copyable_text());
    ui.spacing();
}

/// The JS catalog-refresh controls: Refresh / Confirm, Cancel while a reload is
/// pending, and the deferred Import once the catalog write settles.
#[cfg(feature = "js")]
fn catalog_refresh_section(ui: &Ui, session: &mut Session) {
    let w = ui.content_region_avail()[0];
    let pending = session.reload_validation_pending();
    let label = if pending {
        "Refreshing catalog…"
    } else if session.scripts.catalog_refresh_confirm() {
        "Confirm catalog reload"
    } else {
        "Refresh catalog"
    };
    {
        let _pending = pending.then(|| ui.begin_disabled());
        if ui.button_with_size(label, [w, 0.0]) {
            session.begin_refresh_catalog();
        }
    }
    if (session.scripts.catalog_refresh_confirm() || pending)
        && ui.button_with_size("Cancel reload", [w, 0.0])
    {
        session.cancel_reload();
    }
    ui.spacing();
    if matches!(session.scripts.catalog_import_deferred(), Ok(true)) {
        if ui.button_with_size("Import catalog…", [w, 0.0]) {
            session.open_rs2b0t_catalog_picker(false);
        }
        ui.spacing();
    }
}

/// The JS "Transpile all" row (with the in-flight card's progress line) and the
/// collapsed list of named load failures.
#[cfg(feature = "js")]
fn transpile_failures_section(ui: &Ui, session: &mut Session) {
    let busy = session.transpile_front().is_some();
    let need = session.scripts.cards_needing_transpile().len();
    if need > 0 || busy {
        let w = ui.content_region_avail()[0];
        let _off = busy.then(|| ui.begin_disabled());
        if ui.button_with_size("Transpile all", [w, 0.0]) {
            session.queue_transpile_all();
        }
        drop(_off);
        if busy {
            if let Some((source, name)) = session.transpile_front() {
                if let Some(line) = card_transpile_label(
                    Some((source, name)),
                    source,
                    name,
                    session.transpile_progress().0,
                    session.transpile_progress().1,
                ) {
                    ui.text_disabled(line);
                }
            }
        }
        ui.spacing();
    }
    let named_failures = session.scripts.named_failure_output();
    if !named_failures.is_empty() {
        // Collapsed by default: the list is long (dim catalog cards are
        // expected misses) and pushes the script browser off screen.
        let red = ui.push_style_color(StyleColor::Text, ERROR);
        let open = ui.collapsing_header(
            format!(
                "{} failed###script-failures",
                session.scripts.load_failure_count()
            ),
            TreeNodeFlags::NONE,
        );
        red.pop();
        if open {
            if ui.button("Copy failures") {
                if let Ok(mut clip) = arboard::Clipboard::new() {
                    let _ = clip.set_text(&named_failures);
                }
            }
            ui.text_wrapped(&named_failures);
        }
        ui.spacing();
    }
}

/// One category group's card grid inside the list: the group heading (only when
/// no category filter is active) and the grid. Returns the picked selection, if
/// any. `any` reports whether at least one group was drawn.
fn browse_card_group(
    ui: &Ui,
    session: &Session,
    cat: &str,
    cards: &[(BrowseCard<'_>, bool)],
    filter: Option<&str>,
) -> (Option<ScriptChoice>, bool) {
    if filter.is_some_and(|f| f != cat) {
        return (None, false);
    }
    let group: Vec<&(BrowseCard<'_>, bool)> = cards
        .iter()
        .filter(|(c, _)| display_category((*c).category()) == cat)
        .collect();
    if group.is_empty() {
        return (None, false);
    }
    if filter.is_none() {
        ui.text_disabled(cat);
    }
    (browse_card_grid(ui, session, &group), true)
}

/// The distinct categories present among the browse cards, in first-seen order.
fn present_categories(session: &Session) -> Vec<String> {
    let mut present = Vec::new();
    for card in session.scripts.browse_cards() {
        let cat = display_category(card.category()).to_string();
        if !present.iter().any(|known| known == &cat) {
            present.push(cat);
        }
    }
    present
}

/// The list's empty-state notice: "no scripts" when the vault has none, or
/// "no scripts match the filter" when a filter hid them all.
fn empty_list_notice(ui: &Ui, session: &Session, any: bool) {
    if !any && session.browse_text_filter.trim().is_empty() {
        ui.text_disabled("no scripts — Browse is empty");
    } else if !any {
        ui.text_disabled("no scripts match the filter");
    }
}

fn browse_window_body(ui: &Ui, session: &mut Session) {
    #[cfg(any(feature = "js", feature = "luau"))]
    load_refusal_detail(ui, session);
    #[cfg(feature = "js")]
    catalog_refresh_section(ui, session);
    let present = present_categories(session);
    // The chips show the saved order with every other present category after
    // it. Only a drop (`category_chip_dnd`) saves an order: a frame never
    // does, so a failed save is never written again without a new drop.
    let order = resolve_category_order(&session.ui.script_category_order, &present);
    if !order.is_empty() {
        script_category_chips(ui, session, &order);
        ui.spacing();
    }
    #[cfg(feature = "js")]
    transpile_failures_section(ui, session);
    ui.set_next_item_width(-1.0);
    ui.input_text("##browse-filter", &mut session.browse_text_filter)
        .hint("Filter: name, description, category, tag")
        .build();
    let cards: Vec<(BrowseCard<'_>, bool)> = session
        .scripts
        .browse_cards_marked()
        .filter(|(card, _)| card.matches_filter(&session.browse_text_filter))
        .collect();
    let mut picked = None;
    ui.child_window("##script-list")
        .size([0.0, ui.content_region_avail()[1].max(scale_px(ui, 80.0))])
        .build(ui, || {
            let filter = session.browse_category_filter.clone();
            let mut any = false;
            for cat in &order {
                let (group_pick, drawn) =
                    browse_card_group(ui, session, cat, &cards, filter.as_deref());
                any |= drawn;
                picked = group_pick.or(picked.take());
            }
            empty_list_notice(ui, session, any);
        });
    if let Some(selection) = picked {
        session.select_script_selection(selection);
    }
}

fn overlay_right_strip(ui: &Ui, session: &Session) -> f32 {
    let rail = if session.multibox && !session.wall.grid {
        RAIL_W
    } else {
        0.0
    };
    scale_px(ui, PANEL_WIDTH + rail)
}

pub(crate) fn overlay_spawn_pos(ui: &Ui, session: &Session, win: [f32; 2]) -> [f32; 2] {
    let vp = ui.main_viewport();
    overlay_first_pos(vp.pos(), vp.size(), overlay_right_strip(ui, session), win)
}

/// Browse picker: script cards with category tabs. Non-modal, like Nav config. FirstUseEver
/// sits over the game pane so it does not spawn as a Game tab.
pub(crate) fn browse_window(ui: &Ui, session: &mut Session) {
    if session.script_browse_open {
        let mut open = true;
        let size = scale_size(ui, [SCRIPTS_FIRST_W, SCRIPTS_FIRST_H]);
        let pos = overlay_spawn_pos(ui, session, size);
        focus_if_requested(ui, session, PanelWindow::Browse);
        ui.window(PanelWindow::Browse.title())
            .opened(&mut open)
            .flags(WindowFlags::NO_COLLAPSE | WindowFlags::NO_SCROLLBAR)
            .position(pos, Condition::FirstUseEver)
            .size(size, Condition::FirstUseEver)
            .build(|| browse_window_body(ui, session));
        session.script_browse_open = open;
    }
    // A newly opened picker must appear above the Browse window that requested it.
    #[cfg(any(feature = "js", feature = "luau"))]
    file_dialog_windows(ui, session);
}
