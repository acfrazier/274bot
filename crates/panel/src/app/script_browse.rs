//! Script section of the side panel and the script browse window.

use super::*;

#[cfg(any(feature = "js", feature = "luau"))]
fn load_script_tooltip(session: &Session) -> &'static str {
    match (
        cfg!(feature = "js"),
        frontend_core::luau_prefs::enabled(&session.preferences),
    ) {
        (true, true) => "load a JavaScript, TypeScript, or Luau script file",
        (true, false) => "load an out-of-tree JS bot file (native tick or defineBot)",
        (false, true) => "load an out-of-tree Luau script file",
        (false, false) => "load an out-of-tree script file",
    }
}

/// Script controls with the rs2b0t disable rules. `active` = Running|Paused|Stopping: Start and
/// Browse are disabled while a script holds the slot; Pause/Resume only while Running or Paused;
/// Stop only while active and not already Stopping. JS builds add Reload; JS/Luau add Load.
pub(super) fn script_section(ui: &Ui, session: &mut Session) {
    if !section_open(ui, session, "script") {
        return;
    }
    let state = session.focused_script_state();
    let active = script_active(state);
    let paused = state == ScriptRunState::Paused;

    let name = session
        .script_sel
        .as_ref()
        .map(|sel| {
            session
                .scripts
                .browse_card(sel)
                .map(|card| card.display_name().to_owned())
                .unwrap_or_else(|| sel.label().to_owned())
        })
        .unwrap_or_else(|| "(none)".to_string());
    ui.text_colored(ACCENT, name);
    if let Some(sel) = &session.script_sel {
        ui.set_item_tooltip(sel.label());
    }
    if session.heading_is_pending() {
        ui.same_line();
        ui.text_disabled("(pending)");
    }
    #[cfg(feature = "js")]
    if let (Some((source, sel_name)), Some(front)) = (
        session
            .script_sel
            .as_ref()
            .and_then(ScriptChoice::loaded_card),
        session.transpile_front(),
    ) {
        if let Some(line) = card_transpile_label(
            Some(front),
            source,
            sel_name,
            session.transpile_progress().0,
            session.transpile_progress().1,
        ) {
            ui.same_line();
            ui.text_disabled(line);
        }
    }
    script_parameter_draft_recovery(ui, session);
    let avail = ui.content_region_avail()[0];
    #[cfg(any(feature = "js", feature = "luau"))]
    let (w, stack) = scaled_button_row_layout(ui, avail, if cfg!(feature = "js") { 3 } else { 2 });
    #[cfg(not(any(feature = "js", feature = "luau")))]
    let (w, _stack) = scaled_button_row_layout(ui, avail, 1);
    {
        let _browse = if active {
            Some(ui.begin_disabled())
        } else {
            None
        };
        if ui.button_with_size("Browse…", [w, 0.0]) {
            session.open_window(PanelWindow::Browse);
            #[cfg(feature = "js")]
            session.on_script_browse_open();
        }
        #[cfg(any(feature = "js", feature = "luau"))]
        ui.set_item_tooltip("pick a compiled or loaded script");
        #[cfg(not(any(feature = "js", feature = "luau")))]
        ui.set_item_tooltip("pick a compiled script");
    }
    #[cfg(any(feature = "js", feature = "luau"))]
    {
        if !stack {
            gap_line(ui);
        }
        {
            let _load = if active {
                Some(ui.begin_disabled())
            } else {
                None
            };
            if ui.button_with_size("Load", [w, 0.0]) {
                #[cfg(feature = "js")]
                session.fill_rs2b0t_cards_once();
                session.open_script_load_browser();
            }
            ui.set_item_tooltip(load_script_tooltip(session));
        }
    }
    #[cfg(feature = "js")]
    {
        if !stack {
            gap_line(ui);
        }
        let confirming = session.script_reload_confirmation_pending();
        let pending = session.reload_validation_pending();
        {
            let _pending = pending.then(|| ui.begin_disabled());
            let label = if pending {
                "Reloading…"
            } else if confirming {
                "Confirm"
            } else {
                "Reload"
            };
            if ui.button_with_size(label, [w, 0.0]) {
                session.begin_script_reload_clicked();
            }
        }
        ui.set_item_tooltip(if pending {
            "preparing and validating candidate script off the UI thread"
        } else if confirming {
            "confirm reload: restart listed running bots and stop listed paused bots"
        } else {
            "hash source and supported siblings; unchanged skips transpile"
        });
        if (confirming || pending) && ui.button_with_size("Cancel reload", [avail, 0.0]) {
            session.cancel_reload();
        }
    }
    quester_start_zone_disclosure(ui, session, active);
    let (sw, sstack) = scaled_button_row_layout(ui, ui.content_region_avail()[0], SCRIPT_ROW.len());
    {
        let _start = if active {
            Some(ui.begin_disabled())
        } else {
            None
        };
        if ui.button_with_size("Start", [sw, 0.0]) {
            session.script_start_selected();
        }
    }
    if !sstack {
        gap_line(ui);
    }
    {
        let _pause = if script_pause_enabled(state) {
            None
        } else {
            Some(ui.begin_disabled())
        };
        if ui.button_with_size(if paused { "Resume" } else { "Pause" }, [sw, 0.0]) {
            session.script_toggle_pause();
        }
    }
    if !sstack {
        gap_line(ui);
    }
    {
        let queued = session
            .core
            .selected()
            .is_some_and(|name| session.scripts.start_waiting(name));
        let _stop = if script_stop_enabled(state) || queued {
            None
        } else {
            Some(ui.begin_disabled())
        };
        if ui.button_with_size("Stop", [sw, 0.0]) {
            session.script_stop();
        }
    }
    let native = session
        .core
        .fleet_view()
        .detail()
        .and_then(|detail| detail.native_status());
    let status = frontend_core::views::script_status_label(state, native);
    if let Some(native) = native {
        kv_row(ui, "status", status);
        if let Some(reason) = frontend_core::views::script_status_reason(native) {
            ui.text_wrapped(reason.as_str());
            full_reason(ui, reason, "script-reason");
        }
        for (label, value) in frontend_core::views::script_status_rows(native) {
            kv_row(ui, label, value);
        }
    } else {
        match session.focused_script_last_error() {
            Some(err) => kv_row(
                ui,
                "status",
                &format!("{status}: {}", frontend_core::notice_line(&err)),
            ),
            None => kv_row(ui, "status", status),
        }
    }
    if let Some(reason) = session
        .core
        .fleet_view()
        .detail()
        .and_then(|detail| detail.walk_risk())
    {
        kv_row(ui, "Walk risk", reason);
    }
}

fn quester_start_zone_disclosure(ui: &Ui, session: &mut Session, active: bool) {
    let selected = session
        .script_sel
        .as_ref()
        .and_then(ScriptChoice::compiled_id)
        == Some(frontend_core::scripts::CompiledCardId::QUESTER);
    if !selected {
        session.scripts.clear_quester_start_zones();
        return;
    }
    if active {
        return;
    }
    let profile = session.core.selected();
    session
        .scripts
        .refresh_quester_start_zones(&session.core, profile);
    ui.spacing();
    ui.separator();
    ui.text_colored(ACCENT, frontend_core::scripts::START_ZONE_SCOPE_TITLE);
    match session.scripts.quester_start_zone_view() {
        Some(Ok(zones)) => {
            if let Some(warning) = zones.unqualified_warning() {
                let _color = ui.push_style_color(StyleColor::Text, WARN);
                ui.text_wrapped(warning);
            }
            ui.text_wrapped(zones.notice());
            if !zones.is_empty() {
                ui.text_disabled(frontend_core::scripts::START_ZONE_PANEL_SCROLL_HINT);
                for scope in &zones.scopes {
                    ui.text_colored(ACCENT, scope.display_label.as_str());
                    for zone in &scope.zones {
                        ui.text_wrapped(zone.display_label.as_str());
                        ui.text_disabled("Guide reason:");
                        ui.text_wrapped(zone.reason.as_str());
                    }
                }
            }
        }
        Some(Err(reason)) => {
            ui.text_wrapped(frontend_core::scripts::START_ZONE_UNAVAILABLE_NOTICE);
            ui.text_wrapped(reason);
        }
        None => {}
    }
}

fn category_key(cat: &str) -> [u8; 32] {
    let mut a = [0u8; 32];
    let b = cat.as_bytes();
    let n = b.len().min(31);
    a[..n].copy_from_slice(&b[..n]);
    a
}

fn category_from_key(a: [u8; 32]) -> Option<String> {
    let n = a.iter().position(|&c| c == 0).unwrap_or(32);
    std::str::from_utf8(&a[..n]).ok().map(str::to_string)
}

fn card_categories(cards: &[BrowseCard<'_>]) -> Vec<String> {
    let mut out = Vec::new();
    for card in cards {
        let cat = display_category((*card).category()).to_string();
        if !out.iter().any(|c| c == &cat) {
            out.push(cat);
        }
    }
    out
}

fn script_category_chips(ui: &Ui, session: &mut Session, order: &[String]) {
    let avail = ui.content_region_avail()[0];
    let style = ui.clone_style();
    let gap = style.item_spacing()[0];
    let mut pad = chip_frame_padding(style.frame_padding());
    pad[1] = pad[1].max(scale_px(ui, script_picker::CHIP_PAD_Y));
    let _pad = ui.push_style_var(StyleVar::FramePadding(pad));
    let _border_sz = ui.push_style_var(StyleVar::FrameBorderSize(scale_px(ui, 1.0)));
    let _border = ui.push_style_color(StyleColor::Border, ACCENT);
    let mut used = 0.0;
    let all_selected = session.browse_category_filter.is_none();
    let labels: Vec<(String, Option<String>, bool)> =
        std::iter::once(("All".to_string(), None, all_selected))
            .chain(order.iter().map(|cat| {
                (
                    cat.clone(),
                    Some(cat.clone()),
                    session.browse_category_filter.as_deref() == Some(cat.as_str()),
                )
            }))
            .collect();
    for (label, cat, selected) in labels {
        let chip_w = ui.calc_text_size(&label)[0] + pad[0] * 2.0;
        if chip_wraps(used, chip_w, gap, avail) {
            used = 0.0;
        } else if used > 0.0 {
            ui.same_line_with_spacing(0.0, gap);
        }
        let _b = selected.then(|| ui.push_style_color(StyleColor::Button, ACCENT));
        let _h = selected.then(|| ui.push_style_color(StyleColor::ButtonHovered, ACCENT_HOVER));
        let _a = selected.then(|| ui.push_style_color(StyleColor::ButtonActive, ACCENT));
        let _t = ui.push_style_color(StyleColor::Text, chip_text_color(selected));
        if ui.button(&label) {
            session.browse_category_filter.clone_from(&cat);
        }
        if let Some(cat) = cat.as_deref() {
            category_chip_dnd(ui, session, cat);
        }
        used = if used == 0.0 {
            chip_w
        } else {
            used + gap + chip_w
        };
    }
    panel_member_feedback_line(ui, session, &["script_category_order"]);
}

fn category_chip_dnd(ui: &Ui, session: &mut Session, cat: &str) {
    if let Some(_tip) = ui
        .drag_drop_source_config("274bot-script-cat")
        .begin_payload(category_key(cat))
    {
        ui.text(cat);
    }
    if let Some(tgt) = ui.drag_drop_target() {
        if let Some(Ok(p)) =
            tgt.accept_payload::<[u8; 32], _>("274bot-script-cat", DragDropTargetFlags::NONE)
        {
            if p.delivery {
                if let Some(from) = category_from_key(p.data) {
                    reorder_category(session, &from, cat);
                }
            }
        }
    }
}

/// Move script category `from` onto `onto` in the Browse order. The view
/// takes the new order before its save is submitted, so a save that fails
/// at once (a refused store) puts the saved order back with its reason.
fn reorder_category(session: &mut Session, from: &str, onto: &str) {
    let cards: Vec<_> = session.scripts.browse_cards().collect();
    let present = card_categories(&cards);
    let mut order = resolve_category_order(&session.ui.script_category_order, &present);
    move_category(&mut order, from, onto);
    session.ui.script_category_order.clone_from(&order);
    let _ = session.persist_panel_serializable(&["script_category_order"], &order);
}

fn browse_script_card(
    ui: &Ui,
    session: &Session,
    card: BrowseCard<'_>,
    shared_name: bool,
    w: f32,
) -> Option<ScriptChoice> {
    let selection = card.selection();
    let selected = session.script_sel.as_ref() == Some(&selection);
    let id = match card.compiled_id() {
        Some(id) => format!("##scard-compiled-{}", id.as_str()),
        None => format!("##scard-{}", card.identity_id()),
    };
    let _border = selected.then(|| ui.push_style_color(StyleColor::Border, ACCENT));
    ui.child_window(&id)
        .size([w, 0.0])
        .border(true)
        .child_flags(ChildFlags::BORDERS | ChildFlags::AUTO_RESIZE_Y)
        .flags(WindowFlags::NO_SCROLLBAR)
        .build(ui, || {
            let inner = ui.content_region_avail()[0].max(1.0);
            let row_h = ui.text_line_height_with_spacing();
            let origin = ui.cursor_screen_pos();
            let badge = card_kind_source(card.kind(), card.source());
            let badge_w = ui.calc_text_size(&badge)[0];
            let gap = ui.clone_style().item_spacing()[0];
            let title_w = title_clip_width(inner, badge_w, gap);
            let badges_below = title_w < scale_px(ui, 32.0);
            #[cfg(feature = "js")]
            let status = card.status_with_details(selected);
            #[cfg(feature = "js")]
            let title_color = if status.as_ref().is_some_and(|status| status.blocks_start()) {
                TEXT_DIM
            } else {
                ACCENT
            };
            #[cfg(not(feature = "js"))]
            let title_color = ACCENT;
            if badges_below {
                {
                    let _clip =
                        ui.push_clip_rect(origin, [origin[0] + inner, origin[1] + row_h], true);
                    ui.text_colored(title_color, card.display_name());
                }
                let badge_origin = [origin[0], origin[1] + row_h];
                ui.set_cursor_screen_pos(badge_origin);
                {
                    let _clip = ui.push_clip_rect(
                        badge_origin,
                        [badge_origin[0] + inner, badge_origin[1] + row_h],
                        true,
                    );
                    ui.text_disabled(&badge);
                }
            } else {
                {
                    let _clip =
                        ui.push_clip_rect(origin, [origin[0] + title_w, origin[1] + row_h], true);
                    ui.text_colored(title_color, card.display_name());
                }
                let badge_origin = [origin[0] + title_w + gap, origin[1]];
                ui.set_cursor_screen_pos(badge_origin);
                {
                    let _clip = ui.push_clip_rect(
                        badge_origin,
                        [origin[0] + inner, origin[1] + row_h],
                        true,
                    );
                    ui.text_disabled(&badge);
                }
            }
            #[cfg(feature = "js")]
            if let Some(loaded) = card.loaded() {
                if let Some(front) = session.transpile_front() {
                    if let Some(line) = card_transpile_label(
                        Some(front),
                        loaded.source(),
                        &loaded.identity_id(),
                        session.transpile_progress().0,
                        session.transpile_progress().1,
                    ) {
                        let _dim = ui.push_style_color(StyleColor::Text, TEXT_DIM);
                        ui.text_disabled(line);
                    }
                }
                if let Some(status) = &status {
                    let color = if status.is_error() {
                        ERROR
                    } else if status.is_verified() {
                        GREEN
                    } else {
                        WARN
                    };
                    let _color = ui.push_style_color(StyleColor::Text, color);
                    ui.text_wrapped(status.line());
                    if let Some(tip) = status.tooltip() {
                        ui.set_item_tooltip(tip);
                    }
                    if let Some(detail) = status.detail() {
                        ui.text_wrapped(detail);
                    }
                }
            }
            if !card.description().is_empty() {
                let _wrap = ui.push_text_wrap_pos(0.0);
                let line_h = ui.text_line_height();
                let full = ui.calc_text_size_with_opts(card.description(), false, inner)[1];
                let h = card_desc_height(line_h, selected, full).max(1.0);
                if selected || h + 0.5 >= full {
                    ui.text_wrapped(card.description());
                } else {
                    ui.child_window("##desc")
                        .size([inner, h])
                        .flags(WindowFlags::NO_SCROLLBAR | WindowFlags::NO_SCROLL_WITH_MOUSE)
                        .build(ui, || {
                            ui.text_wrapped(card.description());
                        });
                }
            }
            if let Some(tags) = card.tags().filter(|tags| !tags.is_empty()) {
                let _dim = ui.push_style_color(StyleColor::Text, TEXT_DIM);
                let _wrap = ui.push_text_wrap_pos(0.0);
                ui.text_wrapped(tags.join(", "));
            }
            // The selected card shows every detail row. A card sharing its name with another shows
            // where it came from, so the pair can be told apart. Capabilities are information only.
            if selected {
                let _dim = ui.push_style_color(StyleColor::Text, TEXT_DIM);
                let _wrap = ui.push_text_wrap_pos(0.0);
                for line in card.details().lines() {
                    ui.text_wrapped(&line);
                }
            } else if shared_name {
                let _dim = ui.push_style_color(StyleColor::Text, TEXT_DIM);
                let _wrap = ui.push_text_wrap_pos(0.0);
                ui.text_wrapped(card.provenance());
            }
        });
    let min = ui.item_rect_min();
    let max = ui.item_rect_max();
    card_rect_activated(
        ui.is_mouse_hovering_rect(min, max),
        ui.is_mouse_released(MouseButton::Left),
        ui.is_mouse_dragging_with_threshold(MouseButton::Left, scale_px(ui, 5.0)),
    )
    .then_some(selection)
}

fn browse_card_grid(
    ui: &Ui,
    session: &Session,
    cards: &[&(BrowseCard<'_>, bool)],
) -> Option<ScriptChoice> {
    let avail = ui.content_region_avail()[0];
    let scale = ui_scale(ui);
    let cols = card_columns(avail / scale, CARD_MIN_W, CARD_GAP);
    let w = card_width(avail / scale, cols, CARD_GAP) * scale;
    let mut selected = None;
    for (i, (card, shared_name)) in cards.iter().map(|pair| (&pair.0, pair.1)).enumerate() {
        if i > 0 && i % cols != 0 {
            ui.same_line_with_spacing(0.0, scale_px(ui, CARD_GAP));
        }
        selected = browse_script_card(ui, session, *card, shared_name, w).or(selected);
    }
    selected
}

/// The full diagnostic of the last refused File Load (source path, line and column, reason,
/// migration example). The banner holds only its first line; this is the detail surface.
#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn load_refusal_detail(ui: &Ui, session: &Session) {
    let Some(refusal) = session.scripts.latest_load_refusal() else {
        return;
    };
    ui.text_colored(ERROR, "The last Load was refused");
    ui.text_wrapped(refusal.copyable_text());
    ui.spacing();
}

fn browse_window_body(ui: &Ui, session: &mut Session) {
    #[cfg(any(feature = "js", feature = "luau"))]
    load_refusal_detail(ui, session);
    #[cfg(feature = "js")]
    {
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
    let mut present = Vec::new();
    for card in session.scripts.browse_cards() {
        let cat = display_category(card.category()).to_string();
        if !present.iter().any(|known| known == &cat) {
            present.push(cat);
        }
    }
    // The chips show the saved order with every other present category after
    // it. Only a drop (`category_chip_dnd`) saves an order: a frame never
    // does, so a failed save is never written again without a new drop.
    let order = resolve_category_order(&session.ui.script_category_order, &present);
    if !order.is_empty() {
        script_category_chips(ui, session, &order);
        ui.spacing();
    }
    #[cfg(feature = "js")]
    {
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
                if filter.as_deref().is_some_and(|f| f != cat.as_str()) {
                    continue;
                }
                let group: Vec<&(BrowseCard<'_>, bool)> = cards
                    .iter()
                    .filter(|(c, _)| display_category((*c).category()) == cat.as_str())
                    .collect();
                if group.is_empty() {
                    continue;
                }
                any = true;
                if filter.is_none() {
                    ui.text_disabled(cat);
                }
                picked = browse_card_grid(ui, session, &group).or(picked.take());
            }
            if !any && session.browse_text_filter.trim().is_empty() {
                ui.text_disabled("no scripts — Browse is empty");
            } else if !any {
                ui.text_disabled("no scripts match the filter");
            }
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

pub(super) fn overlay_spawn_pos(ui: &Ui, session: &Session, win: [f32; 2]) -> [f32; 2] {
    let vp = ui.main_viewport();
    overlay_first_pos(vp.pos(), vp.size(), overlay_right_strip(ui, session), win)
}

/// Browse picker: script cards with category tabs. Non-modal, like Nav config. FirstUseEver
/// sits over the game pane so it does not spawn as a Game tab.
pub(super) fn browse_window(ui: &Ui, session: &mut Session) {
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
