//! The focused game client's input seam: one already-resolved [`GameInputEvent`]
//! and the fixed-capacity [`GameInputQueue`] that stages them for one dispatch
//! frame.

use crate::surface::{InputEv, InputSender};

/// One already-resolved input for the focused game client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameInputEvent {
    /// A captured panel event sent to the focused slot.
    Captured(InputEv),
    /// A client wire command (TUI movement and dialogue).
    Wire(host_play::WireCmd),
}

impl GameInputEvent {
    /// Stage one client-pathfound walk step without exposing the host command type.
    pub fn walk(x: i32, z: i32, level: i32) -> Self {
        Self::Wire(host_play::WireCmd::Walk { x, z, level })
    }

    /// Stage a request to continue the focused client's dialogue.
    pub fn continue_dialogue() -> Self {
        Self::Wire(host_play::WireCmd::Continue)
    }

    /// Stage the selected dialogue answer for the focused client.
    pub fn answer(option: i32) -> Self {
        Self::Wire(host_play::WireCmd::Answer(option))
    }

    /// Stage a scene walk the client settles at the nearest reachable tile
    /// to `(x, z)`: the client's own ground click.
    pub fn walk_nearest(x: i32, z: i32, level: i32) -> Self {
        Self::Wire(host_play::WireCmd::WalkNearest { x, z, level })
    }

    /// Stage the 1-based menu slot `operation` of `target`, resolved on the
    /// slot's own thread against its current snapshot (a target that left or
    /// changed is refused there, see [`crate::OperatorSession::take_wire_refusals`]).
    pub fn op(target: host_play::OpRef, operation: u8) -> Self {
        Self::Wire(host_play::WireCmd::Op { target, operation })
    }

    /// Stage the client's orbit camera (`yaw` 0-2047, `pitch` 128-383): the
    /// viewport follows the client's camera, so an operator orbit is written
    /// to the client and read back from its snapshot.
    pub fn camera(yaw: i32, pitch: i32) -> Self {
        Self::Wire(host_play::WireCmd::Camera { yaw, pitch })
    }
}

const GAME_INPUT_CAPACITY: usize = 512;

pub(super) struct StagedGameInput {
    pub(super) event: GameInputEvent,
    pub(super) sender: Option<InputSender>,
}

impl StagedGameInput {
    pub(super) fn sender<'a>(
        &'a self,
        fallback: Option<&'a InputSender>,
    ) -> Option<&'a InputSender> {
        self.sender.as_ref().or(fallback)
    }
}

pub(super) struct GameInputQueue {
    events: [Option<StagedGameInput>; GAME_INPUT_CAPACITY],
    len: usize,
    overflowed: bool,
}

impl Default for GameInputQueue {
    fn default() -> Self {
        Self {
            events: std::array::from_fn(|_| None),
            len: 0,
            overflowed: false,
        }
    }
}

impl GameInputQueue {
    pub(super) fn clear(&mut self) {
        for event in &mut self.events[..self.len] {
            *event = None;
        }
        self.len = 0;
        self.overflowed = false;
    }

    pub(super) fn push(&mut self, event: GameInputEvent) -> bool {
        self.push_with_sender(event, None)
    }

    pub(super) fn push_to(&mut self, event: GameInputEvent, sender: &InputSender) -> bool {
        self.push_with_sender(event, Some(sender.duplicate()))
    }

    pub(super) fn push_with_sender(
        &mut self,
        event: GameInputEvent,
        sender: Option<InputSender>,
    ) -> bool {
        let Some(slot) = self.events.get_mut(self.len) else {
            self.overflowed = true;
            return false;
        };
        *slot = Some(StagedGameInput { event, sender });
        self.len += 1;
        true
    }

    pub(super) fn is_empty(&self) -> bool {
        self.len == 0 && !self.overflowed
    }

    pub(super) fn is_overflowed(&self) -> bool {
        self.overflowed
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &StagedGameInput> + '_ {
        self.events[..self.len].iter().flatten()
    }
}
