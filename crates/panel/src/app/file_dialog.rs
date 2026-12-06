//! Script file-open dialog.

use super::*;

#[cfg(any(feature = "js", feature = "luau"))]
fn persist_dialog_cwd(session: &mut Session, mode: DialogMode) {
    match mode {
        DialogMode::File => {
            session.ui.script_load_last_dir = Some(session.script_load_dir.clone());
        }
        #[cfg(feature = "js")]
        DialogMode::Folder => {
            session.ui.script_catalog_last_dir = Some(session.rs2b0t_catalog_dir.clone());
        }
    }
    if session.persist_ui {
        match mode {
            DialogMode::File => {
                let path = session.script_load_dir.clone();
                let _ = session.persist_panel_serializable(&["script_load_last_dir"], &path);
            }
            #[cfg(feature = "js")]
            DialogMode::Folder => {
                let path = session.rs2b0t_catalog_dir.clone();
                let _ = session.persist_panel_serializable(&["script_catalog_last_dir"], &path);
            }
        }
    }
}

#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn file_dialog_windows(ui: &Ui, session: &mut Session) {
    let size = scale_size(ui, [FILE_DIALOG_FIRST_W, FILE_DIALOG_FIRST_H]);
    let pos = overlay_spawn_pos(ui, session, size);
    if session.script_load_open {
        let mut open = true;
        focus_if_requested(ui, session, PanelWindow::LoadScript);
        ui.window(PanelWindow::LoadScript.title())
            .opened(&mut open)
            .flags(WindowFlags::NO_COLLAPSE)
            .position(pos, Condition::FirstUseEver)
            .size(size, Condition::FirstUseEver)
            .build(|| file_dialog_body(ui, session, DialogMode::File));
        session.script_load_open &= open;
    }
    #[cfg(feature = "js")]
    if session.rs2b0t_catalog_open {
        let mut open = true;
        focus_if_requested(ui, session, PanelWindow::ImportCatalog);
        ui.window(PanelWindow::ImportCatalog.title())
            .opened(&mut open)
            .flags(WindowFlags::NO_COLLAPSE)
            .position(pos, Condition::FirstUseEver)
            .size(size, Condition::FirstUseEver)
            .build(|| file_dialog_body(ui, session, DialogMode::Folder));
        session.rs2b0t_catalog_open &= open;
    }
}

#[cfg(any(feature = "js", feature = "luau"))]
fn file_dialog_body(ui: &Ui, session: &mut Session, mode: DialogMode) {
    dialog_header(ui, session, mode);
    if matches!(mode, DialogMode::File) {
        load_refusal_detail(ui, session);
    }
    panel_member_feedback_line(
        ui,
        session,
        &[match mode {
            DialogMode::File => "script_load_last_dir",
            #[cfg(feature = "js")]
            DialogMode::Folder => "script_catalog_last_dir",
        }],
    );
    ui.separator();
    let cwd = match mode {
        DialogMode::File => session.script_load_dir.clone(),
        #[cfg(feature = "js")]
        DialogMode::Folder => session.rs2b0t_catalog_dir.clone(),
    };
    let avail = ui.content_region_avail();
    let side_w = dialog_side_window(ui, session, mode, avail);
    ui.same_line();
    let main_w = (avail[0] - side_w - scale_px(ui, 8.0)).max(scale_px(ui, 80.0));
    let main_h = (avail[1] - scale_px(ui, 8.0)).max(scale_px(ui, 80.0));
    ui.child_window("##fd-main")
        .size([main_w, main_h])
        .build(ui, || dialog_main(ui, session, mode, &cwd));
}

#[cfg(any(feature = "js", feature = "luau"))]
/// The sidebar child window with its quick-jump places; returns its width so
/// the main pane can sit beside it.
fn dialog_side_window(ui: &Ui, session: &mut Session, mode: DialogMode, avail: [f32; 2]) -> f32 {
    let side_w = scale_px(ui, 150.0)
        .min(avail[0] * 0.28)
        .max(scale_px(ui, 120.0));
    let home = script_picker::file_browser_home();
    ui.child_window("##fd-side")
        .size([
            side_w,
            (avail[1] - scale_px(ui, 8.0)).max(scale_px(ui, 80.0)),
        ])
        .border(true)
        .build(ui, || dialog_sidebar(ui, session, mode, &home));
    side_w
}

#[cfg(any(feature = "js", feature = "luau"))]
/// The dialog's explanatory header line for the current mode.
fn dialog_header(ui: &Ui, session: &mut Session, mode: DialogMode) {
    match mode {
        DialogMode::File => {
            let luau_enabled = frontend_core::luau_prefs::enabled(&session.preferences);
            ui.text_wrapped(if cfg!(feature = "js") && luau_enabled {
                "Choose a JavaScript, TypeScript, or Luau file to load as a script."
            } else if cfg!(feature = "js") {
                "Choose a JavaScript or TypeScript file to load as a script."
            } else if luau_enabled {
                "Choose a Luau file to load as a script."
            } else {
                "Choose a script file to load as a script."
            })
        },
        #[cfg(feature = "js")]
        DialogMode::Folder if session.rs2b0t_catalog_defer_ok => ui.text_wrapped(
            "No script catalog is configured. Choose your rs2b0t folder to add its scripts to Browse, or choose Not now.",
        ),
        #[cfg(feature = "js")]
        DialogMode::Folder => ui.text_wrapped(
            "Choose the rs2b0t folder whose scripts you want to add to Browse.",
        ),
    }
}

#[cfg(any(feature = "js", feature = "luau"))]
/// The sidebar's quick-jump places; picking one repoints the dialog cwd.
fn dialog_sidebar(ui: &Ui, session: &mut Session, mode: DialogMode, home: &Path) {
    for place in script_picker::sidebar_places(home) {
        let label = format!("{}  {}", place.glyph, place.label);
        if ui.button_with_size(&label, [-1.0, 0.0]) {
            match mode {
                DialogMode::File => session.script_load_dir.clone_from(&place.path),
                #[cfg(feature = "js")]
                DialogMode::Folder => session.rs2b0t_catalog_dir.clone_from(&place.path),
            }
            persist_dialog_cwd(session, mode);
        }
    }
}

#[cfg(any(feature = "js", feature = "luau"))]
/// The main pane: breadcrumbs, search, sort controls, the row table and footer.
fn dialog_main(ui: &Ui, session: &mut Session, mode: DialogMode, cwd: &Path) {
    dialog_breadcrumbs(ui, session, mode, cwd);
    ui.input_text("##fd-search", &mut session.script_dialog_search)
        .hint("Search")
        .build();
    dialog_sort_buttons(ui, session);
    let mut rows = dialog_rows_sorted(session, mode, cwd);
    dialog_table(ui, session, mode, cwd, &mut rows);
    ui.spacing();
    dialog_footer(ui, session, mode, cwd, &rows);
}

#[cfg(any(feature = "js", feature = "luau"))]
/// The breadcrumb prefix trail; picking one reppoints the dialog cwd to it.
fn dialog_breadcrumbs(ui: &Ui, session: &mut Session, mode: DialogMode, cwd: &Path) {
    let crumbs = script_picker::breadcrumb_prefixes(cwd);
    for (i, (label, prefix)) in crumbs.iter().enumerate() {
        if i > 0 {
            ui.same_line();
            ui.text_disabled(GLYPH_CHEVRON);
            ui.same_line();
        }
        let id = format!("{label}##crumb{i}");
        if ui.small_button(&id) {
            match mode {
                DialogMode::File => session.script_load_dir.clone_from(prefix),
                #[cfg(feature = "js")]
                DialogMode::Folder => session.rs2b0t_catalog_dir.clone_from(prefix),
            }
            persist_dialog_cwd(session, mode);
        }
    }
}

#[cfg(any(feature = "js", feature = "luau"))]
/// The Name and Date sort toggles; clicking the active column flips its order.
fn dialog_sort_buttons(ui: &Ui, session: &mut Session) {
    if ui.small_button("Name") {
        if session.script_dialog_sort == script_picker::DialogSort::Name {
            session.script_dialog_sort_desc = !session.script_dialog_sort_desc;
        } else {
            session.script_dialog_sort = script_picker::DialogSort::Name;
            session.script_dialog_sort_desc = false;
        }
    }
    ui.same_line();
    if ui.small_button("Date") {
        if session.script_dialog_sort == script_picker::DialogSort::Date {
            session.script_dialog_sort_desc = !session.script_dialog_sort_desc;
        } else {
            session.script_dialog_sort = script_picker::DialogSort::Date;
            session.script_dialog_sort_desc = false;
        }
    }
}

#[cfg(any(feature = "js", feature = "luau"))]
/// The dialog's rows for the current cwd and search, sorted, with the
/// selection clamped into range.
fn dialog_rows_sorted(
    session: &mut Session,
    mode: DialogMode,
    cwd: &Path,
) -> Vec<script_picker::DialogRow> {
    let mut rows = script_picker::dialog_rows(
        cwd,
        mode,
        &session.script_dialog_search,
        frontend_core::luau_prefs::enabled(&session.preferences),
    );
    script_picker::sort_dialog_rows(
        &mut rows,
        session.script_dialog_sort,
        session.script_dialog_sort_desc,
    );
    if session.script_load_sel >= rows.len() {
        session.script_load_sel = rows.len().saturating_sub(1);
    }
    rows
}

#[cfg(any(feature = "js", feature = "luau"))]
/// The file table: one selectable row per entry; a double-click opens a
/// folder or loads the chosen file.
fn dialog_table(
    ui: &Ui,
    session: &mut Session,
    mode: DialogMode,
    cwd: &Path,
    rows: &mut [script_picker::DialogRow],
) {
    let table_h = (ui.content_region_avail()[1] - scale_px(ui, 48.0)).max(scale_px(ui, 80.0));
    if let Some(_t) = ui.begin_table_with_sizing(
        "##fd-table",
        2,
        TableFlags::ROW_BG
            | TableFlags::BORDERS_INNER_H
            | TableFlags::SCROLL_Y
            | TableFlags::RESIZABLE
            | TableFlags::NO_SAVED_SETTINGS,
        [0.0, table_h],
        0.0,
    ) {
        ui.table_setup_column("Name", TableColumnFlags::NONE, None);
        ui.table_setup_column("Date", TableColumnFlags::NONE, None);
        ui.table_headers_row();
        for (i, row) in rows.iter().enumerate() {
            ui.table_next_row();
            ui.table_next_column();
            let glyph = if row.is_dir { GLYPH_FOLDER } else { GLYPH_FILE };
            let label = format!("{glyph}  {}##fdrow{i}", row.name());
            let selected = i == session.script_load_sel;
            if ui
                .selectable_config(&label)
                .selected(selected)
                .span_all_columns(true)
                .build()
            {
                session.script_load_sel = i;
            }
            if ui.is_item_hovered() && ui.is_mouse_double_clicked(MouseButton::Left) {
                dialog_row_activate(session, mode, cwd, row);
            }
            ui.table_next_column();
            ui.text_colored(
                dialog_date_color(if selected {
                    DateRowState::Selected
                } else if i % 2 == 1 {
                    DateRowState::AltStripe
                } else {
                    DateRowState::Plain
                }),
                format_mtime(row.mtime),
            );
        }
    }
}

#[cfg(any(feature = "js", feature = "luau"))]
/// Handle a double-click on a table row: descend into a folder, or load the
/// chosen file in File mode.
fn dialog_row_activate(
    session: &mut Session,
    mode: DialogMode,
    cwd: &Path,
    row: &script_picker::DialogRow,
) {
    if row.is_dir {
        match mode {
            DialogMode::File => session.script_load_dir.push(row.name()),
            #[cfg(feature = "js")]
            DialogMode::Folder => session.rs2b0t_catalog_dir.push(row.name()),
        }
        persist_dialog_cwd(session, mode);
    } else if mode == DialogMode::File {
        session.load_script_file(&cwd.join(row.name()));
    }
}

#[cfg(any(feature = "js", feature = "luau"))]
/// The footer: the selected file's name and the mode's action buttons.
fn dialog_footer(
    ui: &Ui,
    session: &mut Session,
    mode: DialogMode,
    cwd: &Path,
    rows: &[script_picker::DialogRow],
) {
    let fw = ui.content_region_avail()[0];
    let btn_w = scale_px(ui, 96.0);
    match mode {
        DialogMode::File => dialog_footer_file(ui, session, cwd, rows, fw, btn_w),
        #[cfg(feature = "js")]
        DialogMode::Folder => dialog_footer_folder(ui, session, cwd, fw),
    }
}

#[cfg(any(feature = "js", feature = "luau"))]
/// The File-mode footer: the selected file's name, Load and Cancel.
fn dialog_footer_file(
    ui: &Ui,
    session: &mut Session,
    cwd: &Path,
    rows: &[script_picker::DialogRow],
    fw: f32,
    btn_w: f32,
) {
    let name = selected_file_name(rows, session.script_load_sel);
    ui.text_disabled(name);
    let x = centered_row_x(fw, 2, btn_w, scale_px(ui, BUTTON_GAP));
    ui.set_cursor_pos_x(ui.cursor_pos_x() + x);
    if ui.button_with_size("Load", [btn_w, 0.0]) {
        if let Some(row) = selected_file_row(rows, session.script_load_sel) {
            session.load_script_file(&cwd.join(row.name()));
        }
    }
    ui.same_line();
    if ui.button_with_size("Cancel", [btn_w, 0.0]) {
        session.script_load_open = false;
    }
}

#[cfg(feature = "js")]
/// The Folder-mode footer: the catalog index status and its action buttons.
fn dialog_footer_folder(ui: &Ui, session: &mut Session, cwd: &Path, fw: f32) {
    let has_index = script_picker::rs2b0t_root_has_index(cwd);
    if has_index {
        ui.text_colored(ACCENT, "catalog index found");
    } else {
        ui.text_disabled("no src/bot/scripts/index.ts here");
    }
    let n = 1 + usize::from(has_index) + usize::from(session.rs2b0t_catalog_defer_ok);
    let folder_btn = scale_px(ui, 140.0);
    let x = centered_row_x(fw, n, folder_btn, scale_px(ui, BUTTON_GAP));
    ui.set_cursor_pos_x(ui.cursor_pos_x() + x);
    if has_index {
        if ui.button_with_size("Use this folder", [folder_btn, 0.0]) {
            if let Err(e) = session.import_rs2b0t_catalog(cwd) {
                session.error = Some(e);
            } else {
                session.clear_message();
            }
        }
        ui.same_line();
    }
    if session.rs2b0t_catalog_defer_ok {
        if ui.button_with_size("Not now", [folder_btn, 0.0]) {
            session.defer_rs2b0t_catalog();
        }
        ui.same_line();
    }
    if ui.button_with_size("Cancel", [folder_btn, 0.0]) {
        session.rs2b0t_catalog_open = false;
    }
}

#[cfg(any(feature = "js", feature = "luau"))]
/// The row at `sel` when it is a file, else `None`.
fn selected_file_row(
    rows: &[script_picker::DialogRow],
    sel: usize,
) -> Option<&script_picker::DialogRow> {
    rows.get(sel).filter(|r| !r.is_dir)
}

#[cfg(any(feature = "js", feature = "luau"))]
/// The selected row's file name for the footer, or empty when none is a file.
fn selected_file_name(rows: &[script_picker::DialogRow], sel: usize) -> &str {
    selected_file_row(rows, sel)
        .map(script_picker::DialogRow::name)
        .unwrap_or("")
}
