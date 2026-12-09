use super::*;
use serde_json::json;

fn document(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("not an object: {other}"),
    }
}

#[test]
fn an_older_document_without_the_members_reads_as_defaults() {
    let old = document(json!({
        "map_bake": "always",
        "nav": { "allow_teleports": true },
        "chrome": { "accent": "#FFB000" }
    }));
    assert_eq!(tui_theme_in(&old), ThemePreset::Amber);
    assert!(!tui_simple_mode_in(&old));
    assert_eq!(tui_theme_in(&Map::new()), ThemePreset::Amber);
    assert!(!tui_simple_mode_in(&Map::new()));
}

#[test]
fn saved_members_are_read_and_the_panel_chrome_is_not() {
    let saved = document(json!({
        "tui_theme": "mono",
        "tui_simple_mode": true,
        "chrome": { "accent": "#00FF00" }
    }));
    assert_eq!(tui_theme_in(&saved), ThemePreset::Mono);
    assert!(tui_simple_mode_in(&saved));
}

#[test]
fn mistyped_members_read_as_defaults() {
    let bad = document(json!({ "tui_theme": 3, "tui_simple_mode": "yes" }));
    assert_eq!(tui_theme_in(&bad), ThemePreset::Amber);
    assert!(!tui_simple_mode_in(&bad));
    let unknown = document(json!({ "tui_theme": "neon" }));
    assert_eq!(tui_theme_in(&unknown), ThemePreset::Amber);
}
