//! A Tern key as the crossterm key the app's handlers take, so the cockpit
//! routes keys through exactly the paths the Ratatui panes use.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tern_sdk::Key;

fn modifiers(key: &Key) -> KeyModifiers {
    let mut mods = KeyModifiers::NONE;
    for (held, flag) in [
        (key.ctrl, KeyModifiers::CONTROL),
        (key.alt, KeyModifiers::ALT),
        (key.shift, KeyModifiers::SHIFT),
        (key.meta, KeyModifiers::SUPER),
    ] {
        if held {
            mods |= flag;
        }
    }
    mods
}

const NAMED: [(&str, KeyCode); 15] = [
    ("enter", KeyCode::Enter),
    ("escape", KeyCode::Esc),
    ("tab", KeyCode::Tab),
    ("backspace", KeyCode::Backspace),
    ("delete", KeyCode::Delete),
    ("insert", KeyCode::Insert),
    ("space", KeyCode::Char(' ')),
    ("up", KeyCode::Up),
    ("down", KeyCode::Down),
    ("left", KeyCode::Left),
    ("right", KeyCode::Right),
    ("home", KeyCode::Home),
    ("end", KeyCode::End),
    ("page_up", KeyCode::PageUp),
    ("page_down", KeyCode::PageDown),
];

fn named(name: &str) -> Option<KeyCode> {
    NAMED
        .iter()
        .find(|(known, _)| *known == name)
        .map(|(_, code)| *code)
        .or_else(|| function_key(name))
}

fn function_key(name: &str) -> Option<KeyCode> {
    let number = name.strip_prefix('f')?.parse::<u8>().ok()?;
    (1..=12).contains(&number).then_some(KeyCode::F(number))
}

/// The character a printable key types: its text, else its name when it is
/// one character (a chord such as Ctrl+Q has no text).
fn printable(key: &Key) -> Option<char> {
    let text = key.text.as_deref().unwrap_or(&key.name);
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(ch), None) => Some(ch),
        _ => None,
    }
}

/// The key the app would have read from a terminal, `None` for a paste or
/// a key the app has no code for.
pub fn crossterm_key(key: &Key) -> Option<KeyEvent> {
    if key.name == "paste" {
        return None;
    }
    let mut mods = modifiers(key);
    let code = match (named(&key.name), key.shift) {
        (Some(KeyCode::Tab), true) => {
            mods.remove(KeyModifiers::SHIFT);
            KeyCode::BackTab
        }
        (Some(code), _) => code,
        (None, _) => KeyCode::Char(printable(key)?),
    };
    Some(KeyEvent::new(code, mods))
}

#[cfg(test)]
#[path = "keys_tests.rs"]
mod tests;
