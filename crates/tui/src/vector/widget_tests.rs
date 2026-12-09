//! Tests of the glyph sets.

use super::*;

fn stroke_buffer() -> Phosphor {
    let mut phosphor = Phosphor::new();
    phosphor.resize(12, 5);
    phosphor.trace(-0.9, -0.5, 0.9, 0.7, 1.0);
    phosphor.trace(-0.9, 0.7, 0.9, -0.5, 0.6);
    phosphor
}

fn render(phosphor: &Phosphor, glyphs: Glyphs) -> Vec<String> {
    let area = Rect::new(0, 0, phosphor.cols(), phosphor.rows());
    let mut buf = Buffer::empty(area);
    VectorWidget::new(phosphor)
        .palette(Palette::TrueColor)
        .glyphs(glyphs)
        .render(area, &mut buf);
    (0..area.height)
        .map(|y| {
            (0..area.width)
                .map(|x| buf[(x, y)].symbol().to_owned())
                .collect()
        })
        .collect()
}

#[test]
fn the_glyph_set_follows_the_terminal_and_the_locale() {
    use Glyphs::{Ascii, Braille, Quadrant};
    for (term, locale, want) in [
        (None, None, Braille),
        (Some("xterm-256color"), Some("en_US.UTF-8"), Braille),
        (Some("xterm-256color"), Some("en_GB.utf8"), Braille),
        (Some("linux"), Some("en_US.UTF-8"), Quadrant),
        (Some("linux"), None, Quadrant),
        (Some("xterm"), Some("C"), Ascii),
        (Some("xterm"), Some("POSIX"), Ascii),
        (Some("linux"), Some("en_US.ISO-8859-1"), Ascii),
    ] {
        assert_eq!(
            Glyphs::from_terminal(term, locale),
            want,
            "{term:?} {locale:?}"
        );
    }
    assert_eq!(Glyphs::parse("braille"), Some(Braille));
    assert_eq!(Glyphs::parse("quad"), Some(Quadrant));
    assert_eq!(Glyphs::parse("ascii"), Some(Ascii));
    assert_eq!(Glyphs::parse("Braille"), None);
    assert_eq!(Glyphs::default(), Braille);
}

#[test]
fn braille_dots_fold_into_quadrants_by_the_corner_they_sit_in() {
    let bit = |lx, ly| braille_bit(lx, ly);
    for (bits, want) in [
        (0, ' '),
        (bit(0, 0), '▘'),
        (bit(0, 1), '▘'),
        (bit(1, 0), '▝'),
        (bit(1, 1), '▝'),
        (bit(0, 2), '▖'),
        (bit(0, 3), '▖'),
        (bit(1, 2), '▗'),
        (bit(1, 3), '▗'),
        (bit(0, 0) | bit(1, 1), '▀'),
        (bit(0, 2) | bit(1, 3), '▄'),
        (bit(0, 0) | bit(0, 3), '▌'),
        (bit(1, 1) | bit(1, 2), '▐'),
        (bit(0, 0) | bit(1, 3), '▚'),
        (bit(1, 0) | bit(0, 3), '▞'),
        (0xff, '█'),
    ] {
        assert_eq!(Glyphs::Quadrant.glyph(bits), want, "{bits:#04x}");
    }
}

#[test]
fn ascii_density_rises_with_the_dots_lit() {
    let mut steps = Vec::new();
    for lit in 1..=8 {
        let bits = (0..lit).fold(0_u8, |bits, k| bits | braille_bit(k % 2, k / 2));
        steps.push(Glyphs::Ascii.glyph(bits));
    }
    assert_eq!(steps.first(), Some(&'.'));
    assert_eq!(steps.last(), Some(&'#'));
    let rank = |ch: char| {
        ASCII_DENSITY
            .iter()
            .position(|&d| d == ch)
            .expect("a density glyph")
    };
    assert!(
        steps.windows(2).all(|pair| rank(pair[0]) <= rank(pair[1])),
        "{steps:?}"
    );
    assert_eq!(
        steps.iter().collect::<std::collections::HashSet<_>>().len(),
        6,
        "all six steps are used"
    );
}

#[test]
fn each_glyph_set_draws_only_its_own_characters() {
    let phosphor = stroke_buffer();
    let braille = render(&phosphor, Glyphs::Braille).concat();
    assert!(braille
        .chars()
        .all(|ch| ch == ' ' || ('\u{2800}'..='\u{28ff}').contains(&ch)));
    let lit = braille.chars().filter(|&ch| ch != ' ').count();
    assert!(lit > 10, "a stroke lights cells: {lit}");

    let quad = render(&phosphor, Glyphs::Quadrant).concat();
    assert!(
        quad.chars()
            .all(|ch| ch == ' ' || "▘▝▀▖▌▞▛▗▚▐▜▄▙▟█".contains(ch)),
        "{quad}"
    );
    assert_eq!(
        quad.chars().filter(|&ch| ch != ' ').count(),
        lit,
        "the same cells are lit"
    );

    let ascii = render(&phosphor, Glyphs::Ascii).concat();
    assert!(ascii.is_ascii(), "plain ASCII all through: {ascii}");
    assert!(
        ascii.chars().all(|ch| ch == ' ' || ".-:+*#".contains(ch)),
        "{ascii}"
    );
    assert_eq!(ascii.chars().filter(|&ch| ch != ' ').count(), lit);
}

#[test]
fn the_default_widget_is_braille_so_existing_frames_do_not_change() {
    let phosphor = stroke_buffer();
    let area = Rect::new(0, 0, 12, 5);
    let (mut default, mut explicit) = (Buffer::empty(area), Buffer::empty(area));
    VectorWidget::new(&phosphor)
        .palette(Palette::TrueColor)
        .render(area, &mut default);
    VectorWidget::new(&phosphor)
        .palette(Palette::TrueColor)
        .glyphs(Glyphs::Braille)
        .render(area, &mut explicit);
    assert_eq!(default, explicit);
}
