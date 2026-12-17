//! Pointing at the 3D viewport and acting through it: hover, selection,
//! WATCH and CONTROL, the minimenu, walk-click and camera-relative steps.

use crate::app::TerminalAction;
use crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use frontend_core::scripts::ScriptRunState;
use frontend_core::OpRef;
use nav_planner::tile::Tile;
use ratatui::style::Color;

use crate::app::{wasd_step, AppAction, Control, GameAct, TuiApp};
use crate::overlay::{ConfirmKind, ContextItem, Modal};
use crate::vector::scene::fixture::{self, npc, HERE};
use crate::vector::scene::{Reticle, Target};

use super::scene_tests::{scene_app, with_view_focus};
use super::tests::{draw, press, screen_text};

fn mouse(app: &mut TuiApp, kind: MouseEventKind, col: u16, row: u16) -> AppAction {
    app.on_mouse(MouseEvent {
        kind,
        column: col,
        row,
        modifiers: KeyModifiers::NONE,
    })
}

fn click(app: &mut TuiApp, (col, row): (u16, u16)) -> AppAction {
    mouse(app, MouseEventKind::Down(MouseButton::Left), col, row);
    mouse(app, MouseEventKind::Up(MouseButton::Left), col, row)
}

fn is_game(action: &AppAction) -> bool {
    if let AppAction::Terminal(TerminalAction::Batch(actions)) = action {
        return actions.iter().any(is_game);
    }
    matches!(
        action,
        AppAction::Map(crate::app::MapAction::Op(..))
            | AppAction::Map(crate::app::MapAction::WalkNearest(_))
            | AppAction::Map(crate::app::MapAction::WalkTile(_))
            | AppAction::Map(crate::app::MapAction::ArmWalk(_))
    )
}

fn hans() -> OpRef {
    npc(1)
}

/// A viewport app with the scene painted once, so its pick list is filled.
fn viewport() -> TuiApp {
    let mut app = with_view_focus(scene_app());
    app.here = Some(HERE);
    draw(&mut app, 120, 40);
    app
}

/// The terminal cell at the middle of `target`'s mark, checked to pick it.
fn cell_of(app: &TuiApp, target: OpRef) -> (u16, u16) {
    let Some(Reticle::Frame(rect)) = app.scene.reticle(Target::Entity(target)) else {
        panic!("{target:?} is not on screen");
    };
    let (col, row) = (
        (rect.col + rect.cols / 2) as u16,
        (rect.row + rect.rows / 2) as u16,
    );
    assert_eq!(
        app.scene.pick(col, row).first(),
        Some(&Target::Entity(target)),
        "the middle of {target:?} points at it"
    );
    (app.scene.area.x + col, app.scene.area.y + row)
}

/// A terminal cell whose top hit is a ground tile (nothing standing there).
fn ground_cell(app: &TuiApp) -> ((u16, u16), api::snapshot::WorldTile) {
    let area = app.scene.area;
    for row in (0..area.height).rev() {
        for col in 0..area.width {
            if let Some(Target::Tile(tile)) = app.scene.pick(col, row).first() {
                return ((area.x + col, area.y + row), *tile);
            }
        }
    }
    panic!("no ground in view");
}

fn click_on(app: &mut TuiApp, target: OpRef) -> AppAction {
    let cell = cell_of(app, target);
    click(app, cell)
}

fn move_onto(app: &mut TuiApp, target: OpRef) {
    let cell = cell_of(app, target);
    move_to(app, cell);
}

fn move_to(app: &mut TuiApp, (col, row): (u16, u16)) {
    mouse(app, MouseEventKind::Moved, col, row);
}

fn modal_labels(app: &TuiApp) -> Vec<String> {
    match &app.modal {
        Some(Modal::Context(menu)) => menu
            .items
            .iter()
            .map(|item| match item {
                ContextItem::Scene(row) => row.label.clone(),
                other => panic!("{other:?}"),
            })
            .collect(),
        other => panic!("no minimenu: {other:?}"),
    }
}

#[test]
fn the_viewport_starts_in_watch_and_g_toggles_control() {
    let mut app = viewport();
    assert_eq!(app.control(), Control::Watch);
    press(&mut app, KeyCode::Char('g'));
    assert_eq!(app.control(), Control::Control);
    assert!(screen_text(&draw(&mut app, 120, 40)).contains("● CONTROL"));
    press(&mut app, KeyCode::Char('g'));
    assert!(screen_text(&draw(&mut app, 120, 40)).contains("○ WATCH"));
}

/// Record `action`, declining the prompt it may have opened.
fn record(app: &mut TuiApp, actions: &mut Vec<AppAction>, action: AppAction) -> bool {
    actions.push(action);
    let asked = matches!(app.modal, Some(Modal::Confirm(_)));
    if asked {
        actions.push(press(app, KeyCode::Char('n')));
    }
    asked
}

#[test]
fn watch_sends_no_game_action_whatever_the_operator_does() {
    let mut app = viewport();
    let cell = cell_of(&app, hans());
    let (ground, _) = ground_cell(&app);
    let mut actions = Vec::new();
    let mut asked = 0;
    move_to(&mut app, cell);
    let click_hans = click(&mut app, cell);
    record(&mut app, &mut actions, click_hans);
    let click_ground = click(&mut app, ground);
    record(&mut app, &mut actions, click_ground);
    for code in ['w', 'a', 's', 'd', 'W'] {
        let action = press(&mut app, KeyCode::Char(code));
        asked += usize::from(record(&mut app, &mut actions, action));
    }
    let action = press(&mut app, KeyCode::Enter);
    record(&mut app, &mut actions, action);
    press(&mut app, KeyCode::Esc);
    for row in 0..7 {
        move_to(&mut app, cell);
        press(&mut app, KeyCode::Char('m'));
        for _ in 0..row {
            press(&mut app, KeyCode::Down);
        }
        let action = press(&mut app, KeyCode::Enter);
        asked += usize::from(record(&mut app, &mut actions, action));
        app.modal = None;
    }
    assert_eq!(
        asked, 5,
        "W, Talk-to, Attack, Walk here and WalkTo each asked"
    );
    assert!(
        !actions.iter().any(is_game),
        "no game action in WATCH: {actions:?}"
    );
    assert_eq!(app.control(), Control::Watch);
}

#[test]
fn hovering_names_the_target_in_the_hud_and_marks_it() {
    let mut app = viewport();
    move_onto(&mut app, hans());
    assert_eq!(app.hover(), Some(Target::Entity(hans())));
    assert_eq!(
        app.hover_line(),
        "Talk-to Hans / 6 more options",
        "Talk-to, Attack, Examine, Walk here, WalkTo, Follow, Cancel"
    );
    let buf = draw(&mut app, 120, 40);
    let area = app.scene.area;
    assert!(
        super::tests::row_text(&buf, area.y).contains("Talk-to Hans / 6 more options"),
        "the HUD's first row"
    );
    let Some(Reticle::Frame(rect)) = app.scene.reticle(Target::Entity(hans())) else {
        panic!("hans is on screen");
    };
    let corner = &buf[(area.x + rect.col as u16, area.y + rect.row as u16)];
    assert_eq!((corner.symbol(), corner.fg), ("┌", Color::Yellow));
    move_to(&mut app, (area.x, area.y));
    assert_eq!(app.hover_line(), "", "the corner of the scope has nothing");
}

#[test]
fn the_pointer_leaving_the_viewport_clears_the_hover() {
    let mut app = viewport();
    move_onto(&mut app, hans());
    assert!(app.hover().is_some());
    move_to(&mut app, (0, 0));
    assert_eq!(app.hover(), None);
}

#[test]
fn a_left_click_in_watch_selects_and_the_bot_tab_shows_the_target() {
    let mut app = viewport();
    let action = click_on(&mut app, hans());
    assert_eq!(action, AppAction::Terminal(TerminalAction::None));
    assert_eq!(app.selected(), Some(Target::Entity(hans())));
    press(&mut app, KeyCode::F(4));
    let screen = screen_text(&draw(&mut app, 120, 40));
    assert!(screen.contains("target: Hans (selected)"), "{screen}");
    assert!(screen.contains("tiles away"), "{screen}");
    assert!(screen.contains("view: WATCH"), "{screen}");
}

#[test]
fn a_press_that_turns_the_view_is_not_a_click() {
    let mut app = viewport();
    press(&mut app, KeyCode::Char('g'));
    let (col, row) = cell_of(&app, hans());
    mouse(&mut app, MouseEventKind::Down(MouseButton::Left), col, row);
    let turned = mouse(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        col + 2,
        row,
    );
    assert!(matches!(
        turned,
        AppAction::Map(crate::app::MapAction::Camera { .. })
    ));
    let released = mouse(
        &mut app,
        MouseEventKind::Up(MouseButton::Left),
        col + 2,
        row,
    );
    assert_eq!(released, AppAction::Terminal(TerminalAction::None));
    assert_eq!(app.selected(), None);
}

#[test]
fn the_minimenu_lists_the_targets_actions_then_the_fixed_rows() {
    let app = viewport();
    let labels: Vec<_> = app
        .menu_rows(Target::Entity(hans()))
        .into_iter()
        .map(|row| row.label)
        .collect();
    assert_eq!(
        labels,
        [
            "Talk-to Hans",
            "Attack Hans",
            "Examine Hans",
            "Walk here",
            "WalkTo (routed)",
            "Follow with camera",
            "Cancel"
        ]
    );
    let tile = api::snapshot::WorldTile {
        x: 3200,
        z: 3200,
        level: 0,
    };
    let labels: Vec<_> = app
        .menu_rows(Target::Tile(tile))
        .into_iter()
        .map(|row| row.label)
        .collect();
    assert_eq!(labels, ["Walk here", "WalkTo (routed)", "Cancel"]);
    let ops: Vec<_> = app
        .menu_rows(Target::Entity(hans()))
        .into_iter()
        .take(2)
        .filter_map(|row| match row.act {
            crate::app::SceneAct::Game(GameAct {
                kind: crate::app::ActKind::Op { target, operation },
                ..
            }) => Some((target, operation)),
            _ => None,
        })
        .collect();
    assert_eq!(ops, [(hans(), 1), (hans(), 2)], "each row names its slot");
}

#[test]
fn a_right_click_opens_the_minimenu_at_the_pointer_and_never_acts() {
    let mut app = viewport();
    press(&mut app, KeyCode::Char('g'));
    let (col, row) = cell_of(&app, hans());
    let action = mouse(&mut app, MouseEventKind::Down(MouseButton::Right), col, row);
    assert_eq!(action, AppAction::Terminal(TerminalAction::None));
    let Some(Modal::Context(menu)) = &app.modal else {
        panic!("a minimenu opened");
    };
    assert_eq!((menu.title.as_str(), menu.at), ("Hans", (col, row)));
    assert_eq!(
        modal_labels(&app).first().map(String::as_str),
        Some("Talk-to Hans")
    );
}

#[test]
fn m_opens_the_minimenu_and_enter_opens_it_in_watch() {
    let mut app = viewport();
    move_onto(&mut app, hans());
    press(&mut app, KeyCode::Char('m'));
    assert!(matches!(app.modal, Some(Modal::Context(_))));
    press(&mut app, KeyCode::Esc);
    assert!(app.modal.is_none());
    press(&mut app, KeyCode::Enter);
    assert!(matches!(app.modal, Some(Modal::Context(_))));
}

#[test]
fn examine_and_camera_rows_run_in_watch_without_a_prompt() {
    let mut app = viewport();
    move_onto(&mut app, hans());
    press(&mut app, KeyCode::Char('m'));
    for _ in 0..2 {
        press(&mut app, KeyCode::Down);
    }
    let action = press(&mut app, KeyCode::Enter);
    assert_eq!(action, AppAction::Terminal(TerminalAction::None));
    assert!(app.modal.is_none(), "Examine needs no prompt");
    let said = app.error.clone().unwrap_or_default();
    assert!(said.starts_with("Examine Hans"), "{said}");
    press(&mut app, KeyCode::Char('m'));
    for _ in 0..5 {
        press(&mut app, KeyCode::Down);
    }
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        AppAction::Terminal(TerminalAction::None)
    );
    assert!(app.modal.is_none(), "Follow with camera needs no prompt");
    assert_eq!(app.scene.following(), Some(hans()));
    press(&mut app, KeyCode::Char('0'));
    assert_eq!(app.scene.following(), None, "0 gives the camera back");
}

#[test]
fn a_game_row_in_watch_asks_once_then_takes_control_and_runs() {
    let mut app = viewport();
    move_onto(&mut app, hans());
    press(&mut app, KeyCode::Enter);
    let asked = press(&mut app, KeyCode::Enter);
    assert_eq!(
        asked,
        AppAction::Terminal(TerminalAction::None),
        "nothing is sent before the answer"
    );
    let Some(Modal::Confirm(confirm)) = &app.modal else {
        panic!("asks first: {:?}", app.modal);
    };
    assert!(matches!(
        &confirm.kind,
        ConfirmKind::TakeControl { watch: true, script: None, act } if act.label == "Talk-to Hans"
    ));
    let lines = confirm.lines(&app);
    assert_eq!(lines, ["Take control and Talk-to Hans?"]);
    assert_eq!(app.control(), Control::Watch);
    assert_eq!(
        press(&mut app, KeyCode::Char('y')),
        AppAction::Map(crate::app::MapAction::Op(hans(), 1))
    );
    assert_eq!(app.control(), Control::Control);
    let again = click_on(&mut app, hans());
    assert_eq!(
        again,
        AppAction::Map(crate::app::MapAction::Op(hans(), 1)),
        "no second prompt"
    );
    assert!(app.modal.is_none());
}

#[test]
fn declining_the_prompt_sends_nothing_and_stays_in_watch() {
    let mut app = viewport();
    move_onto(&mut app, hans());
    press(&mut app, KeyCode::Char('W'));
    assert!(matches!(app.modal, Some(Modal::Confirm(_))));
    assert_eq!(
        press(&mut app, KeyCode::Char('n')),
        AppAction::Terminal(TerminalAction::None)
    );
    assert_eq!(app.control(), Control::Watch);
}

#[test]
fn control_runs_the_first_action_on_click_and_enter() {
    let mut app = viewport();
    press(&mut app, KeyCode::Char('g'));
    let cell = cell_of(&app, hans());
    assert_eq!(
        click(&mut app, cell),
        AppAction::Map(crate::app::MapAction::Op(hans(), 1))
    );
    move_to(&mut app, cell);
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        AppAction::Map(crate::app::MapAction::Op(hans(), 1))
    );
    let gate = OpRef::Loc {
        typecode: 77,
        x: fixture::BASE.0 + 50,
        z: fixture::BASE.1 + 49,
    };
    assert_eq!(
        click_on(&mut app, gate),
        AppAction::Map(crate::app::MapAction::Op(gate, 1))
    );
}

#[test]
fn control_walks_to_a_clicked_ground_tile_with_the_clients_scene_walk() {
    let mut app = viewport();
    press(&mut app, KeyCode::Char('g'));
    let (cell, tile) = ground_cell(&app);
    assert_eq!(
        click(&mut app, cell),
        AppAction::Map(crate::app::MapAction::WalkNearest(Tile {
            x: tile.x,
            z: tile.z,
            level: tile.level
        }))
    );
}

#[test]
fn w_arms_a_routed_walk_to_the_target_after_clearing_the_maps_pending_pick() {
    let mut app = viewport();
    press(&mut app, KeyCode::Char('g'));
    move_onto(&mut app, hans());
    let action = press(&mut app, KeyCode::Char('W'));
    assert_eq!(
        action,
        AppAction::Map(crate::app::MapAction::ArmWalk(Tile {
            x: fixture::BASE.0 + 49,
            z: fixture::BASE.1 + 53,
            level: 0
        }))
    );
    assert!(app.map_model.pending().is_none());
}

#[test]
fn the_minimenus_routed_row_arms_the_same_walk() {
    let mut app = viewport();
    press(&mut app, KeyCode::Char('g'));
    move_onto(&mut app, hans());
    press(&mut app, KeyCode::Char('m'));
    for _ in 0..4 {
        press(&mut app, KeyCode::Down);
    }
    assert!(matches!(
        press(&mut app, KeyCode::Enter),
        AppAction::Map(crate::app::MapAction::ArmWalk(_))
    ));
}

#[test]
fn a_running_script_asks_once_for_its_run_and_names_what_it_interrupts() {
    let mut app = viewport();
    press(&mut app, KeyCode::Char('g'));
    app.script_state = ScriptRunState::Running;
    let cell = cell_of(&app, hans());
    assert_eq!(
        click(&mut app, cell),
        AppAction::Terminal(TerminalAction::None)
    );
    let Some(Modal::Confirm(confirm)) = &app.modal else {
        panic!("asks first");
    };
    let lines = confirm.lines(&app);
    assert_eq!(lines[0], "Talk-to Hans?");
    assert_eq!(
        lines[1],
        "BOT bjorn is running a script: acting by hand cancels the script's walk and pauses the script."
    );
    press(&mut app, KeyCode::Char('n'));
    assert_eq!(
        click(&mut app, cell),
        AppAction::Terminal(TerminalAction::None),
        "declined: asks again"
    );
    assert_eq!(
        press(&mut app, KeyCode::Char('y')),
        AppAction::Map(crate::app::MapAction::Op(hans(), 1))
    );
    assert_eq!(
        click(&mut app, cell),
        AppAction::Map(crate::app::MapAction::Op(hans(), 1)),
        "once for the run"
    );
    app.script_state = ScriptRunState::Idle;
    app.sync_interaction();
    app.script_state = ScriptRunState::Running;
    assert_eq!(
        click(&mut app, cell),
        AppAction::Terminal(TerminalAction::None),
        "a new run asks again"
    );
    assert!(matches!(app.modal, Some(Modal::Confirm(_))));
}

#[test]
fn changing_the_bot_returns_the_viewport_to_watch() {
    let mut app = viewport();
    press(&mut app, KeyCode::Char('g'));
    click_on(&mut app, hans());
    assert_eq!(app.control(), Control::Control);
    app.select_bot("ada");
    app.sync_interaction();
    assert_eq!(app.control(), Control::Watch);
    assert_eq!((app.hover(), app.selected()), (None, None));
    app.select_bot("bjorn");
    press(&mut app, KeyCode::Char('g'));
    app.select_bot("ada");
    press(&mut app, KeyCode::Char('g'));
    assert_eq!(
        app.control(),
        Control::Control,
        "the first g after the change starts from WATCH"
    );
}

#[test]
fn clicking_a_menu_row_does_not_click_through_to_the_scene() {
    let mut app = viewport();
    press(&mut app, KeyCode::Char('g'));
    let (col, row) = cell_of(&app, hans());
    mouse(&mut app, MouseEventKind::Down(MouseButton::Right), col, row);
    draw(&mut app, 120, 40);
    let regions = app.regions.modal;
    let cancel = (regions.x + 2, regions.y + regions.height - 2);
    let actions = [
        mouse(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            cancel.0,
            cancel.1,
        ),
        mouse(
            &mut app,
            MouseEventKind::Up(MouseButton::Left),
            cancel.0,
            cancel.1,
        ),
    ];
    assert!(app.modal.is_none(), "Cancel closed the menu");
    assert!(!actions.iter().any(is_game), "{actions:?}");
}

#[test]
fn dot_and_comma_step_the_target_nearest_first_and_wrap() {
    let mut app = viewport();
    let gate = OpRef::Loc {
        typecode: 77,
        x: fixture::BASE.0 + 50,
        z: fixture::BASE.1 + 49,
    };
    let order = [
        OpRef::Player { index: 7 },
        OpRef::GroundItem {
            id: 526,
            x: fixture::BASE.0 + 56,
            z: fixture::BASE.1 + 49,
        },
        gate,
        hans(),
    ];
    for expected in order {
        press(&mut app, KeyCode::Char('.'));
        assert_eq!(app.hover(), Some(Target::Entity(expected)));
    }
    assert!(
        app.modal.is_none(),
        "`.` is not the pane menu in the viewport"
    );
    press(&mut app, KeyCode::Char('.'));
    assert_eq!(app.hover(), Some(Target::Entity(order[0])), "wraps");
    press(&mut app, KeyCode::Char(','));
    assert_eq!(app.hover(), Some(Target::Entity(order[3])), "and back");
}

#[test]
fn w_a_s_d_step_one_tile_relative_to_the_camera_in_control_only() {
    let mut app = viewport();
    assert_eq!(app.scene.camera.angles().yaw, 512, "looking west");
    assert_eq!(
        press(&mut app, KeyCode::Char('w')),
        AppAction::Terminal(TerminalAction::None)
    );
    assert!(app.error.clone().unwrap_or_default().starts_with("WATCH"));
    press(&mut app, KeyCode::Char('g'));
    let step = |dx, dz| {
        AppAction::Map(crate::app::MapAction::WalkTile(Tile {
            x: HERE.x + dx,
            z: HERE.z + dz,
            level: 0,
        }))
    };
    assert_eq!(
        press(&mut app, KeyCode::Char('w')),
        step(-1, 0),
        "forward is west"
    );
    assert_eq!(press(&mut app, KeyCode::Char('s')), step(1, 0));
    assert_eq!(
        press(&mut app, KeyCode::Char('a')),
        step(0, -1),
        "left of west is south"
    );
    assert_eq!(press(&mut app, KeyCode::Char('d')), step(0, 1));
}

#[test]
fn a_step_snaps_to_the_eight_compass_directions() {
    let here = (100, 200, 0);
    let facing = [
        (0, (0, 1)),
        (256, (-1, 1)),
        (512, (-1, 0)),
        (768, (-1, -1)),
        (1024, (0, -1)),
        (1280, (1, -1)),
        (1536, (1, 0)),
        (1792, (1, 1)),
    ];
    for (yaw, (fx, fz)) in facing {
        let step = |key| {
            let to = wasd_step(here, KeyCode::Char(key), yaw).expect("a step");
            (to.0 - here.0, to.1 - here.1)
        };
        assert_eq!(step('w'), (fx, fz), "w at yaw {yaw}");
        assert_eq!(step('s'), (-fx, -fz), "s at yaw {yaw}");
        assert_eq!(step('d'), (fz, -fx), "d at yaw {yaw}: right of the facing");
        assert_eq!(step('a'), (-fz, fx), "a at yaw {yaw}");
    }
    for (yaw, want) in [
        (100, (0, 1)),
        (150, (-1, 1)),
        (400, (-1, 0)),
        (1900, (1, 1)),
    ] {
        let to = wasd_step(here, KeyCode::Char('w'), yaw).expect("a step");
        assert_eq!((to.0 - here.0, to.1 - here.1), want, "w at yaw {yaw}");
    }
    assert_eq!(wasd_step(here, KeyCode::Char('x'), 0), None);
    assert_eq!(wasd_step(here, KeyCode::Char('w'), 0).map(|t| t.2), Some(0));
}

#[test]
fn escape_lets_go_of_the_target_and_the_follow() {
    let mut app = viewport();
    click_on(&mut app, hans());
    move_onto(&mut app, hans());
    app.scene.follow(Some(hans()));
    press(&mut app, KeyCode::Esc);
    assert_eq!(
        (app.hover(), app.selected(), app.scene.following()),
        (None, None, None)
    );
}

#[test]
fn keys_act_on_the_viewport_only_while_it_has_the_keyboard() {
    let mut app = scene_app();
    draw(&mut app, 120, 40);
    assert_eq!(app.key_focus, crate::layout::Pane::Fleet);
    press(&mut app, KeyCode::Char('g'));
    assert_eq!(app.control(), Control::Watch);
    press(&mut app, KeyCode::Char('.'));
    let Some(Modal::Context(menu)) = &app.modal else {
        panic!("`.` is the pane menu outside the viewport");
    };
    assert_eq!(menu.title, "Fleet");
}
