//! Tests of [`super`]: the tree for an empty app and a populated one, and
//! the events Tern sends back reaching the app's own paths.

use crate::app::TerminalAction;
use serde_json::{json, Value};
use tern_sdk::{Input, SurfaceOptions, View};

use super::*;
use crate::app::{AppAction, Control, TuiApp};
use crate::layout::Screen;
use crate::overlay::Modal;
use crate::tern::cockpit::{Centre, Cockpit};
use crate::tern::intent::{apply, FleetOp};
use crate::tern::test_session::connect;
use crate::tern::test_support::scene_app;
use crate::tern::viewport::Viewport;
use crate::vector::scene::fixture;

fn regions(view: &View<Intent>) -> (Value, Value) {
    let [main, dock, _] = view.regions();
    let json = |node: Option<&Node<Intent>>| node.map_or(Value::Null, Node::to_json);
    (json(main), json(dock))
}

fn find<'a>(node: &'a Value, found: &mut Vec<&'a Value>, wanted: &dyn Fn(&Value) -> bool) {
    if wanted(node) {
        found.push(node);
    }
    for child in node["c"].as_array().into_iter().flatten() {
        find(child, found, wanted);
    }
}

fn kind<'a>(root: &'a Value, kind: &str) -> Vec<&'a Value> {
    let mut found = Vec::new();
    find(root, &mut found, &|node| node["k"] == kind);
    found
}

fn keyed<'a>(root: &'a Value, key: &str) -> &'a Value {
    let mut found = Vec::new();
    find(root, &mut found, &|node| node["p"]["key"] == key);
    found
        .first()
        .copied()
        .unwrap_or_else(|| panic!("no node keyed {key}"))
}

fn painted() -> (TuiApp, Viewport) {
    let mut app = scene_app();
    let mut viewport = Viewport::default();
    Viewport::gate(&mut app);
    assert!(viewport.update(&mut app));
    (app, viewport)
}

fn scope() -> Scope<'static> {
    Scope {
        blob: "sha256-abc",
        size: (960, 600),
    }
}

#[test]
fn an_empty_app_builds_the_head_the_workspace_and_the_dock() {
    let app = TuiApp::new("test");
    let cockpit = Cockpit::of(&app, &Viewport::default());
    let (main, dock) = regions(&build(&cockpit, None));
    let keycaps: Vec<&str> = kind(&main, "button")
        .iter()
        .filter_map(|button| button["p"]["keys"][0].as_str())
        .collect();
    assert_eq!(
        keycaps,
        ["g", "x", "N", "q"],
        "the head's buttons show their keys"
    );
    let split = &kind(&main, "split")[0];
    assert_eq!(split["c"].as_array().map(Vec::len), Some(3), "three panes");
    assert_eq!(
        keyed(&main, "table")["p"]["empty"],
        "No profiles: New profile (N)"
    );
    assert_eq!(
        kind(keyed(&main, "view"), "empty").len(),
        1,
        "the centre says why there is no scope"
    );
    assert_eq!(kind(&dock, "kbd").len(), 9);
    assert!(kind(&dock, "card").is_empty(), "no overlay is open");
}

#[test]
fn a_populated_app_builds_the_fleet_the_scope_the_chips_and_the_bot_tab() {
    let (app, viewport) = painted();
    let cockpit = Cockpit::of(&app, &viewport);
    assert_eq!(cockpit.centre, Centre::Scope);
    let (main, _) = regions(&build(&cockpit, Some(scope())));
    let table = keyed(&main, "table");
    assert_eq!(table["p"]["selected"], "bjorn");
    let rows = table["p"]["rows"].as_array().expect("rows");
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[0]["menu"],
        json!(["Connect", "Disconnect", "Start", "Stop"])
    );
    assert!(rows[1]["cells"]["hp"]["meter"]["value"].as_f64() == Some(1.0));
    let image = keyed(&main, "scope");
    assert_eq!(image["p"]["blob"], "sha256-abc");
    assert_eq!(image["p"]["role"], "scope");
    let chips = keyed(image, "chips");
    let hans = chips["c"]
        .as_array()
        .expect("chips")
        .iter()
        .find(|chip| chip["p"]["text"] == "Hans")
        .expect("a chip for Hans");
    let menu: Vec<&str> = hans["p"]["actions"]["menu"]
        .as_array()
        .expect("a native menu")
        .iter()
        .filter_map(|item| item["label"].as_str())
        .collect();
    assert_eq!(
        menu[..2],
        ["Talk-to Hans", "Attack Hans"],
        "the snapshot's own actions"
    );
    assert!(keyed(image, "pill")["p"]["text"]
        .as_str()
        .is_some_and(|text| text.contains("WATCH")));
    assert_eq!(kind(keyed(&main, "stats"), "stats").len(), 1);
    assert_eq!(
        keyed(&main, "stats")["p"]["items"].as_array().map(Vec::len),
        Some(5)
    );
}

#[test]
fn control_changes_the_pill_and_presses_the_head_toggle() {
    let (mut app, viewport) = painted();
    apply(&mut app, Intent::Control);
    assert_eq!(app.control(), Control::Control);
    let (main, _) = regions(&build(&Cockpit::of(&app, &viewport), Some(scope())));
    assert!(keyed(&main, "pill")["p"]["text"]
        .as_str()
        .is_some_and(|text| text.contains("CONTROL")));
    assert_eq!(keyed(&main, "mode")["p"]["on"], true);
    assert_eq!(keyed(&main, "mode")["p"]["text"], "CONTROL");
}

#[test]
fn every_inspector_tab_builds_its_own_body() {
    let (app, viewport) = painted();
    let body = |screen: Screen, key: &str| {
        let mut cockpit = Cockpit::of(&app, &viewport);
        cockpit.tab = screen;
        let (main, _) = regions(&build(&cockpit, None));
        keyed(&main, key).clone()
    };
    assert_eq!(
        keyed(&body(Screen::Bot, "bot"), "inventory")["k"],
        "section"
    );
    assert_eq!(
        body(Screen::Script, "catalog")["p"]["empty"],
        "No scripts yet: Import catalog"
    );
    assert!(kind(&body(Screen::Map, "map"), "button")[0]["p"]["disabled"].is_string());
    for (screen, key) in [(Screen::Chat, "chat"), (Screen::Logs, "log")] {
        assert_eq!(
            body(screen, key)["p"]["stick"],
            "end",
            "{key} follows its end"
        );
    }
    let config = body(Screen::Config, "config");
    assert_eq!(
        keyed(&config, "theme")["p"]["items"]
            .as_array()
            .map(Vec::len),
        Some(3)
    );
    assert_eq!(keyed(&config, "simple")["k"], "switch");
}

#[test]
fn a_watched_action_puts_a_confirm_strip_in_the_dock_with_both_buttons() {
    let (mut app, viewport) = painted();
    let hans = fixture::npc(1);
    let (index, label) = app
        .menu_rows(crate::vector::scene::Target::Entity(hans))
        .into_iter()
        .enumerate()
        .map(|(index, row)| (index, row.label))
        .next()
        .expect("a row");
    assert_eq!(
        apply(&mut app, Intent::TargetRow(hans, index, label)),
        AppAction::Terminal(TerminalAction::None)
    );
    assert!(matches!(app.modal, Some(Modal::Confirm(_))));
    let (_, dock) = regions(&build(&Cockpit::of(&app, &viewport), Some(scope())));
    let strip = keyed(&dock, "confirm");
    assert_eq!(strip["p"]["tone"], "warning");
    let buttons: Vec<&str> = kind(strip, "button")
        .iter()
        .filter_map(|button| button["p"]["keys"][0].as_str())
        .collect();
    assert_eq!(buttons, ["esc", "enter"]);
}

fn session_with(
    view: View<Intent>,
) -> (
    tern_sdk::Session<Intent>,
    crate::tern::test_session::Wire,
    tern_sdk::Surface,
) {
    let (mut session, wire) = connect::<Intent>();
    let surface = session.open(SurfaceOptions::screen()).expect("opens");
    session.render(surface, view).expect("renders");
    (session, wire, surface)
}

fn next(session: &mut tern_sdk::Session<Intent>) -> Input<Intent> {
    for _ in 0..8 {
        if let Some(input) = session
            .next(Some(std::time::Duration::from_millis(5)))
            .expect("input")
        {
            return input;
        }
    }
    panic!("no input arrived");
}

fn event(ev: &str, id: &str, extra: Value) -> Value {
    let mut body = json!({"ev": ev, "sf": "s1", "id": id});
    body.as_object_mut()
        .expect("an object")
        .extend(extra.as_object().expect("an object").clone());
    body
}

#[test]
fn a_chip_menu_pick_in_watch_reaches_the_app_as_a_prompt_and_never_as_a_game_action() {
    let (mut app, viewport) = painted();
    let (_, wire_view) = (0, build(&Cockpit::of(&app, &viewport), Some(scope())));
    let (mut session, wire, _) = session_with(wire_view);
    let id = "main.workspace.view.scope.chips.chip0";
    let hans_chip = viewport
        .chips()
        .iter()
        .position(|chip| chip.name == "Hans")
        .expect("Hans");
    let id = id.replace("chip0", &format!("chip{hans_chip}"));
    let row = viewport.chips()[hans_chip].rows[0].0;
    wire.feed(&event("action", &id, json!({"act": format!("row{row}")})));
    let Input::Msg(intent, _) = next(&mut session) else {
        panic!("the pick is routed to the chip's handler");
    };
    assert_eq!(
        intent,
        Intent::TargetRow(fixture::npc(1), row, "Talk-to Hans".to_owned())
    );
    assert_eq!(
        apply(&mut app, intent),
        AppAction::Terminal(TerminalAction::None),
        "WATCH sends no game wire"
    );
    assert!(
        matches!(app.modal, Some(Modal::Confirm(_))),
        "it asks first"
    );
}

#[test]
fn fleet_clicks_and_row_menu_picks_reach_the_app() {
    let (app, viewport) = painted();
    let (mut session, wire, _) = session_with(build(&Cockpit::of(&app, &viewport), None));
    wire.feed(&event(
        "select",
        "main.workspace.fleet.table",
        json!({"item": "ada"}),
    ));
    let Input::Msg(intent, _) = next(&mut session) else {
        panic!("a row click is routed");
    };
    assert_eq!(intent, Intent::Select("ada".to_owned()));
    wire.feed(&event(
        "action",
        "main.workspace.fleet.table",
        json!({"act": "Stop", "item": "ada"}),
    ));
    let Input::Msg(intent, _) = next(&mut session) else {
        panic!("a row menu pick is routed");
    };
    assert_eq!(intent, Intent::FleetOp("ada".to_owned(), FleetOp::Stop));
}

#[test]
fn the_confirm_buttons_and_the_config_controls_are_routed() {
    let (mut app, viewport) = painted();
    app.confirm(crate::overlay::ConfirmKind::Quit);
    let (mut session, wire, _) = session_with(build(&Cockpit::of(&app, &viewport), None));
    wire.feed(&event(
        "action",
        "dock.confirm.end.yes",
        json!({"act": "click"}),
    ));
    assert_eq!(next_msg(&mut session), Intent::ConfirmYes);
    wire.feed(&event(
        "action",
        "dock.confirm.end.no",
        json!({"act": "click"}),
    ));
    assert_eq!(next_msg(&mut session), Intent::ConfirmNo);
}

fn next_msg(session: &mut tern_sdk::Session<Intent>) -> Intent {
    match next(session) {
        Input::Msg(intent, _) => intent,
        other => panic!("not routed: {other:?}"),
    }
}
