//! What a draw keeps from frame to frame to format and lay out its text.

use ratatui::layout::Rect;

/// What a draw keeps from frame to frame, so a steady frame formats and lays
/// out its text without allocating.
#[derive(Default)]
pub(crate) struct FrameText {
    /// A buffer for formatting one line.
    pub(crate) scratch: String,
    /// The Bot tab's viewport target block.
    pub(crate) target: crate::text::TextLines,
    /// The status pane's and the inv/stats/locs pane's text, laid out again
    /// only when it changes.
    pub(crate) status: crate::text::WrappedText,
    pub(crate) inv: crate::text::WrappedText,
    pub(crate) bots: crate::status::BotsCell,
    /// The Bot tab's last status and inventory split.
    pub(crate) split: Option<StatusSplit>,
}

/// The Bot tab's status and inventory rects and the pane rect and inventory
/// height they were split for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StatusSplit {
    pub(crate) rest: Rect,
    pub(crate) inventory_h: Option<u16>,
    pub(crate) rects: [Rect; 2],
}
