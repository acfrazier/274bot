//! The list picker contract on its five users: the cursor (`>`) is separate
//! from the pick (`✓`), every actionable row is a cursor stop, the list
//! scrolls with the cursor, and a catalog import shows its three states.

use crate::app::{ScriptRunAction, ScriptsAction, TerminalAction};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::Terminal;

use frontend_core::scripts::{CardRuntime, CardSource};

use crate::commands::Command;
use crate::layout::{Pane, Screen};
use crate::script_shape::{card_selection, BrowseCard, BrowseStop};
use crate::world_picker::WorldPicker;

use super::types::{AppAction, CatalogImport, TuiApp};

fn card(name: &str, category: &str) -> BrowseCard {
    BrowseCard {
        name: name.to_owned(),
        origin: None,
        shared_name: false,
        description: String::new(),
        category: category.to_owned(),
        tags: Vec::new(),
        kind: CardRuntime::Compat,
        source: CardSource::Catalog,
        filter_match: true,
        status: None,
    }
}

fn press(app: &mut TuiApp, code: KeyCode) -> AppAction {
    app.on_key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn draw(app: &mut TuiApp, width: u16, height: u16) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    terminal.draw(|frame| app.draw(frame)).expect("draw");
    terminal.backend().buffer().clone()
}

fn rows(buf: &Buffer) -> Vec<String> {
    (0..buf.area.height)
        .map(|y| {
            (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        })
        .collect()
}

fn script_app() -> TuiApp {
    let mut app = TuiApp::new("test");
    app.screen = Screen::Script;
    app.key_focus = Pane::Detail;
    app
}

fn scratch(name: &str) -> std::path::PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let unique = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("tui-picker-{name}-{}-{unique}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch directory");
    dir
}

fn browse_app() -> TuiApp {
    let mut app = script_app();
    app.script_cards = vec![card("Cow killer", "Combat"), card("Miner", "Skilling")];
    app.script_sel = card_selection(&app.script_cards[0]);
    app.catalog_import_deferred = true;
    app
}

#[test]
fn browse_reaches_import_catalog_with_the_keys_alone_and_moving_changes_no_pick() {
    let mut app = browse_app();
    assert_eq!(
        app.run_command(Command::ScriptBrowse),
        AppAction::Scripts(ScriptsAction::Runs(ScriptRunAction::ScriptBrowse))
    );
    assert_eq!(
        app.browse_cursor,
        Some(BrowseStop::Card(0)),
        "starts on the pick"
    );
    let pick = app
        .script_sel
        .as_ref()
        .map(frontend_core::scripts::ScriptChoice::duplicate);
    press(&mut app, KeyCode::Up);
    assert_eq!(app.browse_cursor, Some(BrowseStop::Import));
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Down);
    assert_eq!(app.browse_cursor, Some(BrowseStop::Card(1)));
    assert_eq!(app.script_sel, pick, "moving the cursor picks nothing");
    assert!(!app.browse_changed);
    press(&mut app, KeyCode::Down);
    assert_eq!(
        app.browse_cursor,
        Some(BrowseStop::Import),
        "the far end wraps onto it: Down from the last card"
    );
    let action = press(&mut app, KeyCode::Enter);
    assert_eq!(
        action,
        AppAction::Scripts(ScriptsAction::Catalog(
            crate::app::ScriptCatalogAction::ScriptImportCatalog
        ))
    );
    assert_eq!(app.script_sel, pick);
}

#[test]
fn enter_picks_the_cursor_card_and_esc_keeps_the_pick() {
    let mut app = browse_app();
    app.run_command(Command::ScriptBrowse);
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Esc);
    assert!(!app.script_browse_open);
    assert_eq!(app.script_sel, card_selection(&app.script_cards[0]));
    app.run_command(Command::ScriptBrowse);
    press(&mut app, KeyCode::Down);
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        AppAction::Terminal(TerminalAction::None)
    );
    assert!(!app.script_browse_open);
    assert_eq!(app.script_sel, card_selection(&app.script_cards[1]));
    assert!(app.browse_changed);
}

#[test]
fn browse_marks_the_cursor_and_the_pick_apart_and_scrolls_with_the_cursor() {
    let mut app = script_app();
    app.script_cards = (0..40)
        .map(|n| card(&format!("card{n:02}"), "Combat"))
        .collect();
    app.script_sel = card_selection(&app.script_cards[0]);
    app.run_command(Command::ScriptBrowse);
    press(&mut app, KeyCode::End);
    let screen = rows(&draw(&mut app, 80, 24));
    let last = screen
        .iter()
        .find(|row| row.contains("card39"))
        .expect("the last card is on screen");
    assert!(last.contains("> "), "the cursor row carries >: {last:?}");
    assert!(
        !screen.iter().any(|row| row.contains("card01")),
        "the list scrolled away from the first card:\n{}",
        screen.join("\n")
    );
    press(&mut app, KeyCode::Home);
    let screen = rows(&draw(&mut app, 80, 24));
    let first = screen
        .iter()
        .find(|row| row.contains("card00") && row.contains("[Compat]"))
        .expect("the first card is back");
    assert!(first.contains("> ") && first.contains('✓'), "{first:?}");
}

#[test]
fn a_click_moves_the_browse_cursor_and_a_click_on_the_cursor_row_runs_it() {
    let mut app = script_app();
    app.script_cards = vec![card("alpha", "Combat"), card("beta", "Combat")];
    app.script_sel = card_selection(&app.script_cards[0]);
    app.run_command(Command::ScriptBrowse);
    let screen = rows(&draw(&mut app, 80, 24));
    let y = screen
        .iter()
        .position(|row| row.contains("beta"))
        .expect("beta row") as u16;
    app.on_click(5, y);
    assert_eq!(app.browse_cursor, Some(BrowseStop::Card(1)));
    assert!(
        app.script_browse_open,
        "the first click only moves the cursor"
    );
    draw(&mut app, 80, 24);
    app.on_click(5, y);
    assert!(!app.script_browse_open);
    assert_eq!(app.script_sel, card_selection(&app.script_cards[1]));
}

fn catalog_app(subfolders: usize) -> (TuiApp, std::path::PathBuf) {
    let root = scratch("catalog");
    std::fs::create_dir_all(root.join("src/bot/scripts")).expect("index directory");
    std::fs::write(root.join("src/bot/scripts/index.ts"), "").expect("index");
    for n in 0..subfolders {
        std::fs::create_dir_all(root.join(format!("d{n:02}"))).expect("subfolder");
    }
    let mut app = script_app();
    app.rs2b0t_catalog_open = true;
    app.rs2b0t_catalog_dir.clone_from(&root);
    (app, root)
}

#[test]
fn the_catalog_popup_lists_use_this_folder_first_and_keeps_the_cursor_on_screen() {
    let (mut app, root) = catalog_app(40);
    let screen = rows(&draw(&mut app, 80, 24));
    let use_row = screen
        .iter()
        .find(|row| row.contains("[Use this folder]"))
        .expect("[Use this folder] is on screen at 80x24 with 40 subfolders");
    assert!(
        use_row.contains("> "),
        "the cursor starts on it: {use_row:?}"
    );
    let entries = app.catalog_entries().len();
    for _ in 1..entries {
        press(&mut app, KeyCode::Down);
    }
    assert_eq!(app.catalog_list.cursor, entries - 1);
    let screen = rows(&draw(&mut app, 80, 24));
    let not_now = screen
        .iter()
        .find(|row| row.contains("[Not now]"))
        .expect("[Not now] scrolled into view");
    assert!(not_now.contains("> "), "{not_now:?}");
    assert!(!screen.iter().any(|row| row.contains("[Use this folder]")));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn the_catalog_import_shows_importing_ignores_a_second_enter_and_hides_on_esc() {
    let (mut app, root) = catalog_app(3);
    draw(&mut app, 80, 24);
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        AppAction::Scripts(ScriptsAction::Catalog(
            crate::app::ScriptCatalogAction::ScriptUseCatalog
        ))
    );
    assert!(matches!(app.catalog_import, CatalogImport::Importing(_)));
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        AppAction::Terminal(TerminalAction::None),
        "a second Enter cannot stage a second import"
    );
    let screen = rows(&draw(&mut app, 80, 24)).join("\n");
    assert!(screen.contains("Importing rs2b0t catalog"), "{screen}");
    assert_eq!(
        press(&mut app, KeyCode::Esc),
        AppAction::Scripts(ScriptsAction::Catalog(
            crate::app::ScriptCatalogAction::ScriptHideCatalog
        ))
    );
    assert!(matches!(app.catalog_import, CatalogImport::Importing(_)));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_failed_import_stays_open_with_the_reason_and_can_be_retried() {
    let (mut app, root) = catalog_app(3);
    draw(&mut app, 80, 24);
    press(&mut app, KeyCode::Enter);
    app.catalog_import_failed("no catalog at the chosen folder".to_owned());
    let screen = rows(&draw(&mut app, 80, 24)).join("\n");
    assert!(screen.contains("Import failed: no catalog"), "{screen}");
    assert!(
        screen.contains("[Use this folder]"),
        "the folder list is back"
    );
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        AppAction::Scripts(ScriptsAction::Catalog(
            crate::app::ScriptCatalogAction::ScriptUseCatalog
        ))
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_finished_import_opens_browse_on_the_first_new_card() {
    let (mut app, root) = catalog_app(1);
    app.script_cards = vec![card("old", "Combat")];
    draw(&mut app, 80, 24);
    press(&mut app, KeyCode::Enter);
    app.script_cards = vec![
        card("old", "Combat"),
        card("fresh one", "Combat"),
        card("fresh two", "Combat"),
    ];
    app.catalog_import_done(true);
    assert!(!app.script_browse_open, "Browse waits for the listed cards");
    app.open_browse_after_import();
    assert!(app.script_browse_open);
    assert_eq!(app.browse_cursor, Some(BrowseStop::Card(1)));
    assert_eq!(app.catalog_import, CatalogImport::Choosing);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn the_load_picker_scrolls_to_the_cursor_and_a_second_click_runs_the_row() {
    let dir = scratch("load");
    for n in 0..40 {
        std::fs::write(dir.join(format!("f{n:02}.js")), "").expect("script file");
    }
    let mut app = script_app();
    app.script_load_open = true;
    app.script_load_dir = dir.clone();
    let rows_count = TuiApp::load_rows(&app.load_entries()).len();
    for _ in 1..rows_count {
        press(&mut app, KeyCode::Down);
    }
    let screen = rows(&draw(&mut app, 80, 24));
    let cancel = screen
        .iter()
        .find(|row| row.contains("[Cancel]"))
        .expect("[Cancel] is reachable at the end");
    assert!(cancel.contains("> "), "{cancel:?}");
    press(&mut app, KeyCode::Home);
    let screen = rows(&draw(&mut app, 80, 24));
    let y = screen
        .iter()
        .position(|row| row.contains("f01.js"))
        .expect("f01 row") as u16;
    assert_eq!(
        app.on_click(6, y),
        AppAction::Terminal(TerminalAction::None)
    );
    assert!(app.script_load_open, "the first click moves the cursor");
    draw(&mut app, 80, 24);
    let action = app.on_click(6, y);
    assert_eq!(
        action,
        AppAction::Scripts(ScriptsAction::Catalog(
            crate::app::ScriptCatalogAction::ScriptLoad(dir.join("f01.js"))
        ))
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_world_picker_keeps_the_cursor_apart_from_the_world_the_bot_is_on() {
    let mut picker = WorldPicker::open(Some("alice".to_owned()), Some(2), 1..=30u16);
    assert_eq!(picker.cursor(), 1, "starts on the current world");
    assert_eq!(
        picker.pick(picker.cursor()),
        AppAction::Terminal(TerminalAction::None),
        "it is already there"
    );
    picker.step(2);
    assert_eq!(
        picker.pick(picker.cursor()),
        AppAction::Fleet(crate::app::FleetAction::PlanSwitchWorld(
            Some("alice".to_owned()),
            4
        ))
    );
    let area = ratatui::layout::Rect::new(0, 0, 80, 24);
    let mut buf = Buffer::empty(area);
    let mut hits = Vec::new();
    picker.render(area, &mut buf, &mut hits);
    let screen = rows(&buf);
    let current = screen
        .iter()
        .find(|row| row.contains("World 2"))
        .expect("world 2");
    assert!(
        current.contains('✓') && !current.contains("> "),
        "{current:?}"
    );
    let cursor = screen
        .iter()
        .find(|row| row.contains("World 4"))
        .expect("world 4");
    assert!(cursor.contains("> ") && !cursor.contains('✓'), "{cursor:?}");
}

#[test]
fn the_fleet_card_picker_marks_the_card_in_use_and_enter_picks_the_cursor_card() {
    let mut app = script_app();
    app.script_cards = vec![card("alpha", "Combat"), card("beta", "Combat")];
    app.script_card_choices = app.script_cards.iter().filter_map(card_selection).collect();
    let mut picker = crate::fleet_card::CardPicker::open(&app);
    let own = picker.highlighted().expect("starts on a card");
    assert!(own.is_own(), "the card in use is the bot's own");
    picker.step(3);
    let beta = picker.highlighted().expect("cursor card");
    assert!(!beta.is_own());
    let area = ratatui::layout::Rect::new(0, 0, 80, 24);
    let mut buf = Buffer::empty(area);
    let (_, hits) = picker.render(area, &mut buf);
    assert!(!hits.is_empty());
    let screen = rows(&buf);
    let in_use = screen
        .iter()
        .find(|row| row.contains("Each bot"))
        .expect("own row");
    assert!(in_use.contains('✓'), "{in_use:?}");
    let at = screen
        .iter()
        .find(|row| row.contains("beta"))
        .expect("beta row");
    assert!(at.contains("> ") && !at.contains('✓'), "{at:?}");
}
