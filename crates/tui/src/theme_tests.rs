use super::*;
use ratatui::layout::Rect;
use ratatui::style::Style;

fn sample() -> Buffer {
    let mut buf = Buffer::empty(Rect::new(0, 0, 8, 1));
    buf.set_string(0, 0, "│", Style::default());
    buf.set_string(1, 0, "a", Style::default());
    buf.set_string(2, 0, "d", Style::default().add_modifier(Modifier::DIM));
    buf.set_string(3, 0, "y", Style::default().fg(Color::Yellow));
    buf.set_string(4, 0, "r", Style::default().fg(Color::Red));
    buf
}

#[test]
fn amber_colours_text_dim_lines_and_the_focus_accent() {
    let mut buf = sample();
    apply(&mut buf, ThemePreset::Amber, Depth::TrueColor);
    assert_eq!(buf[(0, 0)].fg, Color::Rgb(0x6E, 0x4A, 0x10), "a box line");
    assert_eq!(buf[(1, 0)].fg, Color::Rgb(0xFF, 0xB0, 0x00), "text");
    assert_eq!(buf[(2, 0)].fg, Color::Rgb(0xB0, 0x7A, 0x1A), "dim text");
    assert!(!buf[(2, 0)].modifier.contains(Modifier::DIM));
    assert_eq!(buf[(3, 0)].fg, Color::Rgb(0xFF, 0xD0, 0x60), "emphasis");
    assert_eq!(buf[(4, 0)].fg, Color::Red, "a widget's own colour stays");
    assert_eq!(buf[(1, 0)].bg, Color::Reset, "the terminal's black stays");
}

#[test]
fn mono_leaves_the_frame_to_the_terminal() {
    let mut buf = sample();
    let before = buf.clone();
    apply(&mut buf, ThemePreset::Mono, Depth::TrueColor);
    assert_eq!(buf, before);
}

#[test]
fn a_256_colour_terminal_gets_the_nearest_cube_entry() {
    let mut buf = sample();
    apply(&mut buf, ThemePreset::Amber, Depth::Indexed);
    assert_eq!(buf[(1, 0)].fg, Color::Indexed(214), "#FFB000 is cube 214");
}
