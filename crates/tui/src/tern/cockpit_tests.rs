//! Tests of [`super`]: the facts a frame shows.

use super::*;
use crate::tern::intent::{apply, Intent};
use crate::tern::test_support::scene_app;
use crate::vector::scene::fixture;

fn painted() -> (TuiApp, Viewport) {
    let mut app = scene_app();
    let mut viewport = Viewport::default();
    Viewport::gate(&mut app);
    viewport.update(&mut app);
    (app, viewport)
}

#[test]
fn the_fleet_lists_every_shown_profile_and_marks_the_selected_bot() {
    let (app, viewport) = painted();
    let cockpit = Cockpit::of(&app, &viewport);
    let names: Vec<&str> = cockpit.fleet.iter().map(|row| row.name.as_str()).collect();
    assert_eq!(names, ["ada", "bjorn"]);
    let bjorn = &cockpit.fleet[1];
    assert!(bjorn.selected && !cockpit.fleet[0].selected);
    assert_eq!(
        bjorn.hp,
        Some(1.0),
        "the selected bot's hitpoints fill its meter"
    );
    assert_eq!(cockpit.fleet[0].hp, None, "the others report none");
    assert_eq!(bjorn.world, "w3");
    assert_eq!(cockpit.bot.as_deref(), Some("bjorn"));
    assert_eq!(cockpit.centre, Centre::Scope);
}

#[test]
fn the_stats_strip_reads_the_scenes_vitals() {
    let (app, viewport) = painted();
    let cockpit = Cockpit::of(&app, &viewport);
    let value = |label: &str| {
        cockpit
            .stats
            .iter()
            .find(|stat| stat.label == label)
            .map(|stat| stat.value.as_str())
    };
    assert_eq!(value("HP"), Some("10"));
    assert_eq!(value("Energy"), Some("92%"));
    assert_eq!(value("Prayer"), Some("-"), "unknown stays a dash");
}

#[test]
fn watch_and_control_follow_the_apps_mode() {
    let (mut app, viewport) = painted();
    assert!(!Cockpit::of(&app, &viewport).control);
    apply(&mut app, Intent::Control);
    assert!(Cockpit::of(&app, &viewport).control);
}

#[test]
fn a_watched_action_shows_a_confirm_strip_with_the_apps_own_words_and_buttons() {
    let (mut app, viewport) = painted();
    assert_eq!(Cockpit::of(&app, &viewport).modal, None);
    let hans = fixture::npc(1);
    let (index, label) = app
        .menu_rows(Target::Entity(hans))
        .into_iter()
        .enumerate()
        .map(|(index, row)| (index, row.label))
        .next()
        .expect("a row");
    apply(&mut app, Intent::TargetRow(hans, index, label));
    let strip = Cockpit::of(&app, &viewport).modal.expect("the prompt");
    assert!(
        strip.lines.iter().any(|line| line.contains("Talk-to Hans")),
        "{strip:?}"
    );
    assert!(strip.confirm.is_some());
}

#[test]
fn simple_mode_shows_no_scope_and_a_hidden_view_says_so() {
    let (mut app, mut viewport) = painted();
    app.look.simple_mode = true;
    Viewport::gate(&mut app);
    viewport.update(&mut app);
    assert_eq!(Cockpit::of(&app, &viewport).centre, Centre::Simple);
    app.look.simple_mode = false;
    app.arrange.view_mode = crate::arrange::ViewMode::Off;
    assert_eq!(Cockpit::of(&app, &viewport).centre, Centre::Off);
}

#[test]
fn an_empty_app_has_no_bot_no_rows_and_a_waiting_centre() {
    let app = TuiApp::new("test");
    let cockpit = Cockpit::of(&app, &Viewport::default());
    assert!(cockpit.fleet.is_empty() && cockpit.bot.is_none());
    assert_eq!(cockpit.status.1, Look::Quiet);
    assert!(matches!(cockpit.centre, Centre::Waiting(_)));
    assert!(cockpit.scripts.is_empty() && cockpit.log.len() < 1000);
}

#[test]
fn the_message_line_carries_the_apps_error_text() {
    let (mut app, viewport) = painted();
    app.error = Some("WATCH: w a s d are off; g takes control".to_owned());
    let cockpit = Cockpit::of(&app, &viewport);
    assert_eq!(
        cockpit.message.as_deref(),
        Some("WATCH: w a s d are off; g takes control")
    );
}
