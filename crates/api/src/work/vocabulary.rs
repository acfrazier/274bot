use super::*;

/// Physical track owner of a work family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Track {
    /// Bot runtime / WorkAdmission / native context.
    T1,
    /// Script / Gatherer / combat / walk.
    T2,
    /// Frontend-core.
    T3,
    /// Panel.
    T4,
    /// Nav / host-play producers.
    T5,
}

impl Track {
    /// Stable label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::T1 => "T1",
            Self::T2 => "T2",
            Self::T3 => "T3",
            Self::T4 => "T4",
            Self::T5 => "T5",
        }
    }
}

/// Registered work family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorkFamily {
    /// Route search, bound by `nav_planner::contract::RouteService`.
    Route,
    /// Inspection search.
    Inspection,
    /// Bank-pick search, including `script_bank.rs`.
    BankPick,
    /// Map bake and publish; files stay outside SQL. Characterizes `MapStage` / `MapJobStatus`.
    MapBake,
    /// Walk-map decode, requested by the core and run in the panel.
    WalkMapDecode,
    /// Native card preparation; a [`crate::selected::FamilyPreparation`] cannot be retained across a yield.
    CardPreparation,
    /// Catalogue preparation, sharing card and profile's preparation unit.
    CataloguePreparation,
    /// Profile preparation, sharing card and catalogue's preparation unit.
    ProfilePreparation,
}

/// Where an admitted family executes its cooperative steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkExecution {
    /// The existing background worker drives the job.
    BackgroundWorker,
    /// One new thread drives only this request and exits at its terminal.
    RequestThread,
}

/// Whether declared custody consumes the shared background byte allowance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkByteAdmission {
    /// Account custody and enforce the shared background byte allowance.
    Bounded,
    /// Account custody without a global byte cap. Family-local bounds remain.
    Declared,
}

/// The registered family's execution and byte-admission policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkFamilyPolicy {
    execution: WorkExecution,
    bytes: WorkByteAdmission,
}

impl WorkFamilyPolicy {
    /// Where the family's admitted jobs execute.
    pub const fn execution(self) -> WorkExecution {
        self.execution
    }

    /// Whether the shared background byte allowance applies.
    pub const fn bytes(self) -> WorkByteAdmission {
        self.bytes
    }
}

/// A request's original thread name and optional explicit stack size.
///
/// A missing stack size preserves `std::thread::Builder`'s default.
/// The service copies the name once when it creates the request thread.
#[derive(Debug, Clone, Copy)]
pub struct RequestThread<'a> {
    name: &'a str,
    stack_bytes: Option<NonZeroUsize>,
}

impl<'a> RequestThread<'a> {
    /// Preserve the request producer's thread name and default stack size.
    pub const fn new(name: &'a str) -> Self {
        Self {
            name,
            stack_bytes: None,
        }
    }

    /// Preserve an explicit stack size used by the request producer.
    pub const fn with_stack_bytes(mut self, stack_bytes: NonZeroUsize) -> Self {
        self.stack_bytes = Some(stack_bytes);
        self
    }

    /// The name passed to `std::thread::Builder`.
    pub const fn name(self) -> &'a str {
        self.name
    }

    /// An explicit stack size, or the platform default.
    pub const fn stack_bytes(self) -> Option<NonZeroUsize> {
        self.stack_bytes
    }
}

impl WorkFamily {
    /// Every registered family.
    pub const ALL: [WorkFamily; 8] = [
        WorkFamily::Route,
        WorkFamily::Inspection,
        WorkFamily::BankPick,
        WorkFamily::MapBake,
        WorkFamily::WalkMapDecode,
        WorkFamily::CardPreparation,
        WorkFamily::CataloguePreparation,
        WorkFamily::ProfilePreparation,
    ];

    /// Execution and byte admission for the registered family. Route, inspection,
    /// bank-pick and map-bake run on the request thread; the rest on a background
    /// worker.
    pub const fn policy(self) -> WorkFamilyPolicy {
        match self {
            Self::Route | Self::Inspection | Self::BankPick => WorkFamilyPolicy {
                execution: WorkExecution::RequestThread,
                bytes: WorkByteAdmission::Declared,
            },
            Self::MapBake => WorkFamilyPolicy {
                execution: WorkExecution::RequestThread,
                bytes: WorkByteAdmission::Bounded,
            },
            Self::WalkMapDecode
            | Self::CardPreparation
            | Self::CataloguePreparation
            | Self::ProfilePreparation => WorkFamilyPolicy {
                execution: WorkExecution::BackgroundWorker,
                bytes: WorkByteAdmission::Bounded,
            },
        }
    }

    /// Track that produces this family's job.
    pub const fn producer(self) -> Track {
        match self {
            Self::Route | Self::Inspection | Self::BankPick | Self::MapBake => Track::T5,
            Self::WalkMapDecode => Track::T4,
            Self::CardPreparation | Self::CataloguePreparation | Self::ProfilePreparation => {
                Track::T1
            }
        }
    }

    /// Tracks that consume the family's result.
    pub const fn consumers(self) -> &'static [Track] {
        match self {
            Self::Route | Self::Inspection | Self::BankPick => &[Track::T1, Track::T2],
            Self::MapBake | Self::WalkMapDecode => &[Track::T3],
            Self::CardPreparation | Self::CataloguePreparation | Self::ProfilePreparation => {
                &[Track::T3]
            }
        }
    }

    /// Smallest interruptible unit declared for this family.
    pub const fn interruptible_unit(self) -> &'static str {
        match self {
            Self::Route | Self::Inspection | Self::BankPick => {
                "one declared search slice (bounded expansions)"
            }
            Self::MapBake => "one planned bake unit (MapProgress.stage)",
            Self::WalkMapDecode => "one decode_checked job (not PNG-length alone)",
            Self::CardPreparation | Self::CataloguePreparation | Self::ProfilePreparation => {
                "one preparation phase"
            }
        }
    }

    /// Progress phases, in order.
    pub const fn phases(self) -> &'static [&'static str] {
        match self {
            Self::Route => &["Search", "Commit"],
            Self::Inspection => &["Queue", "Search", "Publish"],
            Self::BankPick => &["Queue", "Search", "Post"],
            Self::MapBake => &[
                "ReadingCache",
                "DerivingPois",
                "BakingPlane",
                "BuildingZoomLevels",
                "Publishing",
            ],
            Self::WalkMapDecode => &["Receive", "Decode", "Publish"],
            Self::CardPreparation | Self::CataloguePreparation | Self::ProfilePreparation => {
                &["Load", "Prepare", "Seal"]
            }
        }
    }

    /// Typed result name. NoPath stays a route result, not an error.
    pub const fn result_name(self) -> &'static str {
        match self {
            Self::Route => "RouteFamilyResult (Path | NoPath)",
            Self::Inspection => "InspectPublished (ok/reason/hops)",
            Self::BankPick => "BankSelectionInput (index/kind)",
            Self::MapBake => "MapBakeResult (Ready | Paused)",
            Self::WalkMapDecode => "WalkMapDecodeResult (Decoded)",
            Self::CardPreparation | Self::CataloguePreparation | Self::ProfilePreparation => {
                "prepared card/catalogue/profile handle"
            }
        }
    }

    /// Typed error name.
    pub const fn error_name(self) -> &'static str {
        match self {
            Self::Route => "RouteFamilyError (BudgetExhausted | NotSettled)",
            Self::Inspection => "inspect failure reason",
            Self::BankPick => "pick failure / unreachable fallback",
            Self::MapBake => "MapBakeError (Failed)",
            Self::WalkMapDecode => "WalkMapDecodeError (Limit | Decode)",
            Self::CardPreparation | Self::CataloguePreparation | Self::ProfilePreparation => {
                "preparation failure"
            }
        }
    }

    /// Cancellation mapping. Every [`WorkAdmission`] reason settles as
    /// [`Settlement::Cancelled`]; map-bake consumers observe it as the
    /// resumable `MapJobStatus::Paused`. See [`MapBakeStatus::cancellation_observed_as`].
    pub const fn cancellation_mapping(self) -> &'static str {
        match self {
            Self::MapBake => {
                "Operator/Superseded/ScopeInvalidated/Shutdown → Settlement::Cancelled(reason); \
                 observed by today's consumers as the resumable MapJobStatus::Paused with the \
                 checkpoint receipt retained (finish_job, map_cache.rs:2045-2053; retried at \
                 map_bind.rs:82). MapJobStatus::Cancelled is never produced today. The \
                 T5.W(map-bake) adapter translates."
            }
            _ => "Operator/Superseded/ScopeInvalidated/Shutdown → Settlement::Cancelled",
        }
    }

    /// How a charge is calculated from the family's input.
    pub const fn charge_rule(self) -> &'static str {
        match self {
            Self::Route => {
                "request envelope bytes; the plan lease is charged in its T5 owner ledger \
                 from publication (§26 §2.2: caller-held result leases obey their own bounded \
                 owner ledger); scratch/handles 0 until G2b"
            }
            Self::MapBake => {
                "input identity + retained checkpoint receipt bytes + result map handle"
            }
            Self::WalkMapDecode => {
                "PNG input bytes (capped) + 2 MiB decode scratch + decoded RGBA result bytes; \
                 0 handles after yield"
            }
            Self::BankPick | Self::Inspection => {
                "request + world-lease (not copied) + result snapshot bytes"
            }
            Self::CardPreparation | Self::CataloguePreparation | Self::ProfilePreparation => {
                "source bytes + scratch; FamilyPreparation is not charged because it cannot be retained"
            }
        }
    }

    /// How the input revision is taken from the family's input.
    pub const fn revision_rule(self) -> &'static str {
        "producer-assigned InputRevision on the request; a newer revision stale-ages an older result"
    }
}

/// A family's progress phase: a stable index for [`WorkProgress::phase`].
pub trait WorkPhase: Copy + Eq + fmt::Debug {
    /// Stable progress index.
    fn index(self) -> u16;
}

/// Per-family typed contract. Only route implements it; other families record
/// phases and units on [`WorkFamily`].
///
/// Submission derives the family, charge and revision from this spec
/// ([`WorkAdmission::try_submit`]); the caller cannot substitute its own.
pub trait WorkFamilySpec: 'static {
    /// Registered family.
    const FAMILY: WorkFamily;
    /// Family input.
    type Input;
    /// Family result (domain outcomes such as NoPath live here).
    type Output: Send + 'static;
    /// Family error.
    type Error: Send + 'static + fmt::Debug + std::error::Error;
    /// Progress phase.
    type Phase: WorkPhase;
    /// Input revision stamped on this request.
    fn revision(input: &Self::Input) -> InputRevision;
    /// Charge calculated from the input. Input size alone is not the charge.
    fn charge(input: &Self::Input) -> WorkCharge;
    /// Map a WorkAdmission cancellation onto the family's cancellation.
    fn map_cancellation(reason: Cancellation) -> Cancellation;
}
