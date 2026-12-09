//! Tests of [`super`]: the Lumbridge frame as a document.

use frontend_core::ThemePreset;

use super::*;
use crate::vector::scene::fixture;
use crate::vector::scene::svg::StrokeLayer;

fn frame(xray: bool) -> (Vec<StrokeLayer>, (u32, u32)) {
    let beam = fixture::strokes(DOTS, xray, PATH_BUDGET);
    let size = beam.size();
    (beam.finish(), size)
}

fn lumbridge(theme: ThemePreset, xray: bool, marks: &Marks) -> String {
    let (layers, size) = frame(xray);
    document(&layers, size, &Palette::of(theme), marks)
}

#[test]
fn the_document_is_a_sized_svg_with_strokes_under_the_blob_limit() {
    let svg = lumbridge(ThemePreset::Amber, false, &Marks::default());
    assert!(svg.starts_with("<svg ") && svg.ends_with("</svg>"));
    assert!(svg.contains(r#"viewBox="0 0 960 600""#), "{}", &svg[..200]);
    assert!(svg.contains(r#"d="M"#), "the strokes are path data");
    assert!(svg.len() < LIMIT, "{} bytes", svg.len());
    assert!(!svg.contains("<style") && !svg.contains("style="));
}

#[test]
fn the_busiest_frame_stays_under_the_limit_at_any_budget() {
    let (layers, size) = frame(true);
    let svg = document(
        &layers,
        size,
        &Palette::of(ThemePreset::Green),
        &Marks::default(),
    );
    assert!(svg.len() < LIMIT, "{} bytes", svg.len());
}

#[test]
fn xray_adds_dashed_dim_strokes_and_a_solid_frame_has_none() {
    let solid = lumbridge(ThemePreset::Amber, false, &Marks::default());
    let xray = lumbridge(ThemePreset::Amber, true, &Marks::default());
    assert!(!solid.contains("stroke-dasharray"));
    assert!(xray.contains("stroke-dasharray") && xray.contains(r#"stroke-opacity=".7""#));
}

#[test]
fn each_theme_colours_the_strokes_with_its_own_ramp() {
    for theme in ThemePreset::ALL {
        let svg = lumbridge(theme, false, &Marks::default());
        let palette = Palette::of(theme);
        assert!(svg.contains(palette.backdrop), "{theme:?}");
        assert!(
            palette
                .ramp
                .iter()
                .any(|colour| svg.contains(colour.as_str())),
            "{theme:?} draws with its ramp"
        );
        let other = ThemePreset::ALL
            .into_iter()
            .find(|other| *other != theme)
            .expect("another theme");
        let foreign = Palette::of(other);
        assert!(
            !foreign
                .ramp
                .iter()
                .filter(|colour| !palette.ramp.contains(colour))
                .any(|colour| svg.contains(colour.as_str())),
            "{theme:?} never uses {other:?}'s colours"
        );
    }
    let amber = Palette::of(ThemePreset::Amber);
    assert!(amber.ramp[6].starts_with("#ff") || amber.ramp[6].starts_with("#fe"));
}

#[test]
fn a_target_mark_is_drawn_in_the_selection_colour() {
    let palette = Palette::of(ThemePreset::Amber);
    let marks = Marks {
        selected: Some(Reticle::Frame(CellRect {
            col: 10,
            row: 5,
            cols: 4,
            rows: 6,
        })),
        hover: None,
    };
    let svg = lumbridge(ThemePreset::Amber, false, &marks);
    let plain = lumbridge(ThemePreset::Amber, false, &Marks::default());
    assert!(svg.len() > plain.len());
    assert!(svg.contains(&format!(
        r#"stroke="{}" stroke-width="1.6""#,
        palette.selected
    )));
}
