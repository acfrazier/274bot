//! Execution trace and requirement-spy records for `rs2vm::sim`.

use crate::{Coord, Site, VarpId};

/// Provenance tag attached to each integer on the simulator stack.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Origin {
    /// Ordinary constant or derived integer.
    #[default]
    Plain,
    /// Read from `stat(id)` or `stat_base(id)`.
    Stat {
        /// Skill index `0..21`.
        id: u8,
        /// True when read via `stat_base`.
        base: bool,
    },
    /// Read from `inv_total(inv, obj)`.
    InvTotal {
        /// Inventory id.
        inv: i32,
        /// Object id.
        obj: i32,
    },
    /// Read from `inv_totalcat(inv, category)`.
    InvCat {
        /// Inventory id.
        inv: i32,
        /// Server category id.
        category: i32,
    },
    /// Read from `inv_freespace(inv)`.
    InvFree {
        /// Inventory id.
        inv: i32,
    },
    /// Read from `PUSH_VARP`.
    Varp(VarpId),
    /// Read from `PUSH_VARBIT`.
    Varbit(u16),
}

/// One branch comparison evaluated against a tracked state origin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchCheck {
    /// Bytecode site of the branch instruction.
    pub site: Site,
    /// Provenance of the tracked operand.
    pub origin: Origin,
    /// Actual value observed on the tracked side.
    pub actual: i32,
    /// Comparison operator (`==`, `!=`, `<`, `<=`, `>`, `>=`) with tracked side on the left.
    pub op: &'static str,
    /// Constant or compared threshold on the right.
    pub threshold: i32,
    /// Whether the branch jumped.
    pub taken: bool,
}

/// One multi-option dialog pause encountered during execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialogPrompt {
    /// Bytecode site of `p_pausebutton`.
    pub site: Site,
    /// Offered option texts in display order.
    pub options: Vec<String>,
    /// Zero-based index chosen, or `None` if no authored choice matched.
    pub chosen_index: Option<usize>,
    /// Authored choice string that matched, if any.
    pub matched_choice: Option<String>,
}

/// One varp write observed during execution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VarpWrite {
    /// Bytecode site.
    pub site: Site,
    /// Backing varp id.
    pub varp: VarpId,
    /// Value before write.
    pub old: i32,
    /// Value after write.
    pub new: i32,
}

/// One inventory addition or removal observed during execution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvDelta {
    /// Bytecode site.
    pub site: Site,
    /// Inventory id.
    pub inv: i32,
    /// Object id.
    pub obj: i32,
    /// Signed quantity change (`+added` or `-removed`).
    pub delta: i32,
    /// Requested quantity that failed to fit (`> 0` indicates bag full).
    pub overflow: i32,
}

/// One RNG roll encountered during execution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RngRoll {
    /// Bytecode site.
    pub site: Site,
    /// `"random"`, `"randominc"`, or `"stat_random"`.
    pub kind: &'static str,
    /// Primary parameter (`n` for `random`, `stat_id` for `stat_random`).
    pub param: i32,
    /// Low/high bounds for `stat_random`, or `(0, n)` for `random`.
    pub bounds: (i32, i32),
}

/// Reason execution stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SimStop {
    /// Script (and queued follow-ups) returned normally.
    Finished,
    /// A multi-option dialog had no matching choice in `ctx.choices`.
    UnmatchedDialog {
        /// Pause site.
        site: Site,
        /// Options offered on screen.
        options: Vec<String>,
    },
    /// Hit instruction budget (possible infinite loop or huge script).
    InstructionLimit {
        /// Last site.
        site: Site,
    },
    /// Engine/runtime error (missing script, stack underflow, etc.).
    Error {
        /// Failure site.
        site: Site,
        /// Human-readable reason.
        reason: String,
    },
}

/// Full execution trace of one simulated script invocation.
#[derive(Clone, Debug, Default)]
pub struct SimTrace {
    /// Total instructions executed.
    pub instructions: u32,
    /// All varp writes in order.
    pub varp_writes: Vec<VarpWrite>,
    /// All tracked branch checks (stat, inv, varp, varbit).
    pub branch_checks: Vec<BranchCheck>,
    /// All inventory additions/removals.
    pub inv_deltas: Vec<InvDelta>,
    /// All player position changes `(from, to, kind)`.
    pub moves: Vec<(Coord, Coord, &'static str)>,
    /// All chat/game messages printed via `mes` or dialog boxes.
    pub messages: Vec<String>,
    /// All multi-option dialog prompts encountered.
    pub dialogs: Vec<DialogPrompt>,
    /// All `npc_changetype` mutations observed `(old_id, new_id)`.
    pub npc_morphs: Vec<(i32, i32)>,
    /// All RNG rolls observed.
    pub rng_rolls: Vec<RngRoll>,
    /// Any non-cosmetic command names that fell back to signature-only stubs.
    pub unmodelled_ops: Vec<String>,
}

/// Result of running one script on `rs2vm::sim`.
#[derive(Clone, Debug)]
pub struct SimRun {
    /// Terminal status.
    pub stop: SimStop,
    /// Recorded trace and spy observations.
    pub trace: SimTrace,
}
