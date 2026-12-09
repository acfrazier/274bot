//! Tests of [`super`].

use super::*;

#[test]
fn a_tone_falls_in_one_of_seven_steps() {
    assert_eq!(Ramp::step(0.0), 0);
    assert_eq!(Ramp::step(0.19), 0);
    assert_eq!(Ramp::step(0.20), 1);
    assert_eq!(Ramp::step(0.79), 3);
    assert_eq!(Ramp::step(0.95), 5);
    assert_eq!(Ramp::step(1.0), 6);
}

#[test]
fn themes_give_their_ramp_and_mono_gives_none() {
    let amber = Ramp::for_theme(ThemePreset::Amber, Depth::TrueColor);
    let Ramp::Steps(steps) = amber else {
        panic!("amber is a stepped ramp");
    };
    assert_eq!(steps[4], Color::Rgb(0xFF, 0xB0, 0x00));
    assert_eq!(steps[0], Color::Rgb(0x4A, 0x31, 0x09));
    assert_eq!(
        Ramp::for_theme(ThemePreset::Mono, Depth::TrueColor),
        Ramp::Mono
    );
    assert_ne!(amber, Ramp::for_theme(ThemePreset::Green, Depth::TrueColor));
}

#[test]
fn amber_on_a_256_colour_terminal_uses_the_hand_picked_table() {
    let ramp = Ramp::for_theme(ThemePreset::Amber, Depth::Indexed);
    let Ramp::Steps(steps) = ramp else {
        panic!("a stepped ramp");
    };
    assert_eq!(steps, AMBER_256.map(Color::Indexed));
    let distinct: std::collections::HashSet<_> = steps.iter().collect();
    assert_eq!(distinct.len(), 7, "seven different steps");
    assert_eq!(
        steps[4],
        Color::Indexed(214),
        "#FFB000 is xterm 214 (#ffaf00)"
    );
    // The colour cube's nearest match for `#7A5212` is xterm 100, an olive
    // green; the table's brown is 94.
    let cube = |rgb: frontend_core::Rgb| crate::theme::color(rgb, Depth::Indexed);
    let tokens = ThemePreset::Amber.tokens().expect("amber has tokens");
    assert_eq!(cube(tokens.ramp[1]), Color::Indexed(100));
    assert_eq!(steps[1], Color::Indexed(94));
    // Green and Mono are untouched by the table.
    assert_ne!(Ramp::for_theme(ThemePreset::Green, Depth::Indexed), ramp);
    assert_eq!(
        Ramp::for_theme(ThemePreset::Mono, Depth::Indexed),
        Ramp::Mono
    );
}
