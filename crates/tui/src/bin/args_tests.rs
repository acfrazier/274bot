//! Tests of [`super`].

use super::parse_args_from;
use crate::vector::widget::Glyphs;

#[test]
fn glyphs_picks_the_glyph_set_and_rejects_anything_else() {
    for (value, want) in [
        ("braille", Glyphs::Braille),
        ("quad", Glyphs::Quadrant),
        ("ascii", Glyphs::Ascii),
    ] {
        let args = parse_args_from(["--glyphs", value]).expect("a glyph set");
        assert_eq!(args.glyphs, Some(want), "{value}");
    }
    assert_eq!(
        parse_args_from(["--user", "ada"]).expect("parses").glyphs,
        None
    );
    let error = parse_args_from(["--glyphs", "emoji"]).expect_err("not a glyph set");
    assert!(
        error.contains("--glyphs needs braille, quad or ascii"),
        "{error}"
    );
    assert!(
        parse_args_from(["--glyphs"]).is_err(),
        "a value is required"
    );
}
