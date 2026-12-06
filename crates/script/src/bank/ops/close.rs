//! The Close verb's baseline and completion scan.

// --- close -----------------------------------------------------------------

/// The bank session and side root seen when the Close verb was sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CloseBaseline {
    pub generation: u64,
    /// `-1` when no side root was up.
    pub side: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseScan {
    /// Already shut at begin: true, no verb.
    AlreadyShut,
    Waiting,
    /// Main shut, the old side root gone or changed, and a newer session.
    Complete,
    /// Main shut but the old side root is still up: backpack ops are not
    /// restored yet.
    SideHeld,
    /// Open again in another session, or the login session ended.
    SessionReplaced,
    TimedOut,
}

pub fn close_begin(open: bool) -> Option<CloseScan> {
    (!open).then_some(CloseScan::AlreadyShut)
}

/// The per-poll facts a close reads beyond the bank's own session fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CloseFlags {
    /// The main bank interface is open.
    pub open: bool,
    /// The poll is still in the login session that started the close.
    pub same_login: bool,
    /// The close deadline has passed.
    pub deadline_reached: bool,
}

pub fn close_progress(
    flags: CloseFlags,
    side: i32,
    generation: u64,
    baseline: CloseBaseline,
) -> CloseScan {
    let CloseFlags {
        open,
        same_login,
        deadline_reached,
    } = flags;
    if !same_login || (open && generation != baseline.generation) {
        return CloseScan::SessionReplaced;
    }
    let side_released = baseline.side < 0 || side != baseline.side;
    if !open && side_released && generation > baseline.generation {
        CloseScan::Complete
    } else if deadline_reached {
        CloseScan::TimedOut
    } else if !open && !side_released {
        CloseScan::SideHeld
    } else {
        CloseScan::Waiting
    }
}

// --- frozen chunk ladder ---------------------------------------------------
