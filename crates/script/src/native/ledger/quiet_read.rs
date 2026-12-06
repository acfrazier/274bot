//! Quiet-read lease and its wall bound.

use super::*;

/// The quiet-read lease's wall bound. It is the paint-hide cap from the
/// begin, and the hold's own bound from the begin and from each window the
/// owner arms: a paused or stranded reader stops hiding the page, and stops
/// holding the host, after this, whatever its owner does.
pub(in crate::native) const QUIET_READ_WALL_BOUND: Duration = Duration::from_secs(10);

/// The ledger's record of the live quiet read.
#[derive(Debug, Clone, Copy)]
pub(crate) struct QuietRead {
    pub request: NonZeroU64,
    pub lease: NonZeroU64,
    /// Wall time of the begin. The paint-hide cap runs from here and never
    /// moves.
    pub since: Instant,
    /// The lease's wall bound for the hold. It starts at the begin and each
    /// window the owner arms (its click, its capture, its close) takes a
    /// fresh bound from that poll, so a click never goes out against a lease
    /// whose bound passes in the frame that sends it. The same rule as the
    /// compatibility read's `renew_hold`.
    pub hold_until: Instant,
}

