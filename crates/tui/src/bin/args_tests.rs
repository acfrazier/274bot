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

#[test]
fn tern_is_a_flag_alone_or_with_the_vector_demo() {
    assert!(!parse_args_from(["--user", "ada"]).expect("parses").tern);
    let alone = parse_args_from(["--tern"]).expect("--tern alone");
    assert!(alone.tern && !alone.vector_demo);
    let demo = parse_args_from(["--tern", "--vector-demo"]).expect("--tern with the demo");
    assert!(demo.tern && demo.vector_demo && demo.vector_scene.is_none());
    let scene = parse_args_from(["--vector-demo", "--vector-scene", "3", "--tern"]).expect("scene");
    assert!(scene.tern && scene.vector_scene == Some(3));
}

#[test]
fn tern_refuses_the_harness_modes() {
    for other in [
        ["--live", "script_x"].as_slice(),
        ["--map-bundle", "out"].as_slice(),
    ] {
        let mut args = vec!["--tern"];
        args.extend_from_slice(other);
        let error = parse_args_from(args).expect_err("tern is interactive");
        assert!(
            error.contains("--tern draws the interactive cockpit"),
            "{error}"
        );
    }
}
