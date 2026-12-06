//! Cycle specification, animation instructions and per-tick signals.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CycleSpec {
    pub(crate) shape: Shape,
    pub(crate) roll_signal: RollSignal,
    pub(crate) delay_drop: bool,
    pub(crate) depletes: bool,
    pub(crate) native_arm: u8,
    pub(crate) act_min_d: u8,
    pub(crate) act_silent: bool,
}

/// The three behaviour flags a cycle spec carries.
#[derive(Clone, Copy)]
pub(crate) struct CycleFlags {
    pub(crate) delay_drop: bool,
    pub(crate) depletes: bool,
    pub(crate) act_silent: bool,
}

impl CycleSpec {
    pub(crate) const fn new(
        shape: Shape,
        roll_signal: RollSignal,
        flags: CycleFlags,
        native_arm: u8,
        act_min_d: u8,
    ) -> Self {
        Self {
            shape,
            roll_signal,
            delay_drop: flags.delay_drop,
            depletes: flags.depletes,
            native_arm,
            act_min_d,
            act_silent: flags.act_silent,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AnimInstruction {
    pub(crate) serial: u32,
    pub(crate) class: AnimClass,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CycleStep {
    Wait,
    Batch,
    Click,
    Native(OffReason),
}

/// What the consumer observed during one poll. Bounded booleans mean newly seen at this poll.
pub(crate) struct CycleSignals<'a> {
    pub(crate) tick: u64,
    pub(crate) anim: Option<AnimInstruction>,
    pub(crate) act_line: bool,
    pub(crate) success_line: bool,
    pub(crate) fletch: bool,
    pub(crate) content_refusal: bool,
    pub(crate) menu_open: bool,
    pub(crate) product_rose: bool,
    pub(crate) target_ready: bool,
    /// The consumer can admit a complete batch now, without spending its budget first.
    pub(crate) batch_permitted: bool,
    /// Native completion tick and the unchanged API packet-clock receipt.
    pub(crate) receipt: Option<(u64, &'a ServerOrderedDispatch)>,
    pub(crate) checked_receipt: Option<(u64, bool)>,
}
