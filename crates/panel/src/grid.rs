//! MultiBox grid-mode cell layout: the Game pane divided into equal slots,
//! one 765:503 applet fitted per slot.

/// Applet aspect (`client::APPLET_W` / `APPLET_H`), the shape every cell
/// keeps no matter how the pane is divided.
pub const CELL_ASPECT: f32 = 765.0 / 503.0;

/// Row-major cell rects `[x, y, w, h]` in Game-pane content space, one per
/// member. The pane is split into `cols` equal slots wide and
/// `ceil(n / cols)` rows tall; each cell is the largest 765:503 box that
/// fits its slot, centred in it. `cols` is chosen to maximise the cell
/// area. Empty when `n` is zero or the pane has no room.
pub fn grid_cells(n: usize, avail: [f32; 2]) -> Vec<[f32; 4]> {
    if n == 0 || avail[0] <= 0.0 || avail[1] <= 0.0 {
        return Vec::new();
    }
    let (aw, ah) = (avail[0], avail[1]);
    let mut best = (1usize, 0.0f32, 0.0f32); // (cols, cell_w, cell_h)
    for cols in 1..=n {
        let rows = n.div_ceil(cols);
        let scale = ((aw / cols as f32) / 765.0).min((ah / rows as f32) / 503.0);
        let (w, h) = (765.0 * scale, 503.0 * scale);
        if w * h > best.1 * best.2 {
            best = (cols, w, h);
        }
    }
    let (cols, w, h) = best;
    let rows = n.div_ceil(cols);
    let (slot_w, slot_h) = (aw / cols as f32, ah / rows as f32);
    (0..n)
        .map(|i| {
            let (col, row) = (i % cols, i / cols);
            [
                col as f32 * slot_w + ((slot_w - w) * 0.5).max(0.0),
                row as f32 * slot_h + ((slot_h - h) * 0.5).max(0.0),
                w,
                h,
            ]
        })
        .collect()
}
