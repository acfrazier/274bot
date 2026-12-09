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
