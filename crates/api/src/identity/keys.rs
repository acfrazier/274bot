use super::*;

/// Opaque identity of one process start (§26 §3.1 `condition_id`).
///
/// Not a pid, user name, wall-clock reading or reusable service index: it is
/// exactly the start nonce composition supplies at process start, under the
/// accepted non-reuse policy (see
/// [`from_start_nonce`](Self::from_start_nonce)). This type adds no
/// heuristic of its own. Compare only for equality.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProcessIncarnation(NonZeroU64);

impl ProcessIncarnation {
    /// The incarnation named by `nonce`, the value composition drew once
    /// for this process start.
    ///
    /// Accepted policy (orchestrator, 2026-10-12, ADR 0007 note): the T1
    /// composition owner draws the nonce once at process start as a nonzero
    /// 64-bit value from the OS CSPRNG. Non-reuse across starts is
    /// probabilistic (about 2^-64 per pair of starts), not guaranteed, and
    /// that is acceptable because an incarnation is never persisted and
    /// never used as a durable key: durable receipts key by domain identity
    /// (§21 §4.4); the incarnation only fences process-scoped values inside
    /// one run. No persisted counter is kept. The OS CSPRNG is the only
    /// accepted source, so a draw that fails has no fallback (no clock, pid
    /// or counter stands in) and fails the process start, and a zero draw is
    /// drawn again ([`NonZeroU64`] names no zero nonce).
    ///
    /// This constructor is the identity mapping and nothing else: every
    /// nonzero nonce names its own incarnation, two calls with the same
    /// nonce name the same one, and it reads no clock, pid or counter. Tests
    /// pass distinct nonces for the distinct incarnations they need.
    pub const fn from_start_nonce(nonce: NonZeroU64) -> Self {
        Self(nonce)
    }

    /// The start nonce this incarnation was named by.
    pub const fn start_nonce(self) -> NonZeroU64 {
        self.0
    }
}

/// One slot worker lifetime: the process-unique incarnation Play assigns when
/// it spawns the worker. A respawned profile gets a new key even when its
/// visible name is reused. Never persisted and never a display name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SlotKey(NonZeroU64);

impl SlotKey {
    /// The key for a raw incarnation; `0` is today's "unbound" sentinel and
    /// names no slot.
    pub const fn from_incarnation(incarnation: u64) -> Option<Self> {
        match NonZeroU64::new(incarnation) {
            Some(incarnation) => Some(Self(incarnation)),
            None => None,
        }
    }

    /// The raw incarnation.
    pub const fn incarnation(self) -> NonZeroU64 {
        self.0
    }
}

/// Process-wide minter of [`SlotKey`]s: starts at 1, never reuses, refuses
/// at exhaustion.
#[derive(Debug)]
pub struct SlotKeyMinter {
    last: AtomicU64,
}

impl SlotKeyMinter {
    /// A minter whose first key is incarnation 1.
    pub const fn new() -> Self {
        Self::starting_at(NonZeroU64::MIN)
    }

    /// A minter whose first key is `first`.
    pub const fn starting_at(first: NonZeroU64) -> Self {
        Self {
            last: AtomicU64::new(first.get() - 1),
        }
    }

    /// Mint the next key, or refuse once the space is exhausted.
    pub fn mint(&self) -> Result<SlotKey, IdentityError> {
        mint_atomic(IdentityKind::Slot, &self.last).map(SlotKey)
    }
}

impl Default for SlotKeyMinter {
    fn default() -> Self {
        Self::new()
    }
}

/// One game session of one slot: the slot plus the session epoch, which
/// advances at every session boundary (clean logout, drop, relog, Stop).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionKey {
    slot: SlotKey,
    epoch: u64,
}

impl SessionKey {
    /// The first session epoch of a slot (epoch 0, before any boundary).
    pub const fn first(slot: SlotKey) -> Self {
        Self { slot, epoch: 0 }
    }

    /// A session key from its parts.
    pub const fn new(slot: SlotKey, epoch: u64) -> Self {
        Self { slot, epoch }
    }

    /// The key of the session after the next boundary, or a refusal once the
    /// epoch space is exhausted.
    pub fn next(self) -> Result<Self, IdentityError> {
        Ok(Self {
            slot: self.slot,
            epoch: checked_next(IdentityKind::SessionEpoch, self.epoch)?,
        })
    }

    /// The owning slot.
    pub const fn slot(self) -> SlotKey {
        self.slot
    }

    /// The session epoch within the slot.
    pub const fn epoch(self) -> u64 {
        self.epoch
    }
}

impl RunKey {
    /// The slot this run belongs to, or `None` for an unbound placeholder
    /// (`slot == 0`).
    pub const fn slot_key(self) -> Option<SlotKey> {
        SlotKey::from_incarnation(self.slot)
    }

    /// The session this run is currently stamped with, or `None` for an
    /// unbound placeholder.
    pub const fn session_key(self) -> Option<SessionKey> {
        match self.slot_key() {
            Some(slot) => Some(SessionKey::new(slot, self.session)),
            None => None,
        }
    }

    /// Whether both keys name the same operator run, whatever session each is
    /// stamped with. A relog re-stamps the session and keeps the run.
    pub const fn same_run(self, other: Self) -> bool {
        self.slot == other.slot && self.run == other.run
    }
}

/// The machine or isolate that implements a run right now. A watchdog
/// restart keeps the run and advances the generation; a completion stamped
/// with an older generation is stale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ExecutionId {
    run: RunKey,
    generation: NonZeroU64,
}

impl ExecutionId {
    /// The first execution of a run (generation 1).
    pub const fn first(run: RunKey) -> Self {
        Self {
            run,
            generation: NonZeroU64::MIN,
        }
    }

    /// An execution id from its parts.
    pub const fn new(run: RunKey, generation: NonZeroU64) -> Self {
        Self { run, generation }
    }

    /// The execution that replaces this one, or a refusal once the generation
    /// space is exhausted.
    pub fn next_generation(self) -> Result<Self, IdentityError> {
        Ok(Self {
            run: self.run,
            generation: self
                .generation
                .checked_add(1)
                .ok_or(IdentityError::Exhausted(IdentityKind::ExecutionGeneration))?,
        })
    }

    /// The run this execution implements.
    pub const fn run(self) -> RunKey {
        self.run
    }

    /// The generation within the run.
    pub const fn generation(self) -> NonZeroU64 {
        self.generation
    }
}

/// One request: a seat entry, a native request or a background job (§25
/// R5-1.2; §26 §2.2).
///
/// Namespace (frozen): raw `0` is "none/root" and is represented by
/// `Option::None`; isolate-minted ids are the adapter `Handle` and occupy
/// `1 ..= 2^62 - 1`, unique per run; host-minted ids occupy `2^62 ..` and are
/// unique within the process incarnation. One id names at most one request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RequestId(NonZeroU64);

impl RequestId {
    /// Smallest isolate-minted id.
    pub const ISOLATE_FIRST: u64 = 1;
    /// Largest isolate-minted id.
    pub const ISOLATE_LAST: u64 = (1 << 62) - 1;
    /// Smallest host-minted id.
    pub const HOST_FIRST: u64 = 1 << 62;

    /// An isolate-minted id from the adapter handle, refused outside
    /// `1 ..= 2^62 - 1`.
    pub const fn isolate(handle: u64) -> Result<Self, IdentityError> {
        if handle < Self::ISOLATE_FIRST || handle > Self::ISOLATE_LAST {
            return Err(IdentityError::OutOfNamespace {
                raw: handle,
                namespace: RequestNamespace::Isolate,
            });
        }
        match NonZeroU64::new(handle) {
            Some(handle) => Ok(Self(handle)),
            None => Err(IdentityError::OutOfNamespace {
                raw: handle,
                namespace: RequestNamespace::Isolate,
            }),
        }
    }

    /// Decode a raw wire value: `0` is "none".
    pub const fn from_raw(raw: u64) -> Option<Self> {
        match NonZeroU64::new(raw) {
            Some(raw) => Some(Self(raw)),
            None => None,
        }
    }

    /// The raw value, never `0`.
    pub const fn get(self) -> u64 {
        self.0.get()
    }

    /// Which namespace minted this id.
    pub const fn namespace(self) -> RequestNamespace {
        if self.0.get() >= Self::HOST_FIRST {
            RequestNamespace::Host
        } else {
            RequestNamespace::Isolate
        }
    }
}

/// Minter of host-namespace [`RequestId`]s for one process incarnation:
/// starts at `2^62`, never reuses, never crosses into the isolate range and
/// refuses at exhaustion.
#[derive(Debug)]
pub struct RequestIdMinter {
    last: AtomicU64,
}

impl RequestIdMinter {
    /// A minter whose first id is `2^62`.
    pub const fn new() -> Self {
        Self {
            last: AtomicU64::new(RequestId::HOST_FIRST - 1),
        }
    }

    /// A minter whose first id is `first`; refused below `2^62`.
    pub const fn starting_at(first: u64) -> Result<Self, IdentityError> {
        if first < RequestId::HOST_FIRST {
            return Err(IdentityError::OutOfNamespace {
                raw: first,
                namespace: RequestNamespace::Host,
            });
        }
        Ok(Self {
            last: AtomicU64::new(first - 1),
        })
    }

    /// Mint the next host id, or refuse once the space is exhausted.
    pub fn mint(&self) -> Result<RequestId, IdentityError> {
        mint_atomic(IdentityKind::HostRequest, &self.last).map(RequestId)
    }
}

impl Default for RequestIdMinter {
    fn default() -> Self {
        Self::new()
    }
}
