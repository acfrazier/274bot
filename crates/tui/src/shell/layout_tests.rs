//! The 0.3.2 shell layout: the tab bar and F-keys, the three columns, the
//! Inspector toggle and peek, the Fleet drawer and rail, zoom and Esc, the
//! simple layout, the map in the View pane, and the hit regions after a
//! resize.

use crate::app::{SessionAction, TerminalAction};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use crate::app::{AppAction, TuiApp};
use crate::arrange::ViewMode;
use crate::commands::Command;
use crate::layout::{shell_rects, Pane, Screen, SizeClass, Tab};

use super::tests::{draw, fleet_app, press, row_text};

const SIZES: [(u16, u16); 5] = [(80, 24), (100, 30), (120, 40), (160, 45), (200, 56)];
const TAB_BAR: &str =
    "F2 Fleet │ F3 View │ F4 Bot │ F5 Script │ F6 Map │ F7 Chat │ F8 Config │ F9 Log";

fn f(n: u8) -> KeyCode {
    KeyCode::F(n)
}

fn shift(app: &mut TuiApp, c: char) -> AppAction {
    app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::SHIFT))
}

fn col_of(buf: &Buffer, y: u16, needle: &str) -> Option<usize> {
    let row: Vec<char> = row_text(buf, y).chars().collect();
    let needle: Vec<char> = needle.chars().collect();
    row.windows(needle.len())
        .position(|window| window == needle)
}

fn rects(app: &TuiApp) -> crate::layout::ShellRects {
    app.regions.rects
}

fn simple_app(names: &[&str]) -> TuiApp {
    let mut app = fleet_app(names);
    assert_eq!(
        app.run_command(Command::ToggleSimpleMode),
        AppAction::Terminal(TerminalAction::None)
    );
    app
}

#[test]
fn one_tab_bar_names_every_pane_and_its_f_key_at_every_size() {
    for (width, height) in SIZES {
        let mut app = fleet_app(&["ada"]);
        let buf = draw(&mut app, width, height);
        let bar = row_text(&buf, 1);
        assert!(bar.starts_with(TAB_BAR), "{width}x{height}: {bar:?}");
    }
}

#[test]
fn the_simple_layout_drops_the_view_segment_and_keeps_the_rest() {
    for (width, height) in SIZES {
        let mut app = simple_app(&["ada"]);
        let buf = draw(&mut app, width, height);
        let bar = row_text(&buf, 1);
        assert!(!bar.contains("F3 View"), "{width}x{height}: {bar:?}");
        assert!(
            bar.starts_with(
                "F2 Fleet │ F4 Bot │ F5 Script │ F6 Map │ F7 Chat │ F8 Config │ F9 Log"
            ),
            "{width}x{height}: {bar:?}"
        );
    }
}

#[test]
fn the_f_keys_sweep_left_to_right() {
    for (key, screen) in [
        (4, Screen::Bot),
        (5, Screen::Script),
        (6, Screen::Map),
        (7, Screen::Chat),
        (8, Screen::Config),
        (9, Screen::Logs),
    ] {
        let mut app = fleet_app(&["ada"]);
        let action = press(&mut app, f(key));
        assert_eq!(
            (app.screen, app.key_focus),
            (screen, Pane::Detail),
            "F{key}"
        );
        assert_eq!(
            action == AppAction::Map(crate::app::MapAction::MapOpen),
            screen == Screen::Map,
            "F{key}: only the Map tab opens the catalogue"
        );
        assert_eq!(screen.key(), format!("F{key}"));
    }
    let mut app = fleet_app(&["ada"]);
    press(&mut app, f(4));
    press(&mut app, f(2));
    assert_eq!(app.key_focus, Pane::Fleet);
    press(&mut app, f(3));
    assert_eq!(app.key_focus, Pane::View);
}

#[test]
fn the_full_layout_has_fleet_view_and_inspector_left_to_right() {
    let mut app = fleet_app(&["ada"]);
    let buf = draw(&mut app, 120, 40);
    let found = rects(&app);
    assert_eq!(
        found.fleet.width + found.view.width + found.detail.width,
        120
    );
    assert_eq!([found.fleet.x, found.view.x, found.detail.x], [0, 34, 84]);
    let fleet = col_of(&buf, 2, " FLEET ").expect("the Fleet title");
    let view = col_of(&buf, 2, " VIEW · 3D ").expect("the View title");
    assert!(fleet < view);
    for rect in [found.fleet, found.view] {
        assert_eq!(buf[(rect.x, rect.y)].symbol(), "┌");
    }
}

#[test]
fn the_view_pane_off_says_so_and_asks_for_nothing() {
    let mut app = fleet_app(&["ada"]);
    app.arrange.view_mode = ViewMode::Off;
    let buf = draw(&mut app, 120, 40);
    let screen: String = (0..40)
        .map(|y| row_text(&buf, y))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(screen.contains("Nothing is drawn here"), "{screen}");
    assert!(!app.radar_visible());
    assert!(!app.map_active);
}

#[test]
fn the_large_minimap_sits_above_the_inspector_tab_and_m_hides_it() {
    let mut app = fleet_app(&["ada"]);
    let buf = draw(&mut app, 160, 45);
    let found = rects(&app);
    assert_eq!(found.minimap, Rect::new(120, 2, 40, 16));
    assert!(col_of(&buf, 2, "MINIMAP").is_some());
    app.focus_pane(Pane::Detail);
    assert_eq!(
        shift(&mut app, 'M'),
        AppAction::Terminal(TerminalAction::None)
    );
    draw(&mut app, 160, 45);
    assert!(rects(&app).minimap.is_empty());
    assert_eq!(rects(&app).detail.y, 2);
    shift(&mut app, 'M');
    draw(&mut app, 160, 45);
    assert!(!rects(&app).minimap.is_empty());
}

#[test]
fn the_minimap_is_refused_below_large_and_in_the_simple_layout() {
    let mut app = fleet_app(&["ada"]);
    draw(&mut app, 120, 40);
    app.focus_pane(Pane::Detail);
    let AppAction::Session(SessionAction::Refused(refusal)) = shift(&mut app, 'M') else {
        panic!("M below Large is refused");
    };
    assert!(refusal.reason.contains("Large"), "{}", refusal.reason);
    let mut app = simple_app(&["ada"]);
    draw(&mut app, 160, 45);
    assert!(matches!(
        app.run_command(Command::ToggleMinimap),
        AppAction::Session(SessionAction::Refused(_))
    ));
}

#[test]
fn brackets_hide_the_fleet_column_and_the_inspector() {
    let mut app = fleet_app(&["ada"]);
    draw(&mut app, 160, 45);
    press(&mut app, KeyCode::Char('['));
    draw(&mut app, 160, 45);
    assert!(rects(&app).fleet.is_empty());
    assert_eq!(rects(&app).view.x, 0);
    assert_ne!(
        app.key_focus,
        Pane::Fleet,
        "keys never sit on a hidden pane"
    );
    press(&mut app, KeyCode::Char('['));
    draw(&mut app, 160, 45);
    assert_eq!(rects(&app).fleet.width, 40);
    press(&mut app, KeyCode::Char(']'));
    draw(&mut app, 160, 45);
    assert!(rects(&app).detail.is_empty() && rects(&app).minimap.is_empty());
    assert_eq!(rects(&app).view.width, 120);
}

#[test]
fn a_hidden_inspector_opens_over_the_view_for_an_f_key_and_esc_closes_it() {
    let mut app = fleet_app(&["ada"]);
    draw(&mut app, 100, 30);
    assert!(rects(&app).detail.is_empty(), "hidden below 120 columns");
    press(&mut app, f(5));
    draw(&mut app, 100, 30);
    assert_eq!(rects(&app).detail.width, 36);
    assert_eq!(app.key_focus, Pane::Detail);
    assert_eq!(app.screen, Screen::Script);
    press(&mut app, KeyCode::Esc);
    assert_eq!(app.key_focus, Pane::View);
    draw(&mut app, 100, 30);
    assert!(rects(&app).detail.is_empty());
    press(&mut app, KeyCode::Char(']'));
    draw(&mut app, 100, 30);
    assert_eq!(rects(&app).detail.width, 36, "] shows it for good");
}

#[test]
fn the_focused_panes_f_key_again_zooms_it_and_esc_goes_back() {
    let mut app = fleet_app(&["ada"]);
    draw(&mut app, 120, 40);
    press(&mut app, f(2));
    let buf = draw(&mut app, 120, 40);
    assert_eq!(rects(&app).fleet.width, 120, "the Fleet is the whole body");
    assert!(rects(&app).view.is_empty() && rects(&app).detail.is_empty());
    assert!(
        (2..12).any(|y| col_of(&buf, y, " queue ").is_some()),
        "the full table has its queue column"
    );
    press(&mut app, KeyCode::Esc);
    draw(&mut app, 120, 40);
    assert_eq!(rects(&app).fleet.width, 34);
    press(&mut app, f(3));
    press(&mut app, f(3));
    draw(&mut app, 120, 40);
    assert_eq!(rects(&app).view.width, 120);
    press(&mut app, f(4));
    assert_eq!(app.arrange.zoom, None, "another pane ends the zoom");
    press(&mut app, f(4));
    draw(&mut app, 120, 40);
    assert_eq!(rects(&app).detail.width, 120);
    press(&mut app, KeyCode::Esc);
    draw(&mut app, 120, 40);
    assert_eq!(rects(&app).detail.width, 36);
}

#[test]
fn compact_slides_the_fleet_drawer_over_the_left_and_enter_or_esc_closes_it() {
    let mut app = fleet_app(&["ada"]);
    draw(&mut app, 80, 24);
    assert_eq!(
        rects(&app).fleet,
        Rect::new(0, 2, 42, 18),
        "keys start on the Fleet"
    );
    assert_eq!(rects(&app).detail.x, 42);
    let buf = draw(&mut app, 80, 24);
    assert!(col_of(&buf, 2, " FLEET ").is_some());
    press(&mut app, KeyCode::Esc);
    draw(&mut app, 80, 24);
    assert!(rects(&app).fleet.is_empty());
    assert_eq!(rects(&app).detail.width, 80);
    press(&mut app, f(2));
    draw(&mut app, 80, 24);
    assert_eq!(rects(&app).fleet.width, 42);
    press(&mut app, KeyCode::Enter);
    draw(&mut app, 80, 24);
    assert!(
        rects(&app).fleet.is_empty(),
        "Enter shows the bot and closes the drawer"
    );
    assert_eq!(app.key_focus, Pane::Detail);
}

#[test]
fn compact_f2_again_zooms_the_fleet_to_the_full_width_and_esc_steps_back() {
    let mut app = fleet_app(&["ada"]);
    draw(&mut app, 80, 24);
    press(&mut app, f(2));
    draw(&mut app, 80, 24);
    assert_eq!(rects(&app).fleet, Rect::new(0, 2, 80, 18));
    press(&mut app, KeyCode::Esc);
    draw(&mut app, 80, 24);
    assert_eq!(rects(&app).fleet.width, 42);
    press(&mut app, KeyCode::Esc);
    draw(&mut app, 80, 24);
    assert!(rects(&app).fleet.is_empty());
}

#[test]
fn compact_f3_makes_the_view_the_main_pane_and_the_drawer_returns_to_it() {
    let mut app = fleet_app(&["ada"]);
    draw(&mut app, 80, 24);
    press(&mut app, KeyCode::Esc);
    press(&mut app, f(3));
    draw(&mut app, 80, 24);
    assert_eq!(rects(&app).view, Rect::new(0, 2, 80, 18));
    assert!(rects(&app).detail.is_empty());
    press(&mut app, f(2));
    draw(&mut app, 80, 24);
    assert_eq!(
        rects(&app).view.x,
        42,
        "the drawer sits left of the View pane"
    );
    press(&mut app, KeyCode::Esc);
    assert_eq!(
        app.key_focus,
        Pane::View,
        "Esc returns to the main pane it left"
    );
}

#[test]
fn the_simple_layout_is_fleet_and_the_active_tab_with_all_the_command_surfaces() {
    let mut app = simple_app(&["ada", "bjorn"]);
    let buf = draw(&mut app, 160, 45);
    let found = rects(&app);
    assert!(found.view.is_empty() && found.minimap.is_empty());
    assert_eq!(found.fleet.width + found.detail.width, 160);
    assert_eq!(found.fleet.width, 40);
    let screen: String = (0..45)
        .map(|y| row_text(&buf, y))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(screen.contains("[+New N]"), "{screen}");
    assert!(
        screen.contains("[Start T]") || screen.contains("[More ."),
        "{screen}"
    );
    assert!(!screen.contains("MINIMAP") && !screen.contains("VIEW"));
    assert!(
        app.look.take_simple_write() == Some(true),
        "the choice is saved"
    );
}

#[test]
fn the_simple_layout_has_no_view_pane_to_focus() {
    let mut app = simple_app(&["ada"]);
    draw(&mut app, 120, 40);
    let AppAction::Session(SessionAction::Refused(refusal)) = press(&mut app, f(3)) else {
        panic!("F3 has no View pane to show");
    };
    assert!(
        refusal.reason.contains("simple layout"),
        "{}",
        refusal.reason
    );
    let mut seen = Vec::new();
    for _ in 0..6 {
        press(&mut app, KeyCode::Tab);
        draw(&mut app, 120, 40);
        seen.push(app.key_focus);
    }
    assert!(!seen.contains(&Pane::View), "{seen:?}");
    assert!(seen.contains(&Pane::Fleet) && seen.contains(&Pane::Detail));
}

#[test]
fn toggling_the_layout_moves_the_keys_off_a_pane_that_goes_away_and_back_again() {
    let mut app = fleet_app(&["ada"]);
    draw(&mut app, 120, 40);
    press(&mut app, f(3));
    assert_eq!(app.key_focus, Pane::View);
    app.run_command(Command::ToggleSimpleMode);
    draw(&mut app, 120, 40);
    assert_ne!(app.key_focus, Pane::View);
    assert!(rects(&app).view.is_empty());
    app.run_command(Command::ToggleSimpleMode);
    draw(&mut app, 120, 40);
    assert!(!rects(&app).view.is_empty());
    assert_eq!(app.look.take_simple_write(), Some(false));
}

#[test]
fn a_saved_simple_choice_from_the_panel_switches_the_layout_on_the_next_draw() {
    let mut app = fleet_app(&["ada"]);
    draw(&mut app, 120, 40);
    assert!(!rects(&app).view.is_empty());
    app.look.follow(frontend_core::ThemePreset::Amber, true);
    draw(&mut app, 120, 40);
    assert!(rects(&app).view.is_empty());
}

#[test]
fn the_config_tab_holds_the_popups_the_layout_and_the_theme() {
    let mut app = fleet_app(&["ada"]);
    press(&mut app, f(8));
    let buf = draw(&mut app, 120, 40);
    let screen: String = (0..40)
        .map(|y| row_text(&buf, y))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(screen.contains("Layout: full (L)"), "{screen}");
    assert!(screen.contains("Theme: amber (c)"), "{screen}");
    press(&mut app, KeyCode::Char('c'));
    assert_eq!(app.look.theme, frontend_core::ThemePreset::Green);
    shift(&mut app, 'L');
    assert!(app.look.simple_mode);
    let buf = draw(&mut app, 120, 40);
    assert!(row_text(&buf, 1).contains("F2 Fleet │ F4 Bot"));
    press(&mut app, KeyCode::Char('o'));
    assert!(
        app.settings_state.open,
        "o opens Settings from the Config tab"
    );
}

#[test]
fn every_bot_tab_key_still_works_on_its_tab() {
    let mut app = fleet_app(&["ada"]);
    press(&mut app, f(4));
    press(&mut app, KeyCode::Char('o'));
    assert!(app.settings_state.open, "the Bot tab's own settings key");
}

#[test]
fn the_view_pane_hosts_the_map_while_the_map_tab_holds_its_controls() {
    let mut app = fleet_app(&["ada"]);
    assert_eq!(
        press(&mut app, f(6)),
        AppAction::Map(crate::app::MapAction::MapOpen)
    );
    let buf = draw(&mut app, 120, 40);
    let found = rects(&app);
    assert!(col_of(&buf, found.view.y, "Map · plane")
        .is_some_and(|col| col >= usize::from(found.view.x)));
    assert!(
        col_of(&buf, found.detail.y, " MAP ").is_some_and(|col| col >= usize::from(found.detail.x))
    );
    let map = app.regions.map;
    assert!(
        !map.is_empty() && found.view.contains(map.as_position()),
        "map clicks land in the View pane"
    );
    assert_eq!(app.arrange.view_mode, ViewMode::Map);
    press(&mut app, f(4));
    assert_eq!(
        app.arrange.view_mode,
        ViewMode::ThreeD,
        "leaving the tab gives the View back"
    );
    assert!(!app.map_active);
}

#[test]
fn v_cycles_the_view_mode_and_the_map_follows_wherever_it_is_hosted() {
    let mut app = fleet_app(&["ada"]);
    draw(&mut app, 120, 40);
    press(&mut app, f(3));
    assert_eq!(
        press(&mut app, KeyCode::Char('v')),
        AppAction::Map(crate::app::MapAction::MapOpen)
    );
    assert_eq!((app.screen, app.key_focus), (Screen::Map, Pane::View));
    draw(&mut app, 120, 40);
    assert!(app.map_split());
    press(&mut app, KeyCode::Char('v'));
    assert_eq!(app.arrange.view_mode, ViewMode::Off);
    let buf = draw(&mut app, 120, 40);
    assert!(!app.map_split());
    assert!(col_of(&buf, rects(&app).view.y, " VIEW · off ").is_some());
    let full_map = col_of(&buf, rects(&app).detail.y, "Map · plane");
    assert!(
        full_map.is_some(),
        "the Inspector shows the whole map while the View is off"
    );
}

#[test]
fn the_view_pane_keybar_names_its_keys() {
    let mut app = fleet_app(&["ada"]);
    draw(&mut app, 120, 40);
    app.focus_pane(Pane::View);
    let buf = draw(&mut app, 120, 40);
    let footer = row_text(&buf, 39);
    assert!(
        footer.contains("v view mode") && footer.contains("M minimap"),
        "{footer:?}"
    );
}

fn inside_any(rect: Rect, panes: &[Rect]) -> bool {
    panes.iter().any(|pane| {
        !pane.is_empty()
            && pane.contains(rect.as_position())
            && pane.contains((rect.right() - 1, rect.bottom() - 1).into())
    })
}

#[test]
fn hit_regions_follow_every_resize_and_never_point_outside_the_new_layout() {
    let mut app = fleet_app(&["ada", "bjorn"]);
    for (width, height) in [
        (120, 40),
        (80, 24),
        (160, 45),
        (100, 30),
        (200, 56),
        (80, 24),
    ] {
        draw(&mut app, width, height);
        let area = Rect::new(0, 0, width, height);
        let regions = &app.regions;
        assert_eq!(regions.area, area);
        assert_eq!(regions.class, SizeClass::of(area));
        assert_eq!(
            regions.rects,
            shell_rects(area, regions.class, &app.layout_spec(regions.class))
        );
        let found = regions.rects;
        for (rect, tab) in &regions.tabs {
            assert_eq!(rect.y, 1, "{width}x{height}: {tab:?}");
            assert!(
                rect.right() <= width,
                "{width}x{height}: {tab:?} past the edge"
            );
        }
        assert_eq!(regions.tabs.len(), 8, "{width}x{height}");
        let panes = [
            found.header,
            found.fleet,
            found.view,
            found.detail,
            found.minimap,
            found.drawer,
            found.footer,
        ];
        for (rect, command) in &regions.buttons {
            assert!(
                inside_any(*rect, &panes),
                "{width}x{height}: {command:?} at {rect:?} sits in no pane"
            );
        }
        assert!(regions.fleet_rows.is_empty() || inside_any(regions.fleet_rows, &[found.fleet]));
        assert!(regions.map.is_empty() || inside_any(regions.map, &[found.view, found.detail]));
        assert!(
            regions.log_rows.is_empty()
                || inside_any(regions.log_rows, &[found.drawer, found.detail, found.view])
        );
    }
}

#[test]
fn a_click_lands_on_the_pane_the_last_draw_put_there_not_the_one_before_the_resize() {
    let mut app = fleet_app(&["ada"]);
    draw(&mut app, 120, 40);
    let inspector = rects(&app).detail;
    draw(&mut app, 80, 24);
    press(&mut app, KeyCode::Esc);
    draw(&mut app, 80, 24);
    assert!(
        inspector.x >= 80,
        "the old Inspector column is off the new screen"
    );
    let before = app.key_focus;
    let (rect, _) = *app
        .regions
        .tabs
        .iter()
        .find(|(_, tab)| *tab == Tab::View)
        .expect("the View tab");
    app.on_click(rect.x, rect.y);
    assert_ne!(app.key_focus, before, "the View tab at its new place works");
    assert_eq!(app.key_focus, Pane::View);
}
