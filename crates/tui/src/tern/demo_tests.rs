//! Tests of [`super`]: the demo's keys, its theme and its view.

use serde_json::Value;

use super::*;

fn demo() -> Demo {
    Demo::new(DemoShow::scenes(Some(1)))
}

fn key(name: &str) -> Key {
    Key::named(name)
}

#[test]
fn keys_step_the_scene_pick_one_and_quit() {
    let mut demo = demo();
    assert_eq!(demo.key(&key("space")), Some(Msg::Next));
    assert_eq!(demo.key(&key("left")), Some(Msg::Prev));
    assert_eq!(demo.key(&key("3")), Some(Msg::Scene(3)));
    assert_eq!(demo.key(&key("q")), Some(Msg::Quit));
    assert_eq!(demo.key(&key("x")), None);
    demo.update(Msg::Scene(2));
    assert_eq!(demo.label(), "lissajous");
    demo.update(Msg::Next);
    assert_eq!(demo.label(), "starfield");
    demo.update(Msg::Prev);
    assert_eq!(demo.label(), "lissajous");
}

#[test]
fn t_cycles_the_theme_and_the_document_follows_it() {
    let mut demo = demo();
    let amber = demo.svg();
    let Some(Msg::Theme(next)) = demo.key(&key("t")) else {
        panic!("t cycles the theme");
    };
    assert_ne!(next, ThemePreset::Amber);
    demo.update(Msg::Theme(next));
    assert_eq!(demo.theme(), next);
    let other = demo.svg();
    assert!(amber.contains(Palette::of(ThemePreset::Amber).backdrop));
    assert!(other.contains(Palette::of(next).backdrop));
    assert!(other.len() < crate::tern::svg_scene::LIMIT);
}

#[test]
fn every_scene_draws_strokes() {
    let mut demo = demo();
    for number in 1..=4u8 {
        demo.update(Msg::Scene(number));
        assert!(demo.svg().contains(r#"d="M"#), "scene {number} has strokes");
    }
}

#[test]
fn the_view_holds_the_scope_the_themes_and_the_scene_tabs() {
    let demo = demo();
    let view = demo.view("blob", (960, 600));
    let [main, dock, _] = view.regions();
    let main: Value = main.expect("main").to_json();
    let dock: Value = dock.expect("dock").to_json();
    let text = main.to_string();
    assert!(text.contains(r#""blob":"blob""#) && text.contains("segmented"));
    assert!(text.contains("274bot") && text.contains("cube"));
    assert_eq!(dock.to_string().matches(r#""k":"kbd""#).count(), 5);
}
