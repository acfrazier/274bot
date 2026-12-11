//! The settings popup's drawing: the 20 rows, their saved-state feedback,
//! the lead-in headers, the selected row's scroll window, and the notice
//! column under them. Everything here slices borrowed text and allocates
//! nothing per frame beyond the rows' own labels.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;
use ratatui::widgets::{Block, Borders, Clear, Widget};

use frontend_core::quester_paths::{LOAD_PATHS_LABEL, RELOAD_PATHS_LABEL};
use frontend_core::{MemoryNotice, Setting};

use crate::app::SettingFeedback;

use super::text::{
    draw_scrolled_block, draw_wrapped, draw_wrapped_parts, wrapped_rows, wrapped_rows_parts,
    NoticeArea, ScrolledBlock,
};
use super::{
    SettingsPane, SettingsState, MORE_ABOVE, MORE_ABOVE_AND_BELOW, MORE_BELOW, NOTICES_ABOVE,
    NOTICES_ABOVE_AND_BELOW, NOTICES_BELOW, NOTICES_CUT, PREFERENCES_NOT_LOADED,
};

/// The Luau runtime row's settings: the durable preference and its
/// first-run notice.
const LUAU_SETTINGS: [Setting; 2] = [
    Setting::LuauRuntime,
    Setting::Notice(frontend_core::OperatorNotice::ExperimentalLuau),
];

/// Number of rows in the settings popup.
const ROWS: usize = 23;

/// The saved settings a popup row changes (the core shows their pending
/// and failed state beside the row).
const ROW_SETTINGS: [Option<&'static [Setting]>; ROWS] = [
    None,
    None,
    None,
    None,
    None,
    Some(&[Setting::Nav(frontend_core::NavPreference::AllowTeleports)]),
    Some(&[Setting::Nav(frontend_core::NavPreference::AllowWilderness)]),
    Some(&[Setting::Nav(frontend_core::NavPreference::AllowBankFetch)]),
    Some(&[Setting::DangerRouting]),
    Some(&[Setting::Nav(
        frontend_core::NavPreference::AllowPrereqDialogue,
    )]),
    Some(&[Setting::Nav(frontend_core::NavPreference::AllowQuestStart)]),
    Some(&[Setting::Nav(
        frontend_core::NavPreference::PauseScriptOnManualWalkAbort,
    )]),
    Some(&[Setting::MapBake]),
    None,
    Some(&[Setting::QuesterPaths]),
    Some(&[Setting::QuesterPaths]),
    None,
    None,
    Some(&[Setting::PvpStartFights]),
    Some(&LUAU_SETTINGS),
    Some(&[Setting::ViewportResidency]),
    Some(&[Setting::FriendlyTargets]),
    Some(&[Setting::FriendlyTargets]),
];

/// The saved settings a popup row changes.
fn row_settings(row: usize) -> &'static [Setting] {
    match ROW_SETTINGS.get(row) {
        Some(Some(settings)) => settings,
        _ => &[],
    }
}

/// What follows a row's text: nothing, or the separator and the state of the
/// row's setting (pending, or its retained failure).
type Feedback<'a> = [&'a str; 2];

const NO_FEEDBACK: Feedback<'static> = ["", ""];

/// The pieces that follow a row's text when its setting is pending or
/// failed, borrowed from the retained feedback.
fn feedback_parts(
    feedback: &[(Setting, SettingFeedback)],
    setting: Setting,
) -> Option<Feedback<'_>> {
    feedback
        .iter()
        .find(|(shown, _)| *shown == setting)
        .map(|(_, state)| match state {
            SettingFeedback::Pending => [" — ", "saving…"],
            SettingFeedback::Failed(text) => [" — ", text.as_str()],
        })
}

/// A notice's dismiss line and its setting's pending or failed state, as
/// the pieces one wrapped line is made of.
fn dismiss_parts<'a>(
    text: &'a str,
    feedback: &'a [(Setting, SettingFeedback)],
    setting: Setting,
) -> [&'a str; 3] {
    let [separator, state] = feedback_parts(feedback, setting).unwrap_or(NO_FEEDBACK);
    [text, separator, state]
}

/// What the rows show and what follows them, built once per frame.
struct Content<'fb, 'hd> {
    texts: [String; ROWS],
    feedback: [Feedback<'fb>; ROWS],
    headers: [Option<(&'hd str, Style)>; ROWS],
}

/// Everything the row drawing reads, bundled to keep the draw helpers'
/// signatures short.
struct RowContext {
    danger_level: frontend_core::DangerLevel,
    selected_row: usize,
    path_folder: String,
    paths_enabled: bool,
    reload: String,
    folder_hint: &'static str,
    event_key: &'static str,
    event_label: &'static str,
    event_policy: &'static str,
    memory_note: &'static str,
    show_scope_notice: bool,
}

/// The measured heights the layout and the notice column read.
struct Sizes<'a> {
    row_heights: [u16; ROWS],
    block_heights: [u16; ROWS],
    danger_level: frontend_core::DangerLevel,
    memory_height: u16,
    scope_height: u16,
    notice_height: u16,
    path_notice_height: u16,
    refused_height: u16,
    scope_dismiss: [&'a str; 3],
}

/// The popup's frame and the notice window's place in it, measured from the
/// rows and the notices together.
struct Frame {
    popup: Rect,
    inner: Rect,
    rows_height: u16,
    rows_bottom: u16,
    notices_cut: bool,
    sign_inside: bool,
    notice_first: u16,
    footer_height: u16,
    notice_scroll: u16,
    notice_max: u16,
}

/// The scalars the rows and the notice column read off the pane.
fn row_context(pane: &SettingsPane<'_>) -> RowContext {
    let danger_level = pane.nav.danger_level();
    let selected_row = pane.state.row.min(ROWS - 1);
    let path_folder = pane
        .quester_paths
        .as_deref()
        .map(|paths| paths.folder().display().to_string())
        .unwrap_or_else(|| "unavailable".into());
    let paths_enabled = pane
        .quester_paths
        .as_deref()
        .is_some_and(|paths| paths.enabled());
    let reload = if pane.quester_paths_reloading {
        format!("{} (reloading…)", RELOAD_PATHS_LABEL)
    } else {
        RELOAD_PATHS_LABEL.to_string()
    };
    let folder_hint = if pane.state.folder_editing {
        " [type path; Enter/Esc done]"
    } else {
        " [Enter edit]"
    };
    let event_index = pane.state.random_event_index % frontend_core::GUARDIAN_EVENTS.len();
    let (event_key, event_label) = frontend_core::GUARDIAN_EVENTS[event_index];
    let event_policy = pane.settings.random_event_policy(event_key).label();
    let memory_note = pane
        .memory
        .filter(|n| n.differs())
        .map_or(MemoryNotice::NEXT_LOGIN_NOTE, |n| n.notice_text());
    let show_scope_notice = pane
        .script_scope_notice_ack
        .as_deref()
        .is_some_and(|ack| !*ack);
    RowContext {
        danger_level,
        selected_row,
        path_folder,
        paths_enabled,
        reload,
        folder_hint,
        event_key,
        event_label,
        event_policy,
        memory_note,
        show_scope_notice,
    }
}

/// The Luau runtime row's state label: `on`, `off`, or `unavailable`.
fn luau_state(pane: &SettingsPane<'_>) -> &'static str {
    match pane
        .luau_setting
        .as_deref()
        .filter(|setting| setting.available())
    {
        Some(setting) => {
            if setting.enabled() {
                "on"
            } else {
                "off"
            }
        }
        None => "unavailable",
    }
}

/// The rows' text, each with its selection marker.
fn row_texts(pane: &SettingsPane<'_>, ctx: &RowContext) -> [String; ROWS] {
    let marks: [&str; ROWS] = std::array::from_fn(|index| {
        if index == ctx.selected_row {
            "> "
        } else {
            "  "
        }
    });
    [
        format!(
            "{}random events: {}",
            marks[0],
            pane.settings.random_events()
        ),
        format!("{}lamp skill: {}", marks[1], pane.settings.lamp_skill()),
        format!("{}lamp auto: {}", marks[2], pane.settings.lamp_auto()),
        format!("{}event: {}", marks[3], ctx.event_label),
        format!("{}event policy: {}", marks[4], ctx.event_policy),
        format!(
            "{}{}: {}",
            marks[5],
            frontend_core::GLOBAL_PERMISSION_LABELS[0].1,
            pane.nav.allow_teleports()
        ),
        format!(
            "{}{}: {}",
            marks[6],
            frontend_core::GLOBAL_PERMISSION_LABELS[1].1,
            pane.nav.allow_wilderness()
        ),
        format!(
            "{}{}: {} · {}",
            marks[7],
            frontend_core::GLOBAL_PERMISSION_LABELS[2].1,
            pane.nav.allow_bank_fetch(),
            frontend_core::BANK_FETCH_PERMISSION_SCOPE
        ),
        [
            marks[8],
            frontend_core::GLOBAL_PERMISSION_LABELS[3].1,
            ": ",
            ctx.danger_level.label(),
            " — ",
            frontend_core::danger_routing_tooltip(ctx.danger_level),
        ]
        .concat(),
        format!(
            "{}{}: {}",
            marks[9],
            frontend_core::PREREQ_PERMISSION_LABELS[0].1,
            pane.nav.allow_prereq_dialogue()
        ),
        format!(
            "{}{}: {}",
            marks[10],
            frontend_core::PREREQ_PERMISSION_LABELS[1].1,
            pane.nav.allow_quest_start()
        ),
        format!(
            "{}Pause script on manual movement: {}",
            marks[11],
            pane.pause_script_on_manual_walk_abort
                .as_deref()
                .copied()
                .unwrap_or(true)
        ),
        format!("{}map bake: {}", marks[12], pane.map_bake.as_str()),
        format!(
            "{}memory: {}",
            marks[13],
            MemoryNotice::status_text(pane.settings.lowmem(), pane.memory)
        ),
        format!("{}{}: {}", marks[14], LOAD_PATHS_LABEL, ctx.paths_enabled),
        format!(
            "{}Paths folder: {}{}",
            marks[15], ctx.path_folder, ctx.folder_hint
        ),
        format!("{}{}", marks[16], ctx.reload),
        format!(
            "{}cure poison: {}",
            marks[17],
            pane.settings.survival().cure_poison().label()
        ),
        format!(
            "{}{}: {}",
            marks[18],
            frontend_core::START_FIGHTS_LABEL,
            pane.pvp_start_fights
                .as_deref()
                .is_some_and(frontend_core::PvpSettingView::shown)
        ),
        format!(
            "{}{}: {}",
            marks[19],
            frontend_core::luau_prefs::LABEL,
            luau_state(pane)
        ),
        [
            marks[20],
            "viewport residency: ",
            pane.viewport_residency
                .as_deref()
                .copied()
                .unwrap_or_default()
                .label(),
        ]
        .concat(),
        format!(
            "{}{}: {}",
            marks[21],
            frontend_core::TREAT_VAULT_FRIENDLY_LABEL,
            pane.friendly_targets
                .as_deref()
                .is_none_or(|cfg| cfg.treat_vault_profiles_as_friendly())
        ),
        format_extra_friendly_row(marks[22], pane),
    ]
}

fn format_extra_friendly_row(mark: &str, pane: &SettingsPane<'_>) -> String {
    if pane.state.friendly_editing {
        let typed = pane.friendly_edit_buf.as_deref().map_or("", String::as_str);
        return format!(
            "{mark}{}: {typed}▍ [Enter: add · Esc: cancel]",
            frontend_core::EXTRA_FRIENDLY_LABEL
        );
    }
    let list = pane
        .friendly_targets
        .as_deref()
        .map(|cfg| cfg.extra_friendly_names())
        .unwrap_or(&[]);
    let summary = if list.is_empty() {
        "none".to_owned()
    } else {
        list.join(", ")
    };
    format!(
        "{mark}{}: {summary} [Enter: add · Backspace: remove last]",
        frontend_core::EXTRA_FRIENDLY_LABEL
    )
}

/// What follows each row while its setting is pending or failed: pieces
/// borrowed from the retained feedback, so a frame copies none of it.
fn row_feedback<'a>(pane: &SettingsPane<'a>) -> [Feedback<'a>; ROWS] {
    let mut out: [Feedback<'a>; ROWS] = [NO_FEEDBACK; ROWS];
    for (index, slot) in out.iter_mut().enumerate() {
        for setting in row_settings(index) {
            if let Some(parts) = feedback_parts(pane.feedback, *setting) {
                *slot = parts;
                break;
            }
        }
    }
    out
}

/// The lead-ins above their first row. A lead-in adds to its row's block
/// height, but the row keeps its own index, hit target, and scroll slot.
fn row_headers<'a>(
    quester_heading: &'a str,
    combat_note: &'a str,
    policy_help: &'a str,
) -> [Option<(&'a str, Style)>; ROWS] {
    let note_style = Style::default().fg(Color::DarkGray);
    let heading_style = Style::default().add_modifier(Modifier::BOLD);
    [
        None,
        None,
        None,
        None,
        Some((policy_help, note_style)),
        Some((frontend_core::ROUTING_SCOPE_NOTE, note_style)),
        None,
        None,
        None,
        Some((frontend_core::PREREQ_SCOPE_NOTE, note_style)),
        None,
        None,
        None,
        None,
        Some((quester_heading, heading_style)),
        None,
        None,
        Some(("Survival and supplies", heading_style)),
        Some((combat_note, note_style)),
        Some((frontend_core::luau_prefs::HELP, note_style)),
        Some(("3D viewport and world residency across slots", note_style)),
        Some((frontend_core::TREAT_VAULT_FRIENDLY_NOTE, note_style)),
        Some((frontend_core::EXTRA_FRIENDLY_NOTE, note_style)),
    ]
}

/// The measured heights of the rows, the headers, and every notice.
fn measure<'a>(
    pane: &SettingsPane<'a>,
    content: &Content<'_, '_>,
    ctx: &RowContext,
    area: Rect,
) -> Sizes<'a> {
    let width = area.width.min(100);
    let columns = usize::from(width - 2);
    let row_heights = std::array::from_fn(|index| {
        wrapped_rows_parts(
            [
                content.texts[index].as_str(),
                content.feedback[index][0],
                content.feedback[index][1],
            ],
            columns,
        )
    });
    let mut header_heights = [0; ROWS];
    for (index, header) in content.headers.iter().enumerate() {
        if let Some((text, _)) = header {
            header_heights[index] = wrapped_rows(text, columns);
        }
    }
    let block_heights = std::array::from_fn(|index| header_heights[index] + row_heights[index]);
    let memory_height = wrapped_rows(ctx.memory_note, columns);
    let scope_dismiss = dismiss_parts(
        "[d] dismiss this notice",
        pane.feedback,
        Setting::Nav(frontend_core::NavPreference::ScriptScopeNoticeAck),
    );
    let scope_height = if ctx.show_scope_notice {
        wrapped_rows(frontend_core::SCRIPT_SCOPE_NOTICE, columns)
            + wrapped_rows_parts(scope_dismiss, columns)
    } else {
        0
    };
    let notice_height = match pane.notice {
        Some(notice) => match notice.error() {
            Some(reason) => {
                wrapped_rows(reason, columns) + wrapped_rows(frontend_core::NOTHING_SAVED, columns)
            }
            None => wrapped_rows(notice.text(), columns),
        },
        None => 0,
    };
    let path_notice_height = pane
        .quester_paths_notice
        .map_or(0, |notice| wrapped_rows(notice, columns));
    let refused_height = pane.preferences_refused.map_or(0, |refusal| {
        wrapped_rows(PREFERENCES_NOT_LOADED, columns) + wrapped_rows(refusal, columns)
    });
    Sizes {
        row_heights,
        block_heights,
        danger_level: ctx.danger_level,
        memory_height,
        scope_height,
        notice_height,
        path_notice_height,
        refused_height,
        scope_dismiss,
    }
}

/// The popup's rect, its inner rect, and the notice window's place under the
/// rows. Records the scroll the notice window settled on.
fn footer(state: &mut SettingsState, sizes: &Sizes<'_>, area: Rect) -> Frame {
    let width = area.width.min(100);
    let footer_need = sizes.memory_height
        + sizes.scope_height
        + sizes.notice_height
        + sizes.path_notice_height
        + sizes.refused_height;
    let block_height: u16 = sizes.block_heights.iter().sum();
    let height = (block_height + footer_need + 2).min(area.height - 1);
    let popup = Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    };
    let inner = Block::default().borders(Borders::ALL).inner(popup);
    let footer_height = footer_need.min(inner.height.saturating_sub(2));
    let notices_cut = footer_need > footer_height;
    let sign_inside = notices_cut && footer_height >= 2;
    let notice_window = footer_height - u16::from(sign_inside);
    let notice_max = footer_need - notice_window;
    let notice_scroll = state.notice_scroll.min(notice_max);
    state.notice_scroll = notice_scroll;
    state.notice_max = notice_max;
    state.notice_page = notice_window.max(1);
    let rows_height = inner.height - footer_height;
    Frame {
        popup,
        inner,
        rows_height,
        rows_bottom: inner.y + rows_height,
        notices_cut,
        sign_inside,
        notice_first: notice_max - notice_scroll,
        footer_height,
        notice_scroll,
        notice_max,
    }
}

/// Clear the popup's rect and draw its bordered box (and the saving title
/// while a preferences write is unsettled).
fn draw_frame(pane: &SettingsPane<'_>, frame: &Frame, buf: &mut Buffer) {
    Clear.render(frame.popup, buf);
    let mut block = Block::default().borders(Borders::ALL).title(pane.title);
    if pane.state.preferences_pending {
        block = block.title_bottom(" Saving preferences… ");
    }
    block.render(frame.popup, buf);
}

/// The sign over the notice window when the notices do not all fit: which
/// part is hidden and the key that shows it.
fn draw_sign(frame: &Frame, buf: &mut Buffer) {
    if !frame.notices_cut {
        return;
    }
    let hidden_above = frame.notice_max > frame.notice_scroll;
    let sign = match (hidden_above, frame.notice_scroll > 0) {
        (true, true) => NOTICES_ABOVE_AND_BELOW,
        (true, false) => NOTICES_ABOVE,
        (false, _) => NOTICES_BELOW,
    };
    let yellow = Style::default().fg(Color::Yellow);
    if frame.sign_inside {
        buf.set_stringn(
            frame.inner.x,
            frame.rows_bottom,
            sign,
            usize::from(frame.inner.width),
            Style::default().fg(Color::DarkGray),
        );
    } else if frame.footer_height == 1 {
        buf.set_stringn(
            frame.popup.x + 1,
            frame.popup.bottom() - 1,
            sign,
            usize::from(frame.popup.width.saturating_sub(2)),
            yellow,
        );
    } else {
        let marker = Span::raw(NOTICES_CUT).width();
        let marker = u16::try_from(marker).unwrap_or(u16::MAX);
        buf.set_stringn(
            frame.popup.x
                + frame
                    .popup
                    .width
                    .saturating_sub(marker.saturating_add(1))
                    .max(1),
            frame.popup.bottom() - 1,
            NOTICES_CUT,
            usize::from(frame.popup.width.saturating_sub(2)),
            yellow,
        );
    }
}

/// The danger row paints red while the global danger level is `Always`.
fn row_style(index: usize, danger_level: frontend_core::DangerLevel) -> Style {
    if index == 8 && danger_level == frontend_core::DangerLevel::Always {
        Style::default().fg(Color::Red)
    } else {
        Style::default()
    }
}

/// Draw the rows: the selected setting's own scroll window when it is taller
/// than the viewport, otherwise the whole list scrolled to keep the selected
/// row visible.
fn draw_rows(
    state: &mut SettingsState,
    content: &Content<'_, '_>,
    sizes: &Sizes<'_>,
    frame: &Frame,
    buf: &mut Buffer,
) {
    let selected = state.row.min(ROWS - 1);
    if state.detail_row != selected {
        state.detail_row = selected;
        state.detail_scroll = 0;
    }
    if sizes.block_heights[selected] > frame.rows_height {
        draw_selected_row(state, content, sizes, frame, buf);
        return;
    }
    draw_row_list(state, content, sizes, frame, buf);
}

/// The selected setting taller than the viewport: a window of its own lines,
/// Up and Down scroll that window, and the last line says which part is
/// hidden, so nothing of the setting is lost without a sign.
fn draw_selected_row(
    state: &mut SettingsState,
    content: &Content<'_, '_>,
    sizes: &Sizes<'_>,
    frame: &Frame,
    buf: &mut Buffer,
) {
    let selected = state.row.min(ROWS - 1);
    let window = frame.rows_height - 1;
    let max_scroll = sizes.block_heights[selected] - window;
    let scroll = state.detail_scroll.min(max_scroll);
    state.detail_scroll = scroll;
    state.detail_max = max_scroll;
    state.row_areas[selected] = Rect::new(frame.inner.x, frame.inner.y, frame.inner.width, window);
    draw_scrolled_block(
        buf,
        frame.inner,
        frame.inner.y + window,
        ScrolledBlock {
            header: content.headers[selected],
            parts: [
                content.texts[selected].as_str(),
                content.feedback[selected][0],
                content.feedback[selected][1],
            ],
            style: row_style(selected, sizes.danger_level),
            skip: scroll,
        },
    );
    let hint = match (scroll > 0, scroll < max_scroll) {
        (true, true) => MORE_ABOVE_AND_BELOW,
        (true, false) => MORE_ABOVE,
        (false, _) => MORE_BELOW,
    };
    buf.set_stringn(
        frame.inner.x,
        frame.rows_bottom - 1,
        hint,
        usize::from(frame.inner.width),
        Style::default().fg(Color::DarkGray),
    );
}

/// The whole row list, scrolled so the selected row stays visible, each row
/// under its lead-in and with its saved-state feedback.
fn draw_row_list(
    state: &mut SettingsState,
    content: &Content<'_, '_>,
    sizes: &Sizes<'_>,
    frame: &Frame,
    buf: &mut Buffer,
) {
    let selected = state.row.min(ROWS - 1);
    state.detail_scroll = 0;
    state.detail_max = 0;
    let mut first = 0;
    let mut through_selected = sizes.block_heights[..=selected].iter().sum::<u16>();
    while first < selected && through_selected > frame.rows_height {
        through_selected -= sizes.block_heights[first];
        first += 1;
    }
    let mut y = frame.inner.y;
    for (index, text) in content.texts.iter().enumerate().skip(first) {
        if y >= frame.rows_bottom {
            break;
        }
        if let Some((header, style)) = content.headers[index] {
            y = draw_wrapped(buf, frame.inner, y..frame.rows_bottom, header, style);
            if y >= frame.rows_bottom {
                break;
            }
        }
        let bottom = (y + sizes.row_heights[index]).min(frame.rows_bottom);
        state.row_areas[index] = Rect::new(frame.inner.x, y, frame.inner.width, bottom - y);
        y = draw_wrapped_parts(
            buf,
            frame.inner,
            y..bottom,
            [
                text.as_str(),
                content.feedback[index][0],
                content.feedback[index][1],
            ],
            row_style(index, sizes.danger_level),
        );
    }
}

/// The notices under the rows, in order, as one column of lines of which the
/// area shows the window `notice_first` lines above its end.
fn draw_notices<'a>(
    pane: &SettingsPane<'a>,
    sizes: &Sizes<'a>,
    frame: &Frame,
    ctx: &RowContext,
    buf: &mut Buffer,
) {
    let yellow = Style::default().fg(Color::Yellow);
    let mut notices = NoticeArea {
        x: frame.inner.x,
        width: usize::from(frame.inner.width).max(1),
        top: frame.rows_bottom + u16::from(frame.sign_inside),
        bottom: frame.inner.bottom(),
        first: frame.notice_first,
        line: 0,
    };
    notices.text(buf, ctx.memory_note, yellow);
    if ctx.show_scope_notice {
        notices.text(buf, frontend_core::SCRIPT_SCOPE_NOTICE, yellow);
        notices.parts(buf, sizes.scope_dismiss, yellow);
    }
    if let Some(notice) = pane.notice {
        let red = Style::default().fg(Color::Red);
        match notice.error() {
            Some(reason) => {
                notices.text(buf, reason, red);
                notices.text(buf, frontend_core::NOTHING_SAVED, red);
            }
            None => notices.text(buf, notice.text(), Style::default().fg(Color::Green)),
        }
    }
    if let Some(notice) = pane.quester_paths_notice {
        let color = if pane.quester_paths_notice_error {
            Color::Red
        } else {
            Color::Green
        };
        notices.text(buf, notice, Style::default().fg(color));
    }
    if let Some(refusal) = pane.preferences_refused {
        let red = Style::default().fg(Color::Red);
        notices.text(buf, PREFERENCES_NOT_LOADED, red);
        notices.text(buf, refusal, red);
    }
}

/// Draw the whole settings popup: the rows, the selected row's window, and
/// the notice column under them.
pub(super) fn render(pane: SettingsPane<'_>, area: Rect, buf: &mut Buffer) {
    pane.state.row_areas.fill(Rect::default());
    if !pane.state.open || area.width < 3 || area.height < 5 {
        return;
    }
    let ctx = row_context(&pane);
    let quester_heading = format!(
        "{}: {}",
        frontend_core::QUESTER_HEADING,
        frontend_core::QUEST_PATHS_HEADING
    );
    let combat_note = format!("Combat: {}", frontend_core::START_FIGHTS_NOTE);
    let policy_help = format!(
        "{} {}: {}",
        frontend_core::GUARDIAN_FIGHT_HELP,
        ctx.event_label,
        frontend_core::guardian_event_help(ctx.event_key)
    );
    let content = Content {
        texts: row_texts(&pane, &ctx),
        feedback: row_feedback(&pane),
        headers: row_headers(&quester_heading, &combat_note, &policy_help),
    };
    let sizes = measure(&pane, &content, &ctx, area);
    let frame = footer(pane.state, &sizes, area);
    draw_frame(&pane, &frame, buf);
    draw_sign(&frame, buf);
    draw_rows(pane.state, &content, &sizes, &frame, buf);
    draw_notices(&pane, &sizes, &frame, &ctx, buf);
}
