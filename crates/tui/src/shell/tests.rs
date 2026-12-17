//! Command surfaces: the keybar and the Fleet action bar are drawn from the
//! per-pane command lists with the fit rules, so `N` is always on screen.

use crate::app::{ProfileAction, SessionAction, TerminalAction};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::Terminal;

use frontend_core::views::FleetRow;
use frontend_core::{FleetAction, Phase};

use crate::app::{AppAction, TuiApp};
use crate::commands::Command;
use crate::keybar::pane_items;
use crate::layout::{Pane, Screen};
use crate::overlay::Modal;

use super::FLEET_BUTTONS;

const SIZES: [(u16, u16); 4] = [(80, 24), (100, 30), (120, 40), (160, 45)];

pub(super) fn draw(app: &mut TuiApp, width: u16, height: u16) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    terminal.draw(|frame| app.draw(frame)).expect("draw");
    terminal.backend().buffer().clone()
}

pub(super) fn row_text(buf: &Buffer, y: u16) -> String {
    (0..buf.area.width)
        .map(|x| buf[(x, y)].symbol())
        .collect::<String>()
}

pub(super) fn screen_text(buf: &Buffer) -> String {
    (0..buf.area.height)
        .map(|y| row_text(buf, y))
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn press(app: &mut TuiApp, code: KeyCode) -> AppAction {
    app.on_key(KeyEvent::new(code, KeyModifiers::NONE))
}

pub(super) fn fleet_app(names: &[&str]) -> TuiApp {
    let mut app = TuiApp::new("test");
    let rows = names
        .iter()
        .map(|name| FleetRow::fixture(name, Phase::Ready, Some(3), None))
        .collect();
    app.fleet_model.set_universe_for_test(rows, &[]);
    app
}

#[test]
fn keys_start_on_the_fleet_with_no_bot_selected() {
    let app = TuiApp::new("test");
    assert!(app.focused.is_none());
    assert_eq!(app.key_focus, Pane::Fleet);
}

#[test]
fn the_fleet_keybar_names_new_profile_and_ends_in_help_at_every_width() {
    for (width, height) in SIZES {
        let mut app = fleet_app(&["ada", "bjorn"]);
        let buf = draw(&mut app, width, height);
        let footer = row_text(&buf, height - 1);
        assert!(footer.contains("N new"), "{width}x{height}: {footer:?}");
        assert!(
            footer.trim_end().ends_with("? help"),
            "{width}x{height}: {footer:?}"
        );
    }
}

#[test]
fn the_first_five_keys_of_every_pane_show_in_the_keybar_at_every_width() {
    let panes: [(Pane, Screen); 7] = [
        (Pane::Fleet, Screen::Bot),
        (Pane::Detail, Screen::Bot),
        (Pane::Detail, Screen::Map),
        (Pane::Detail, Screen::Script),
        (Pane::Detail, Screen::Chat),
        (Pane::Detail, Screen::Config),
        (Pane::Detail, Screen::Logs),
    ];
    for (width, height) in SIZES {
        for (pane, screen) in panes {
            let mut app = fleet_app(&["ada"]);
            app.key_focus = pane;
            app.screen = screen;
            app.arrange.inspector = Some(true);
            let items = pane_items(&app).expect("a pane keybar");
            let buf = draw(&mut app, width, height);
            let footer = row_text(&buf, height - 1);
            for item in items.iter().take(5) {
                assert!(
                    footer.contains(item.key),
                    "{width}x{height} {pane:?}/{screen:?}: key {:?} missing from {footer:?}",
                    item.key
                );
            }
            assert!(
                footer.trim_end().ends_with("? help"),
                "{width}x{height} {pane:?}/{screen:?}: {footer:?}"
            );
        }
    }
}

#[test]
fn a_narrow_keybar_drops_pairs_from_the_right_with_one_ellipsis_and_keeps_help() {
    let mut app = fleet_app(&["ada"]);
    let buf = draw(&mut app, 60, 24);
    let footer = row_text(&buf, 23);
    assert!(footer.contains('…'), "{footer:?}");
    assert_eq!(footer.matches('…').count(), 1, "{footer:?}");
    assert!(footer.trim_end().ends_with("? help"), "{footer:?}");
    assert!(footer.contains("N new"), "{footer:?}");
}

#[test]
fn the_fleet_action_bar_shows_whole_labels_in_two_rows_at_every_pane_width() {
    for width in [30u16, 34, 42, 48] {
        let mut app = fleet_app(&["ada", "bjorn", "dax"]);
        let area = Rect::new(0, 0, width, 16);
        let mut buf = Buffer::empty(area);
        app.draw_fleet(&mut buf, area);
        let inner = width - 2;
        let fitted: Vec<Command> = app.fit_bar(inner, &FLEET_BUTTONS, 2).collect();
        assert_eq!(
            fitted.last(),
            Some(&Command::PaneMenu),
            "{width}: More stays"
        );
        assert!(app.bar_height(inner, &FLEET_BUTTONS) <= 2, "{width}");
        let screen = screen_text(&buf);
        for command in &fitted {
            let text = app.button_text(*command).to_string();
            assert!(screen.contains(&text), "{width}: {text} clipped:\n{screen}");
        }
        assert!(screen.contains("[+New N]"), "{width}:\n{screen}");
        assert!(screen.contains("[More .]"), "{width}:\n{screen}");
        assert!(
            screen.contains("[x] marked  > cursor  ▌ BOT"),
            "{width}: the legend:\n{screen}"
        );
        let rows: Vec<String> = (0..16).map(|y| row_text(&buf, y)).collect();
        let bar_rows = rows
            .iter()
            .filter(|row| row.contains("[More .]") || row.contains("[+New N]"))
            .count();
        assert!((1..=2).contains(&bar_rows), "{width}: {bar_rows} bar rows");
    }
}

#[test]
fn a_wide_fleet_bar_carries_start_and_stop_and_a_click_runs_them() {
    let mut app = fleet_app(&["ada", "bjorn"]);
    draw(&mut app, 160, 45);
    for (action, label) in [
        (FleetAction::Start, "[Start T]"),
        (FleetAction::Stop, "[Stop E]"),
    ] {
        let command = Command::Fleet(action);
        let (rect, _) = app
            .regions
            .buttons
            .iter()
            .find(|(_, bound)| *bound == command)
            .copied()
            .unwrap_or_else(|| panic!("{label} is on the 160-column bar"));
        let clicked = app.on_click(rect.x, rect.y);
        assert!(
            matches!(
                clicked,
                AppAction::Session(SessionAction::Refused(_))
                    | AppAction::Fleet(crate::app::FleetAction::PlanFleet(_))
            ),
            "{label} runs the fleet command: {clicked:?}"
        );
    }
}

#[test]
fn t_and_e_work_directly_on_the_fleet() {
    for (key, action) in [('T', FleetAction::Start), ('E', FleetAction::Stop)] {
        let mut app = fleet_app(&["ada"]);
        assert_eq!(app.key_focus, Pane::Fleet);
        let result = press(&mut app, KeyCode::Char(key));
        match result {
            AppAction::Fleet(crate::app::FleetAction::PlanFleet(planned)) => {
                assert_eq!(planned, action)
            }
            AppAction::Session(SessionAction::Refused(refusal)) => assert!(
                refusal.reason.contains("pick a card"),
                "{key} reaches the fleet command and is refused for its card: {}",
                refusal.reason
            ),
            other => panic!("{key} did nothing on the Fleet: {other:?}"),
        }
    }
}

#[test]
fn the_scope_line_says_marked_or_all_shown_before_any_key_is_pressed() {
    let mut app = fleet_app(&["ada", "bjorn", "dax"]);
    let buf = draw(&mut app, 120, 40);
    assert!(screen_text(&buf).contains("scope: all 3 shown"));
    let identity = app.fleet_model.identity(1).expect("row identity");
    app.fleet_model.set_mark_for_test(identity, true);
    let buf = draw(&mut app, 120, 40);
    let screen = screen_text(&buf);
    assert!(screen.contains("scope: 1 marked"), "{screen}");
    assert!(!screen.contains("scope: all"), "{screen}");
}

#[test]
fn the_pane_menu_opens_on_dot_and_lists_what_the_bar_had_no_room_for() {
    let mut app = fleet_app(&["ada"]);
    draw(&mut app, 80, 24);
    press(&mut app, KeyCode::Char('.'));
    let Some(Modal::Context(menu)) = &app.modal else {
        panic!("`.` opens the pane menu: {:?}", app.modal);
    };
    assert_eq!(menu.title, "Fleet");
    let runs = |command| {
        menu.items
            .contains(&crate::overlay::ContextItem::Run(command))
    };
    assert!(runs(Command::NewProfile));
    assert!(runs(Command::Fleet(FleetAction::Assign)));
    assert!(runs(Command::Fleet(FleetAction::CopySettings)));
}

#[test]
fn n_in_the_fleet_opens_the_new_profile_form_even_at_80_columns() {
    let mut app = fleet_app(&["ada"]);
    draw(&mut app, 80, 24);
    let action = app.on_key(KeyEvent::new(KeyCode::Char('N'), KeyModifiers::SHIFT));
    assert_eq!(action, AppAction::Profile(ProfileAction::OpenNewProfile));
    assert!(matches!(app.modal, Some(Modal::NewProfile(_))));
}

/// The `N` key reaches the form only as the open action: no character
/// action follows it, so Username stays empty until the operator types.
#[test]
fn pressing_n_sends_no_character_to_the_form_and_username_stays_empty() {
    let mut app = fleet_app(&["ada"]);
    let opened = app.on_key(KeyEvent::new(KeyCode::Char('N'), KeyModifiers::SHIFT));
    assert_eq!(opened, AppAction::Profile(ProfileAction::OpenNewProfile));
    let Some(Modal::NewProfile(view)) = &app.modal else {
        panic!("the form is open");
    };
    assert!(view.username.is_empty() && view.password_len == 0);
    assert!(!view.first_run);
}

/// Once the form is open every key is for it. With an empty vault the form
/// opens by itself at start, so an `N` pressed because the Fleet hint said
/// "press N" is a character for Username; the form now says why it is open.
#[test]
fn the_form_that_is_already_open_takes_n_as_text_and_the_first_run_form_says_why() {
    let mut app = TuiApp::new("test");
    app.open_modal(Modal::NewProfile(crate::new_profile::NewProfileView {
        first_run: true,
        ..Default::default()
    }));
    let typed = app.on_key(KeyEvent::new(KeyCode::Char('N'), KeyModifiers::SHIFT));
    assert!(
        matches!(typed, AppAction::Profile(ProfileAction::NewProfileKey(_))),
        "{typed:?}"
    );
    let Some(Modal::NewProfile(view)) = &app.modal else {
        panic!("the form is open");
    };
    let area = Rect::new(0, 0, 80, 24);
    let mut buf = Buffer::empty(area);
    view.render(area, &mut buf);
    let text = screen_text(&buf);
    assert!(
        text.contains("No profiles yet: add your first account."),
        "{text}"
    );
}

#[test]
fn the_empty_fleet_names_the_button_as_well_as_the_key() {
    let mut app = TuiApp::new("test");
    let buf = draw(&mut app, 80, 24);
    assert!(screen_text(&buf).contains("[+New N]"));
}

#[test]
fn the_theme_and_simple_layout_commands_change_the_look_and_say_so() {
    let mut app = TuiApp::new("test");
    assert_eq!(app.look.theme, frontend_core::ThemePreset::Amber);
    assert!(Command::CycleTheme.label(&app).contains("amber"));
    assert_eq!(
        app.run_command(Command::CycleTheme),
        AppAction::Terminal(TerminalAction::None)
    );
    assert_eq!(app.look.theme, frontend_core::ThemePreset::Green);
    assert!(Command::CycleTheme.label(&app).contains("green"));
    assert!(!app.look.simple_mode);
    assert_eq!(
        app.run_command(Command::ToggleSimpleMode),
        AppAction::Terminal(TerminalAction::None)
    );
    assert!(app.look.simple_mode);
    assert!(Command::ToggleSimpleMode.label(&app).contains("on"));
}
