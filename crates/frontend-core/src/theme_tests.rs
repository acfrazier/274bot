use super::*;

#[test]
fn amber_is_the_default_and_matches_the_panel_accent() {
    assert_eq!(ThemePreset::default(), ThemePreset::Amber);
    let tokens = ThemePreset::Amber.tokens().expect("amber has colours");
    assert_eq!(tokens.text, Rgb(0xFF, 0xB0, 0x00));
    assert_eq!(tokens.ramp[4], tokens.text);
}

#[test]
fn mono_has_no_colours_and_cycling_visits_every_preset() {
    assert!(ThemePreset::Mono.tokens().is_none());
    let mut seen = vec![ThemePreset::Amber];
    let mut at = ThemePreset::Amber.next();
    while at != ThemePreset::Amber {
        seen.push(at);
        at = at.next();
    }
    assert_eq!(seen, ThemePreset::ALL);
}

#[test]
fn saved_spellings_round_trip_and_unknown_ones_read_as_default() {
    for preset in ThemePreset::ALL {
        assert_eq!(ThemePreset::parse(preset.as_str()), Some(preset));
        let json = serde_json::to_value(preset).expect("serializes");
        assert_eq!(
            serde_json::from_value::<ThemePreset>(json).expect("deserializes"),
            preset
        );
    }
    for junk in [
        serde_json::json!("purple"),
        serde_json::json!(7),
        serde_json::json!(null),
    ] {
        assert_eq!(
            serde_json::from_value::<ThemePreset>(junk).expect("never fails"),
            ThemePreset::Amber
        );
    }
}
