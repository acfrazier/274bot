//! Tests of [`super`].

use super::parse_operator_args;
use crate::vector::widget::Glyphs;

#[test]
fn glyphs_picks_the_glyph_set_and_rejects_anything_else() {
    for (value, want) in [
        ("braille", Glyphs::Braille),
        ("quad", Glyphs::Quadrant),
        ("ascii", Glyphs::Ascii),
    ] {
        let args = parse_operator_args(["--glyphs", value]).expect("a glyph set");
        assert_eq!(args.glyphs, Some(want), "{value}");
    }
    assert_eq!(
        parse_operator_args(["--user", "ada"])
            .expect("parses")
            .glyphs,
        None
    );
    let error = parse_operator_args(["--glyphs", "emoji"]).expect_err("not a glyph set");
    assert!(
        error.contains("--glyphs needs braille, quad or ascii"),
        "{error}"
    );
    assert!(
        parse_operator_args(["--glyphs"]).is_err(),
        "a value is required"
    );
}

#[test]
fn tern_is_a_flag_alone_or_with_the_vector_demo() {
    assert!(!parse_operator_args(["--user", "ada"]).expect("parses").tern);
    let alone = parse_operator_args(["--tern"]).expect("--tern alone");
    assert!(alone.tern && !alone.vector_demo);
    let demo = parse_operator_args(["--tern", "--vector-demo"]).expect("--tern with the demo");
    assert!(demo.tern && demo.vector_demo && demo.vector_scene.is_none());
    let scene =
        parse_operator_args(["--vector-demo", "--vector-scene", "3", "--tern"]).expect("scene");
    assert!(scene.tern && scene.vector_scene == Some(3));
}

#[test]
fn tern_refuses_map_bundle() {
    let error = parse_operator_args(["--tern", "--map-bundle", "out"]).expect_err("interactive");
    assert!(
        error.contains("--tern draws the interactive cockpit"),
        "{error}"
    );
}

#[test]
fn the_operator_parser_refuses_every_proof_flag() {
    for flags in [
        ["--live", "script_x"].as_slice(),
        ["--catalog-core"].as_slice(),
        ["--pair-core"].as_slice(),
        ["--live-file", "scenario.luau"].as_slice(),
    ] {
        let error = parse_operator_args(flags.iter().copied()).expect_err("a proof flag");
        assert!(error.contains(&format!("unknown {}", flags[0])), "{error}");
    }
}

#[cfg(feature = "live-harness")]
mod harness {
    use super::super::parse_args_from;

    #[test]
    fn tern_refuses_the_harness_modes() {
        let error = parse_args_from(["--tern", "--live", "script_x"]).expect_err("interactive");
        assert!(
            error.contains("--tern draws the interactive cockpit"),
            "{error}"
        );
    }

    #[test]
    fn the_harness_parser_keeps_the_operator_flags() {
        let args = parse_args_from(["--live", "script_x", "--user", "ada", "--glyphs", "quad"])
            .expect("proof and operator flags");
        assert_eq!(args.live.as_deref(), Some("script_x"));
        assert_eq!(args.users, ["ada"]);
        assert!(args.glyphs.is_some());
    }

    #[test]
    fn a_core_flag_needs_a_live_run() {
        let error = parse_args_from(["--pair-core"]).expect_err("no --live");
        assert!(error.contains("qualify a --live"), "{error}");
    }
}
