use super::*;

fn rows() -> Vec<Row> {
    vec![
        Row::heading("Combat"),
        Row::stop("Goblin"),
        Row::stop("Cow").picked(true),
        Row::heading("Skilling"),
        Row::stop("Miner"),
    ]
}

#[test]
fn the_cursor_skips_headings_and_stops_at_the_ends() {
    let rows = rows();
    let mut list = ListCursor::first(&rows);
    assert_eq!(list.cursor, 1);
    list.step(&rows, 1, false);
    list.step(&rows, 1, false);
    assert_eq!(list.cursor, 4, "the heading between is skipped");
    list.step(&rows, 5, false);
    assert_eq!(list.cursor, 4, "the end stops it");
    list.step(&rows, -1, false);
    list.step(&rows, -1, false);
    list.step(&rows, -1, false);
    assert_eq!(list.cursor, 1, "the start stops it");
}

#[test]
fn wrapping_reaches_the_far_end() {
    let rows = rows();
    let mut list = ListCursor::first(&rows);
    list.step(&rows, -1, true);
    assert_eq!(list.cursor, 4);
    list.step(&rows, 1, true);
    assert_eq!(list.cursor, 1);
}

#[test]
fn the_cursor_starts_on_the_pick_and_moving_it_never_changes_the_pick() {
    let rows = rows();
    let mut list = ListCursor::on_pick(&rows);
    assert_eq!(list.cursor, 2);
    list.step(&rows, 1, false);
    assert_eq!(list.cursor, 4);
    assert!(rows[2].picked && !rows[4].picked);
    assert!(!list.put_on(&rows, 3), "a heading is never a stop");
    assert!(list.put_on(&rows, 1));
}

#[test]
fn the_list_scrolls_with_the_cursor_and_draws_both_marks() {
    let rows: Vec<Row> = (0..40)
        .map(|n| Row::stop(format!("folder {n}")).picked(n == 3))
        .collect();
    let area = Rect::new(0, 0, 30, 6);
    let mut buf = Buffer::empty(area);
    let mut list = ListCursor::first(&rows);
    list.jump(&rows, true);
    let mut hits = Vec::new();
    list.draw(&rows, area, &mut buf, &mut hits);
    assert_eq!(list.scroll, 34);
    assert_eq!(hits.len(), 6);
    let screen: Vec<String> = (0..6)
        .map(|y| (0..30).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect();
    assert!(screen[5].starts_with(">   folder 39"), "{screen:?}");
    list.cursor = 3;
    let mut buf = Buffer::empty(area);
    hits.clear();
    list.draw(&rows, area, &mut buf, &mut hits);
    let line: String = (0..30).map(|x| buf[(x, 0)].symbol()).collect();
    assert!(line.starts_with(">"), "{line:?}");
    assert!(line.contains("✓ folder 3"), "{line:?}");
}
