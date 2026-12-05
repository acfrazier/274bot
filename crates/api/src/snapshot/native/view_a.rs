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

    /// The local player's server tile in a fully loaded, in-game scene.
    pub fn here(&self) -> Option<Observed<super::WorldTile>> {
        let snapshot = self.snapshot?;
        if !snapshot.ingame() || snapshot.scene_state() != 2 {
            return None;
        }
        Some(Observed {
            value: snapshot.local_player()?.player.network,
            stamp: self.stamp,
        })
    }
    /// Anchor-radius arrival for a plain tile walk, regardless of scene locs.
    pub fn walk_arrived(&self, from: super::WorldTile, to: super::WorldTile, radius: i32) -> bool {
        let Some(snapshot) = self.scene_ready() else {
            return false;
        };
        if from == to {
            return radius >= 0;
        }
        let reach = self.reach();
        let query = crate::query::SceneQuery::new(snapshot.scene(), None);
        if !query.contains(to) && !reach.is_some_and(|observed| observed.value.probeable(to)) {
            return false;
        }
        let unavailable = crate::query::ReachQueryView::unavailable();
        crate::query::is_arrived(from, to, radius, || match reach {
            Some(observed) => observed.value,
            None => &unavailable,
        })
    }

    /// Arrival for a walk whose caller explicitly supplied loc identity.
    /// An observed gone/replaced loc settles under the plain tile predicate.
    pub fn walk_loc_arrived(
        &self,
        from: super::WorldTile,
        to: super::WorldTile,
        radius: i32,
        loc_id: i32,
    ) -> bool {
        self.scene_ready().is_some_and(|snapshot| {
            match crate::query::loc_approach::arrived_at(snapshot, from, to, radius, loc_id) {
                Some(arrived) => arrived,
                None => {
                    crate::query::loc_approach::target_gone(snapshot, to, loc_id)
                        && self.walk_arrived(from, to, radius)
                }
            }
        })
    }

    /// Whether the engine sees the `width` x `length` rectangle at `origin` from
    /// `from` for an approach trigger
    /// ([`crate::query::loc_approach::approach_line_of_sight`]). `None` until the
    /// scene is ready and posts both tiles.
    pub fn approach_sight(
        &self,
        origin: super::WorldTile,
        width: i32,
        length: i32,
        from: super::WorldTile,
    ) -> Option<bool> {
        let snapshot = self.scene_ready()?;
        crate::query::loc_approach::approach_line_of_sight(
            snapshot.scene(),
            origin,
            width,
            length,
            from,
        )
    }

    /// The local player once the scene and player family are ready.
    /// Disconnect, a loading scene, or a pre-player frame is not a posted row.
    pub fn local_player(&self) -> Option<Observed<&'a LocalPlayerView>> {
        let snapshot = self.scene_ready()?;
        if !snapshot.players_available {
            return None;
        }
        Some(Observed {
            value: snapshot.local_player()?,
            stamp: self.stamp,
        })
    }

    /// Remote player rows once the scene and player family are ready.
    /// A posted empty slice means no remote players; pre-player frames remain
    /// unavailable.
    pub fn players(&self) -> Option<Observed<&'a [PlayerView]>> {
        let snapshot = self.scene_ready()?;
        snapshot.players_available.then_some(Observed {
            value: snapshot.players(),
            stamp: self.stamp,
        })
    }

    /// World scalars once a build origin has been observed. The origin is the
    /// readiness marker because the rectangle is meaningless before a build.
    pub fn world(&self) -> Option<Observed<&'a WorldStateView>> {
        let snapshot = self.ingame()?;
        snapshot.base()?;
        Some(Observed {
            value: snapshot.world(),
            stamp: self.stamp,
        })
    }

    /// Inventory capacity after the inventory component has posted a
    /// positive slot count. Empty slots are omitted from `inventory()`.
    pub fn inventory_capacity(&self) -> Option<Observed<u8>> {
        let snapshot = self.ingame()?;
        let capacity = snapshot.inventory_size();
        (capacity > 0).then_some(Observed {
            value: capacity as u8,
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
