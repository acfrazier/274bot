use super::*;

#[test]
fn a_choice_stays_until_the_saved_value_agrees() {
    let mut look = Look::default();
    assert_eq!(look.theme, ThemePreset::Amber);
    look.cycle_theme();
    assert_eq!(look.theme, ThemePreset::Green);
    assert_eq!(look.take_theme_write(), Some(ThemePreset::Green));
    look.follow(ThemePreset::Amber, false);
    assert_eq!(look.theme, ThemePreset::Green, "the old saved value waits");
    look.follow(ThemePreset::Green, false);
    look.follow(ThemePreset::Mono, false);
    assert_eq!(look.theme, ThemePreset::Mono, "then the saved value rules");
}

#[test]
fn a_refused_save_shows_the_saved_value_again() {
    let mut look = Look::default();
    look.toggle_simple_mode();
    assert_eq!(look.take_simple_write(), Some(true));
    look.release_simple();
    look.follow(ThemePreset::Amber, false);
    assert!(!look.simple_mode);
}

#[test]
fn the_theme_and_the_layout_are_held_apart() {
    let mut look = Look::default();
    look.cycle_theme();
    look.follow(ThemePreset::Amber, true);
    assert_eq!(look.theme, ThemePreset::Green);
    assert!(look.simple_mode, "the layout follows its own saved value");
}
