//! The text measurements the layout makes: how many cells a string
//! occupies, and the prefix of a string that fits a cell budget.

/// The prefix of `text` that fits in `cells` cells, and whether the
/// caller must draw an ellipsis after it. Text that fits returns
/// itself and `false`. Longer text returns its first `cells - 1`
/// chars and `true`, so the prefix plus the ellipsis use `cells`
/// cells. Zero cells fit nothing, not even the ellipsis.
pub fn clipped_prefix(text: &str, cells: usize) -> (&str, bool) {
    if cells == 0 {
        return ("", false);
    }
    let mut last_start = 0usize;
    for (count, (index, _ch)) in text.char_indices().enumerate() {
        if count == cells {
            return (&text[..last_start], true);
        }
        if count == cells - 1 {
            last_start = index;
        }
    }
    (text, false)
}

/// The cell width of `text` at `cell_w`.
pub(super) fn text_cells(text: &str, cell_w: f32) -> f32 {
    text.chars().count() as f32 * cell_w
}
