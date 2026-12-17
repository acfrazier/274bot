//! Tests of [`super`]: a pointer is never stronger than the keys.

use super::*;
use crate::app::Control;
use crate::app::{SessionAction, TerminalAction};
use crate::overlay::ConfirmKind;
use crate::tern::test_support::scene_app;
use crate::tern::viewport::Viewport;
use crate::vector::scene::fixture;

fn painted() -> (TuiApp, Viewport) {
    let mut app = scene_app();
    let mut viewport = Viewport::default();
    Viewport::gate(&mut app);
    assert!(viewport.update(&mut app));
    (app, viewport)
}

fn talk_row(app: &TuiApp) -> (usize, String) {
    app.menu_rows(Target::Entity(fixture::npc(1)))
        .into_iter()
        .enumerate()
        .find(|(_, row)| row.label == "Talk-to Hans")
        .map(|(index, row)| (index, row.label))
        .expect("Hans offers Talk-to")
}

#[test]
fn a_watched_bot_sends_nothing_for_a_menu_row_until_the_prompt_is_confirmed() {
    let (mut app, _) = painted();
    assert_eq!(app.control(), Control::Watch);
    let (index, label) = talk_row(&app);
    let action = apply(&mut app, Intent::TargetRow(fixture::npc(1), index, label));
    assert_eq!(
        action,
        AppAction::Terminal(TerminalAction::None),
        "no game action leaves WATCH"
    );
    let Some(Modal::Confirm(confirm)) = &app.modal else {
        panic!("the take-control prompt opens: {:?}", app.modal);
    };
    assert!(matches!(
        confirm.kind,
        ConfirmKind::TakeControl { watch: true, .. }
    ));
    assert_eq!(app.control(), Control::Watch, "still only watching");
}

#[test]
fn confirming_the_prompt_takes_control_and_sends_exactly_that_row() {
    let (mut app, _) = painted();
    let (index, label) = talk_row(&app);
    apply(&mut app, Intent::TargetRow(fixture::npc(1), index, label));
    let action = apply(&mut app, Intent::ConfirmYes);
    assert_eq!(
        action,
        AppAction::Map(crate::app::MapAction::Op(fixture::npc(1), 1))
    );
    assert_eq!(app.control(), Control::Control);
    assert!(app.modal.is_none());
}

#[test]
fn cancelling_the_prompt_leaves_the_bot_watched_and_sends_nothing() {
    let (mut app, _) = painted();
    let (index, label) = talk_row(&app);
    apply(&mut app, Intent::TargetRow(fixture::npc(1), index, label));
    assert_eq!(
        apply(&mut app, Intent::ConfirmNo),
        AppAction::Terminal(TerminalAction::None)
    );
    assert!(app.modal.is_none());
    assert_eq!(app.control(), Control::Watch);
}

#[test]
fn a_click_selects_in_watch_and_acts_in_control() {
    let (mut app, _) = painted();
    assert_eq!(
        apply(&mut app, Intent::Target(fixture::npc(1))),
        AppAction::Terminal(TerminalAction::None)
    );
    assert_eq!(app.selected(), Some(Target::Entity(fixture::npc(1))));
    assert!(app.modal.is_none(), "selecting asks nothing");
    apply(&mut app, Intent::Control);
    let action = apply(&mut app, Intent::Target(fixture::npc(1)));
    assert_eq!(
        action,
        AppAction::Map(crate::app::MapAction::Op(fixture::npc(1), 1)),
        "the first action"
    );
}

#[test]
fn a_menu_row_that_changed_since_it_was_drawn_is_refused() {
    let (mut app, _) = painted();
    let (index, _) = talk_row(&app);
    let action = apply(
        &mut app,
        Intent::TargetRow(fixture::npc(1), index, "Attack Hans".to_owned()),
    );
    assert_eq!(action, AppAction::Terminal(TerminalAction::None));
    assert!(app.modal.is_none(), "nothing was queued");
    assert!(app
        .error
        .as_deref()
        .is_some_and(|text| text.contains("changed")));
}

#[test]
fn confirm_buttons_do_nothing_when_no_prompt_is_open() {
    let (mut app, _) = painted();
    assert_eq!(
        apply(&mut app, Intent::ConfirmYes),
        AppAction::Terminal(TerminalAction::None)
    );
    assert_eq!(app.control(), Control::Watch);
}

#[test]
fn selecting_another_bot_puts_the_view_back_in_watch() {
    let (mut app, _) = painted();
    apply(&mut app, Intent::Control);
    assert_eq!(app.control(), Control::Control);
    app.refresh_hover();
    let action = apply(&mut app, Intent::Select("ada".to_owned()));
    assert_eq!(
        action,
        AppAction::Session(SessionAction::Focus("ada".to_owned()))
    );
    app.refresh_hover();
    assert_eq!(app.control(), Control::Watch);
}

#[test]
fn a_fleet_row_action_selects_the_row_first_and_runs_the_commands_own_checks() {
    let (mut app, _) = painted();
    let action = apply(&mut app, Intent::FleetOp("ada".to_owned(), FleetOp::Stop));
    assert_eq!(app.focused_name().as_deref(), Some("ada"));
    let AppAction::Terminal(TerminalAction::Batch(actions)) = action else {
        panic!("select then run: {action:?}");
    };
    assert_eq!(
        actions[0],
        AppAction::Session(SessionAction::Focus("ada".to_owned()))
    );
    assert!(
        !matches!(actions[1], AppAction::Map(crate::app::MapAction::Op(..))),
        "a fleet action is never a game action"
    );
}

#[test]
fn the_look_changes_once_and_saves_once() {
    let (mut app, _) = painted();
    apply(&mut app, Intent::Theme(ThemePreset::Mono));
    assert_eq!(app.look.theme, ThemePreset::Mono);
    assert_eq!(app.look.take_theme_write(), Some(ThemePreset::Mono));
    apply(&mut app, Intent::Theme(ThemePreset::Mono));
    assert_eq!(app.look.take_theme_write(), None, "no change, no write");
    assert!(!app.look.simple_mode);
    apply(&mut app, Intent::Simple(true));
    apply(&mut app, Intent::Simple(true));
    assert!(app.look.simple_mode, "the switch sets, it does not flip");
}

#[test]
fn quit_asks_before_it_ends_the_session() {
    let (mut app, _) = painted();
    assert_eq!(
        apply(&mut app, Intent::Quit),
        AppAction::Terminal(TerminalAction::None)
    );
    assert!(!app.quit);
    assert!(matches!(
        &app.modal,
        Some(Modal::Confirm(confirm)) if matches!(confirm.kind, ConfirmKind::Quit)
    ));
    assert_eq!(
        apply(&mut app, Intent::ConfirmYes),
        AppAction::Session(SessionAction::Quit)
    );
}
