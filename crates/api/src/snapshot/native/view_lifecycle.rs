use super::*;

impl<'a> SnapshotView<'a> {
    /// Attach the host's run/session stamp to its current observation. `None`
    /// represents a frame without a snapshot, not an observed empty world.
    pub fn new(snapshot: Option<&'a GameSnapshot>, stamp: EvidenceStamp) -> Self {
        Self {
            snapshot,
            stamp,
            reach: None,
            bank_memory: None,
            world_members: Truth::Unknown,
        }
    }

    /// Attach the bound server profile's world type. The host derives it from
    /// the profile, not from this snapshot, so a view built without it reports
    /// [`Truth::Unknown`].
    pub fn with_world_members(mut self, world_members: Truth) -> Self {
        self.world_members = world_members;
        self
    }

    /// Whether the connected world is a members world, as declared by the
    /// bound server profile. [`Truth::Unknown`] only when no profile fact was
    /// attached (for example a Direct connection). This is the world, not the
    /// account: [`WorldStateView::members`] is the account flag the server
    /// sent at login and can be true on a free-to-play world.
    pub fn world_members(&self) -> Truth {
        self.world_members
    }

    /// The latest applied local-player Teleport watermark observed by this frame.
    pub fn local_player_teleport_watermark(&self) -> Option<Observed<u64>> {
        let snapshot = self.snapshot?;
        Some(Observed {
            value: snapshot.local_player_teleport_watermark,
            stamp: self.stamp,
        })
    }

    /// The latest client all-family invalidation watermark observed by this frame.
    /// A session change also advances it, so check the session fence first.
    pub fn rebuild_invalidation_watermark(&self) -> Option<Observed<u64>> {
        let snapshot = self.snapshot?;
        Some(Observed {
            value: snapshot.gens.invalidations,
            stamp: self.stamp,
        })
    }

    /// Attach the cached host reach planes belonging to this frame.
    pub fn with_reach(mut self, reach: Option<&'a crate::query::ReachQueryView>) -> Self {
        self.reach = reach;
        self
    }

    /// Attach the account's bank memory belonging to this frame.
    pub fn with_bank_memory(mut self, bank_memory: Option<&'a BankMemory>) -> Self {
        self.bank_memory = bank_memory;
        self
    }

    /// The account's last-seen bank, whatever the frame's state: the memory
    /// outlives a login.
    pub fn bank_memory(&self) -> Option<&'a BankMemory> {
        self.bank_memory
    }

    /// The frame's item facts for planning: the pack and worn pages under
    /// the same gates as `inventory()` / `equipment()`, plus the bank memory.
    pub fn stock(&self) -> Stock<'a> {
        let mut stock = self.ingame().map(Stock::pages).unwrap_or_default();
        stock.bank = self.bank_memory;
        stock
    }

    pub fn reach(&self) -> Option<Observed<&'a crate::query::ReachQueryView>> {
        let snapshot = self.snapshot?;
        let reach = self.reach?;
        (snapshot.ingame() && snapshot.scene_state() == 2 && reach.available).then_some(Observed {
            value: reach,
            stamp: self.stamp,
        })
    }
}
