use super::*;

/// Map bake stages, mirroring `MapStage`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MapBakePhase {
    /// Reading cache archives.
    ReadingCache,
    /// Deriving packed POIs.
    DerivingPois,
    /// Baking one plane.
    BakingPlane,
    /// Building zoom levels.
    BuildingZoomLevels,
    /// Publishing the ready map.
    Publishing,
}

impl MapBakePhase {
    /// Every bake phase, in order.
    pub const ALL: [Self; 5] = [
        Self::ReadingCache,
        Self::DerivingPois,
        Self::BakingPlane,
        Self::BuildingZoomLevels,
        Self::Publishing,
    ];

    /// Stable progress index.
    pub const fn index(self) -> u16 {
        match self {
            Self::ReadingCache => 0,
            Self::DerivingPois => 1,
            Self::BakingPlane => 2,
            Self::BuildingZoomLevels => 3,
            Self::Publishing => 4,
        }
    }
}

impl WorkPhase for MapBakePhase {
    fn index(self) -> u16 {
        Self::index(self)
    }
}

/// Map bake status, mirroring the host `MapJobStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MapBakeStatus {
    /// Accepted, not yet running.
    Queued,
    /// Running with replaceable [`WorkProgress`].
    Running,
    /// Domain success.
    Ready,
    /// Host stopped before done; the checkpoint receipt survives cancellation.
    /// Map demand exposes this as `Paused` for an explicit retry.
    Paused,
    /// Matched by consumers but never constructed by the producer.
    Cancelled,
    /// Domain failure.
    Failed,
}

impl MapBakeStatus {
    /// Every status, in `MapJobStatus` declaration order.
    pub const ALL: [Self; 6] = [
        Self::Queued,
        Self::Running,
        Self::Ready,
        Self::Paused,
        Self::Cancelled,
        Self::Failed,
    ];

    /// Whether the bake has reached a terminal domain status.
    pub const fn is_domain_ending(self) -> bool {
        matches!(
            self,
            Self::Ready | Self::Paused | Self::Cancelled | Self::Failed
        )
    }

    /// Whether the producer constructs this status.
    pub const fn is_produced_today(self) -> bool {
        !matches!(self, Self::Cancelled)
    }

    /// Settles as [`Settlement::Completed`] when the bake finished or paused
    /// itself.
    pub const fn is_family_result(self) -> bool {
        matches!(self, Self::Ready | Self::Paused)
    }

    /// A WorkAdmission [`Settlement::Cancelled`] is observed as `Paused`.
    /// The host retains its checkpoint receipt for an explicit retry.
    pub const fn cancellation_observed_as() -> Self {
        Self::Paused
    }
}

/// Walk-map decode worker commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WalkMapDecodeCommand {
    /// One `decode_checked` job: the interruptible unit.
    Job,
    /// Worker shutdown. Not a unit.
    Stop,
}

impl WalkMapDecodeCommand {
    /// Whether this command is one declared decode unit.
    pub const fn is_interruptible_unit(self) -> bool {
        matches!(self, Self::Job)
    }
}

/// Walk-map decode phases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WalkMapDecodePhase {
    /// `cmd.recv()`.
    Receive,
    /// `decode_checked`.
    Decode,
    /// `done.send`.
    Publish,
}

impl WorkPhase for WalkMapDecodePhase {
    fn index(self) -> u16 {
        match self {
            Self::Receive => 0,
            Self::Decode => 1,
            Self::Publish => 2,
        }
    }
}

/// Inspection progress phases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InspectionPhase {
    /// Queued on the inspect worker.
    Queue,
    /// Shared search.
    Search,
    /// Posted hops/reason.
    Publish,
}

impl WorkPhase for InspectionPhase {
    fn index(self) -> u16 {
        match self {
            Self::Queue => 0,
            Self::Search => 1,
            Self::Publish => 2,
        }
    }
}

/// Bank-pick progress phases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BankPickPhase {
    /// Queued on the pick worker.
    Queue,
    /// Search / radius short-circuit.
    Search,
    /// Posted `BankSelectionInput`.
    Post,
}

impl WorkPhase for BankPickPhase {
    fn index(self) -> u16 {
        match self {
            Self::Queue => 0,
            Self::Search => 1,
            Self::Post => 2,
        }
    }
}

/// Card/catalogue/profile preparation phases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PreparationPhase {
    /// Load source.
    Load,
    /// Run [`crate::selected::FamilyPreparation`] on the worker thread.
    Prepare,
    /// Seal the prepared handle; the capability is dropped.
    Seal,
}

impl WorkPhase for PreparationPhase {
    fn index(self) -> u16 {
        match self {
            Self::Load => 0,
            Self::Prepare => 1,
            Self::Seal => 2,
        }
    }
}

/// Family input revision: a newer revision makes an older result stale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct InputRevision(u64);

impl InputRevision {
    /// First revision.
    pub const FIRST: Self = Self(0);

    /// A revision from its raw value.
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    /// The raw value.
    pub const fn get(self) -> u64 {
        self.0
    }

    /// The next revision, or `None` at `u64::MAX`. This type is a stamp, not
    /// a minter; callers that allocate revisions must refuse exhaustion
    /// without wrapping.
    pub const fn next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(raw) => Some(Self(raw)),
            None => None,
        }
    }
}
