//! Tests of [`super`].

use ratatui::style::Color;

use super::super::scene::models::ModelFeed;
use super::super::test_meshes::FakeSource;
use super::super::wire_cache::WireCache;
use super::*;

const WIDTH: u16 = 34;

fn source() -> FakeSource {
    let mut source = FakeSource::new(1.0);
    source.objs = vec![(995, 10), (1351, 11), (1352, 12), (379, 13)];
    source.missing = vec![13];
    source
}

fn slots() -> Vec<Slot<'static>> {
    vec![
        Slot {
            obj: 995,
            count: 12_500,
            name: "Coins",
        },
        Slot {
            obj: 1351,
            count: 1,
            name: "Bronze axe",
        },
        Slot {
            obj: 379,
            count: 3,
            name: "Lobster",
        },
        Slot {
            obj: 1352,
            count: 1,
            name: "Logs",
        },
        Slot {
            obj: 995,
            count: 25,
            name: "Coins",
        },
    ]
}

fn style(glyphs: Glyphs) -> GridStyle {
    GridStyle {
        ramp: Ramp::Mono,
        glyphs,
    }
}

/// The characters of columns `from..to` of a row.
fn cols(line: &str, from: usize, to: usize) -> String {
    line.chars().skip(from).take(to - from).collect()
}

fn text(buf: &Buffer, area: Rect) -> Vec<String> {
    (area.top()..area.bottom())
        .map(|y| {
            (area.left()..area.right())
                .map(|x| buf[(x, y)].symbol())
                .collect()
        })
        .collect()
}

fn has_braille(line: &str) -> bool {
    line.chars()
        .any(|ch| ('\u{2801}'..='\u{28ff}').contains(&ch))
}

#[test]
fn occupied_slots_draw_braille_thumbnails_with_their_count_and_name() {
    let source = source();
    let mut cache = WireCache::default();
    let area = Rect::new(1, 1, WIDTH, 6);
    let mut buf = Buffer::empty(Rect::new(0, 0, WIDTH + 2, 8));
    let mut grid = InventoryGrid::default();
    let mut feed = ModelFeed {
        cache: &mut cache,
        source: &source,
    };
    let rows = grid.paint(
        &mut buf,
        area,
        slots().iter().copied(),
        style(Glyphs::Braille),
        &mut feed,
    );
    assert_eq!(
        rows,
        Some(4),
        "five slots, four across: two lines of two rows"
    );
    let lines = text(&buf, area);
    assert!(
        has_braille(&cols(&lines[0], 0, 4)) || has_braille(&cols(&lines[1], 0, 4)),
        "{lines:?}"
    );
    assert!(lines[0].contains("12k"), "a stack count: {lines:?}");
    assert!(lines[1].contains("Coin"), "a short name: {lines:?}");
    assert!(lines[1].contains("Bron"), "{lines:?}");
    assert!(!lines[0].contains("x1"), "a single item shows no count");
    assert!(
        lines[2].contains("25"),
        "the second line holds the fifth slot: {lines:?}"
    );
    let lit_cells = (0..2)
        .flat_map(|y| (0..WIDTH).map(move |x| (x, y)))
        .filter(|&(x, y)| has_braille(buf[(area.x + x, area.y + y)].symbol()))
        .count();
    assert!(
        lit_cells >= 6,
        "a cube's edges light several cells per thumbnail: {lit_cells}"
    );
}

#[test]
fn a_slot_whose_model_is_missing_keeps_its_name_but_no_thumbnail() {
    let source = source();
    let mut cache = WireCache::default();
    let area = Rect::new(0, 0, WIDTH, 4);
    let mut buf = Buffer::empty(area);
    let mut grid = InventoryGrid::default();
    let mut feed = ModelFeed {
        cache: &mut cache,
        source: &source,
    };
    let slots = slots();
    grid.paint(
        &mut buf,
        area,
        slots.iter().copied(),
        style(Glyphs::Braille),
        &mut feed,
    )
    .expect("others drew");
    let lines = text(&buf, area);
    let third: String = (16..20).map(|x| buf[(x, 0)].symbol().to_owned()).collect();
    assert!(
        !has_braille(&third),
        "no thumbnail for a missing model: {third:?}"
    );
    assert!(lines[1].contains("Lobs"), "the name stays: {lines:?}");
}

#[test]
fn nothing_is_drawn_and_nothing_touched_when_no_model_is_available() {
    let mut source = FakeSource::new(1.0);
    source.missing = vec![10, 11, 12, 13];
    source.objs = vec![(995, 10), (1351, 11), (1352, 12), (379, 13)];
    let mut cache = WireCache::default();
    let area = Rect::new(0, 0, WIDTH, 6);
    let mut buf = Buffer::empty(area);
    let mut grid = InventoryGrid::default();
    let mut feed = ModelFeed {
        cache: &mut cache,
        source: &source,
    };
    assert_eq!(
        grid.paint(
            &mut buf,
            area,
            slots().iter().copied(),
            style(Glyphs::Braille),
            &mut feed
        ),
        None
    );
    assert_eq!(
        buf,
        Buffer::empty(area),
        "the text list is drawn by the caller"
    );
    let empty = FakeSource::new(1.0);
    let mut feed = ModelFeed {
        cache: &mut cache,
        source: &empty,
    };
    assert_eq!(
        grid.paint(
            &mut buf,
            area,
            slots().iter().copied(),
            style(Glyphs::Braille),
            &mut feed
        ),
        None
    );
}

#[test]
fn a_narrow_or_short_pane_gets_no_grid() {
    let source = source();
    let mut cache = WireCache::default();
    let mut grid = InventoryGrid::default();
    let mut feed = ModelFeed {
        cache: &mut cache,
        source: &source,
    };
    for area in [Rect::new(0, 0, 15, 6), Rect::new(0, 0, WIDTH, 1)] {
        let mut buf = Buffer::empty(area);
        assert_eq!(
            grid.paint(
                &mut buf,
                area,
                slots().iter().copied(),
                style(Glyphs::Braille),
                &mut feed
            ),
            None,
            "{area:?}"
        );
    }
    assert_eq!(slots_across(15), None);
    assert_eq!(slots_across(16), Some(2));
    assert_eq!(slots_across(200), Some(4));
    assert_eq!(rows_needed(34, 5), 4);
    assert_eq!(rows_needed(10, 5), 0);
}

#[test]
fn a_short_pane_shows_the_whole_lines_that_fit() {
    let source = source();
    let mut cache = WireCache::default();
    let area = Rect::new(0, 0, WIDTH, 3);
    let mut buf = Buffer::empty(area);
    let mut grid = InventoryGrid::default();
    let mut feed = ModelFeed {
        cache: &mut cache,
        source: &source,
    };
    assert_eq!(
        grid.paint(
            &mut buf,
            area,
            slots().iter().copied(),
            style(Glyphs::Braille),
            &mut feed
        ),
        Some(2)
    );
}

#[test]
fn the_grid_follows_the_glyph_set_and_the_theme_ramp() {
    let source = source();
    let area = Rect::new(0, 0, WIDTH, 2);
    let amber = Ramp::Steps([Color::Indexed(58); 7]);
    for glyphs in [Glyphs::Quadrant, Glyphs::Ascii] {
        let mut cache = WireCache::default();
        let mut buf = Buffer::empty(area);
        let mut grid = InventoryGrid::default();
        let mut feed = ModelFeed {
            cache: &mut cache,
            source: &source,
        };
        grid.paint(
            &mut buf,
            area,
            slots().iter().copied(),
            GridStyle {
                ramp: amber,
                glyphs,
            },
            &mut feed,
        )
        .expect("drawn");
        let thumb = text(&buf, Rect::new(0, 0, 4, 2)).concat();
        assert!(!has_braille(&thumb), "{glyphs:?}: {thumb:?}");
        match glyphs {
            Glyphs::Quadrant => assert!(
                thumb.chars().any(|c| "▘▝▀▖▌▞▛▗▚▐▜▄▙▟█".contains(c)),
                "{thumb:?}"
            ),
            _ => assert!(thumb.chars().any(|c| ".-:+*#".contains(c)), "{thumb:?}"),
        }
        let coloured = (0..4).any(|x| buf[(x, 0)].fg == Color::Indexed(58));
        assert!(coloured, "the thumbnail takes the theme's ramp");
    }
}

#[test]
fn counts_are_at_most_four_characters() {
    for (count, text) in [
        (2, "2"),
        (999, "999"),
        (9_999, "9999"),
        (10_000, "10k"),
        (125_000, "125k"),
        (999_999, "999k"),
        (1_000_000, "1M"),
        (2_147_000_000, "999M"),
    ] {
        assert_eq!(count_text(count), text);
        assert!(count_text(count).chars().count() <= 4);
    }
}
