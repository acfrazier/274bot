//! The 3D viewport in the shell: what it asks of the core and when (the
//! zero-cost guarantee), that it is the View pane's default mode, and the
//! client-synced camera input.

use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

use crate::app::{AppAction, TuiApp};
use crate::arrange::ViewMode;
use crate::commands::Command;
use crate::layout::Pane;
use crate::vector::scene::camera::{Angles, HOME, PITCH_STEP, YAW_STEP};
use crate::vector::scene::fixture;

use super::tests::{draw, fleet_app, press, screen_text};

/// Two bots, `bjorn` selected, with a ready Lumbridge scene copied in (what
/// the pump does while the viewport is demanded).
fn scene_app() -> TuiApp {
    let mut app = fleet_app(&["ada", "bjorn"]);
    app.names = vec!["ada".to_owned(), "bjorn".to_owned()];
    app.select_bot("bjorn");
    app.scene.input = fixture::lumbridge();
    app.scene
        .camera
        .observe(Angles::new(512, 200), Instant::now());
    app
}

fn with_view_focus(mut app: TuiApp) -> TuiApp {
    draw(&mut app, 120, 40);
    press(&mut app, KeyCode::F(3));
    assert_eq!(app.key_focus, Pane::View);
    app
}

fn mouse(app: &mut TuiApp, kind: MouseEventKind, column: u16, row: u16) -> AppAction {
    app.on_mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    })
}

#[test]
fn the_view_pane_starts_in_3d_and_v_cycles_3d_map_off() {
    let mut app = fleet_app(&["ada"]);
    assert_eq!(app.arrange.view_mode, ViewMode::ThreeD);
    draw(&mut app, 120, 40);
    press(&mut app, KeyCode::F(3));
    for expected in [ViewMode::Map, ViewMode::Off, ViewMode::ThreeD] {
        press(&mut app, KeyCode::Char('v'));
        assert_eq!(app.arrange.view_mode, expected);
    }
}

#[test]
fn only_the_selected_bot_is_demanded_while_the_viewport_is_on_screen() {
    let mut app = scene_app();
    assert_eq!(
        app.scene_demand(),
        None,
        "nothing is on screen before a draw"
    );
    draw(&mut app, 120, 40);
    assert_eq!(
        app.scene_demand().as_deref(),
        Some("bjorn"),
        "the selected bot, and not ada"
    );
    app.focused = Some(0);
    assert_eq!(
        app.scene_demand().as_deref(),
        Some("ada"),
        "the demand follows the selection"
    );
    app.focused = None;
    assert_eq!(app.scene_demand(), None, "no bot selected, nobody demanded");
}

#[test]
fn a_view_that_is_off_map_or_simple_demands_nothing_and_allocates_nothing() {
    for mode in [ViewMode::Off, ViewMode::Map] {
        let mut app = scene_app();
        app.arrange.view_mode = mode;
        draw(&mut app, 120, 40);
        assert_eq!(app.scene_demand(), None, "{mode:?}");
        assert!(!app.scene_visible() && !app.scene.allocated(), "{mode:?}");
    }
    let mut app = scene_app();
    assert_eq!(app.run_command(Command::ToggleSimpleMode), AppAction::None);
    draw(&mut app, 120, 40);
    assert_eq!(
        app.scene_demand(),
        None,
        "the simple layout has no View pane"
    );
    assert!(!app.scene_visible() && !app.scene.allocated());
}

#[test]
fn leaving_3d_withdraws_the_demand_at_once() {
    let mut app = with_view_focus(scene_app());
    assert!(app.scene_demand().is_some());
    press(&mut app, KeyCode::Char('v'));
    assert_eq!(app.scene_demand(), None, "before the next draw");
    draw(&mut app, 120, 40);
    assert_eq!(app.scene_demand(), None);
    press(&mut app, KeyCode::Char('v'));
    press(&mut app, KeyCode::Char('v'));
    assert_eq!(app.arrange.view_mode, ViewMode::ThreeD);
    draw(&mut app, 120, 40);
    assert!(app.scene_demand().is_some());
}

#[test]
fn a_pane_too_small_for_3d_demands_nothing() {
    let mut app = scene_app();
    draw(&mut app, 80, 24);
    assert_eq!(
        app.scene_demand(),
        None,
        "Compact shows the Inspector, not the View"
    );
    press(&mut app, KeyCode::F(3));
    let buf = draw(&mut app, 80, 24);
    assert!(
        app.scene_demand().is_some(),
        "Compact with the View as its main pane"
    );
    assert!(screen_text(&buf).contains("VIEW"));
}

#[test]
fn a_ready_scene_paints_in_the_view_pane_and_wants_the_governors_poll() {
    let mut app = scene_app();
    let buf = draw(&mut app, 120, 40);
    let screen = screen_text(&buf);
    assert!(screen.contains("VIEW · 3D"), "{screen}");
    assert!(screen.contains("3D · follow · zoom 1.0×"), "{screen}");
    assert!(screen.contains("HP 10/10"), "{screen}");
    assert!(app.scene_visible() && app.scene.allocated());
    app.arrange.view_mode = ViewMode::Off;
    draw(&mut app, 120, 40);
    assert!(!app.scene_visible());
}

#[test]
fn a_bot_whose_scene_is_not_ready_waits_and_still_asks_for_it() {
    let mut app = scene_app();
    app.scene.input.release();
    let buf = draw(&mut app, 120, 40);
    assert!(screen_text(&buf).contains("Waiting for the scene"));
    assert_eq!(app.scene_demand().as_deref(), Some("bjorn"));
    assert!(!app.scene_visible() && !app.scene.allocated());
}

#[test]
fn an_arrow_orbits_the_clients_camera_from_the_angles_it_reports() {
    let mut app = with_view_focus(scene_app());
    assert_eq!(
        press(&mut app, KeyCode::Left),
        AppAction::Camera {
            yaw: 512 - YAW_STEP,
            pitch: 200
        }
    );
    assert_eq!(
        press(&mut app, KeyCode::Left),
        AppAction::Camera {
            yaw: 512 - 2 * YAW_STEP,
            pitch: 200
        },
        "a second press builds on the first before the client answers"
    );
    assert_eq!(
        press(&mut app, KeyCode::Up),
        AppAction::Camera {
            yaw: 512 - 2 * YAW_STEP,
            pitch: 200 + PITCH_STEP
        }
    );
    assert_eq!(
        press(&mut app, KeyCode::Right),
        AppAction::Camera {
            yaw: 512 - YAW_STEP,
            pitch: 200 + PITCH_STEP
        }
    );
    assert_eq!(
        press(&mut app, KeyCode::Char('0')),
        AppAction::Camera {
            yaw: HOME.yaw,
            pitch: HOME.pitch
        }
    );
}

#[test]
fn with_no_input_the_view_only_mirrors_the_client_and_writes_nothing() {
    let mut app = with_view_focus(scene_app());
    assert!(app.scene.camera.follows());
    app.scene
        .camera
        .observe(Angles::new(900, 300), Instant::now());
    draw(&mut app, 120, 40);
    assert_eq!(app.scene.camera.angles(), Angles::new(900, 300));
    assert!(app.scene.camera.follows());
    for code in [KeyCode::Enter, KeyCode::Char('x'), KeyCode::Char('v')] {
        assert_ne!(
            std::mem::discriminant(&press(&mut app, code)),
            std::mem::discriminant(&AppAction::Camera { yaw: 0, pitch: 0 })
        );
    }
}

#[test]
fn the_arrows_orbit_only_while_the_view_pane_has_the_keys_and_the_scene_is_ready() {
    let mut app = scene_app();
    draw(&mut app, 120, 40);
    assert_eq!(app.key_focus, Pane::Fleet);
    assert_eq!(
        press(&mut app, KeyCode::Left),
        AppAction::None,
        "the Fleet moves its cursor"
    );
    let mut app = with_view_focus(scene_app());
    app.scene.input.release();
    assert_eq!(
        press(&mut app, KeyCode::Left),
        AppAction::None,
        "no scene, no camera to write"
    );
}

#[test]
fn a_drag_orbits_and_the_wheel_zooms() {
    let mut app = with_view_focus(scene_app());
    let area = app.scene.area;
    let (col, row) = (area.x + 10, area.y + 5);
    assert_eq!(
        mouse(
            &mut app,
            MouseEventKind::Drag(MouseButton::Left),
            col + 3,
            row
        ),
        AppAction::None,
        "a drag that began elsewhere does nothing"
    );
    mouse(&mut app, MouseEventKind::Down(MouseButton::Left), col, row);
    let action = mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        col + 2,
        row,
    );
    assert!(
        matches!(action, AppAction::Camera { yaw, pitch } if yaw < 512 && pitch == 200),
        "dragging right turns the camera left: {action:?}"
    );
    mouse(
        &mut app,
        MouseEventKind::Up(MouseButton::Left),
        col + 2,
        row,
    );
    assert_eq!(
        mouse(
            &mut app,
            MouseEventKind::Drag(MouseButton::Left),
            col + 5,
            row
        ),
        AppAction::None,
        "the release ended the drag"
    );
    let zoom = app.scene.camera.zoom();
    mouse(&mut app, MouseEventKind::ScrollUp, col, row);
    assert!(app.scene.camera.zoom() > zoom);
}

#[test]
fn zoom_keys_change_the_viewports_own_zoom_and_write_nothing() {
    let mut app = with_view_focus(scene_app());
    let key =
        |app: &mut TuiApp, c: char| app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    assert_eq!(key(&mut app, '+'), AppAction::None);
    assert!(app.scene.camera.zoom() > 1.0);
    assert_eq!(key(&mut app, '-'), AppAction::None);
    assert_eq!(key(&mut app, '-'), AppAction::None);
    assert!(app.scene.camera.zoom() < 1.0);
}
