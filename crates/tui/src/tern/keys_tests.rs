//! Tests of [`super`]: the keys the cockpit documents reach the app intact.

use super::*;

fn key(name: &str) -> Key {
    Key::named(name)
}

fn typed(text: &str) -> Key {
    let lower = text.to_lowercase();
    Key {
        text: Some(text.to_owned()),
        shift: lower != text,
        ..Key::named(lower)
    }
}

fn code(key: &Key) -> (KeyCode, KeyModifiers) {
    let event = crossterm_key(key).expect("a key the app knows");
    (event.code, event.modifiers)
}

#[test]
fn letters_and_symbols_keep_their_case() {
    assert_eq!(code(&typed("g")), (KeyCode::Char('g'), KeyModifiers::NONE));
    assert_eq!(code(&typed("W")), (KeyCode::Char('W'), KeyModifiers::SHIFT));
    for symbol in [",", ".", "[", "]", "?", ":", "+", "-", "0"] {
        let expected = symbol.chars().next().expect("a symbol");
        assert_eq!(code(&typed(symbol)).0, KeyCode::Char(expected), "{symbol}");
    }
}

#[test]
fn named_keys_map_to_the_codes_the_panes_match_on() {
    for (name, expected) in [
        ("enter", KeyCode::Enter),
        ("escape", KeyCode::Esc),
        ("up", KeyCode::Up),
        ("left", KeyCode::Left),
        ("page_down", KeyCode::PageDown),
        ("space", KeyCode::Char(' ')),
        ("f2", KeyCode::F(2)),
        ("f9", KeyCode::F(9)),
    ] {
        assert_eq!(code(&key(name)).0, expected, "{name}");
    }
}

#[test]
fn shift_tab_is_back_tab_and_ctrl_chords_keep_their_modifier() {
    let back = Key {
        shift: true,
        ..key("tab")
    };
    assert_eq!(code(&back), (KeyCode::BackTab, KeyModifiers::NONE));
    let quit = Key {
        ctrl: true,
        ..key("q")
    };
    assert_eq!(code(&quit), (KeyCode::Char('q'), KeyModifiers::CONTROL));
}

#[test]
fn a_paste_and_an_unknown_key_are_not_keys() {
    let paste = Key {
        text: Some("hello".to_owned()),
        ..key("paste")
    };
    assert!(crossterm_key(&paste).is_none());
    assert!(crossterm_key(&key("caps_lock")).is_none());
    assert!(crossterm_key(&key("f13")).is_none());
}
