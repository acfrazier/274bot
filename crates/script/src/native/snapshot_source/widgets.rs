//! Puzzle, carried-item and widget fact inputs of the native snapshot.

use super::*;

/// The open puzzle board's piece container, the rows it stores and its
/// session generation. ONE value: a present board always writes
/// `component_id`, `size` and `items` together, and the generation is
/// written in the same buffer (never without the table), so a buffer can
/// never carry one session's rows beside another session's generation.
/// Kept off [`SnapshotInput`] (like [`NativeFactsInput`]) so one-shot
/// callers that never walked a board do not gain an observation they did
/// not make.
#[derive(Clone, Copy)]
pub struct PuzzleBoardInput<'a> {
    /// The identified TYPE_INV component, or `-1` for an observed closed
    /// board (posted as `{ -1, 0, [] }` plus the generation, NOT omitted —
    /// an omitted slot keeps the isolate's last board).
    pub component_id: i32,
    /// The component's `link_obj_type` slot count, not `items.len()`: a
    /// wrong size is an observation and is posted as observed.
    pub size: i32,
    /// The identified widget's stored rows, sparse (an empty slot
    /// contributes no row). Empty is a real board with no pieces.
    pub items: &'a [ItemRowInput<'a>],
    /// Session identity of the board family. Bumps on session open, close
    /// or a new component id — never on a piece move.
    pub generation: u64,
}

/// One navigator-named gate short: an `item_req` stack the strict route
/// needed and the player's posted pack could not prove. `name` is the host obj
/// table's display name for `id` and is `None` when that table has none — the
/// join is always the id, so a row without a name is still posted.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CarryInput<'a> {
    pub id: i32,
    pub count: i32,
    pub name: Option<&'a str>,
}

/// One currently posted widget text row (`reader.ifText`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct WidgetTextInput<'a> {
    pub component_id: i32,
    pub text: &'a str,
    /// Number of observed TYPE_INV rows; `-1` for non-inventory widgets.
    pub item_count: i32,
}

/// One selected widget row for the synchronous ClientAdapter projections.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct WidgetFactInput<'a> {
    pub component_id: i32,
    pub root_component_id: i32,
    pub parent_id: i32,
    pub type_: i32,
    pub button_type: i32,
    pub client_code: i32,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub hidden: bool,
    pub text: Option<&'a str>,
    pub alternate_text: Option<&'a str>,
    pub button_text: Option<&'a str>,
    pub target_base: Option<&'a str>,
    pub model_type: i32,
    pub model_id: i32,
    pub script_opcode: i32,
    pub script_varp: i32,
    pub script_value: i32,
    pub colour: i32,
    pub inventory_ready: bool,
    pub items: &'a [ItemRowInput<'a>],
}
