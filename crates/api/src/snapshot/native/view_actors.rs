use super::*;

impl<'a> SnapshotView<'a> {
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

    /// Bounded projectile rows: local-target threats first, then targeted
    /// launches from the local tile. An empty list is observed once the scene
    /// is ready; before then it is unavailable.
    pub fn projectiles(&self) -> Option<Observed<&'a [ProjectileView]>> {
        let snapshot = self.scene_ready()?;
        Some(Observed {
            value: snapshot.projectiles(),
            stamp: self.stamp,
        })
    }

    /// The four raw local hitmarks once the scene and player family are ready.
    pub fn hitmarks(&self) -> Option<Observed<HitmarksView>> {
        let snapshot = self.scene_ready()?;
        if !snapshot.players_available {
            return None;
        }
        snapshot.local_player()?;
        Some(Observed {
            value: *snapshot.hitmarks()?,
            stamp: self.stamp,
        })
    }

    /// The local player's [`AttackMarks`] once the scene and player family
    /// are ready and hit data has posted.
    pub fn local_attack_marks(&self) -> Option<Observed<super::AttackMarks>> {
        let snapshot = self.scene_ready()?;
        if !snapshot.players_available {
            return None;
        }
        Some(Observed {
            value: snapshot.local_attack_marks()?,
            stamp: self.stamp,
        })
    }

    /// Nearby NPCs once the scene is built. Disconnect or a rebuild is not
    /// an empty crowd.
    pub fn npcs(&self) -> Option<Observed<&'a [NpcView]>> {
        let snapshot = self.scene_ready()?;
        Some(Observed {
            value: snapshot.npcs(),
            stamp: self.stamp,
        })
    }

    /// Placed locs once the scene is built.
    pub fn locs(&self) -> Option<Observed<&'a [LocView]>> {
        let snapshot = self.scene_ready()?;
        Some(Observed {
            value: snapshot.locs(),
            stamp: self.stamp,
        })
    }

    /// Ground-item stacks once the scene is built.
    pub fn ground_items(&self) -> Option<Observed<&'a [GroundItemView]>> {
        let snapshot = self.scene_ready()?;
        Some(Observed {
            value: snapshot.ground_items(),
            stamp: self.stamp,
        })
    }

    /// Change identity for the posted ground page and its live collision.
    /// These client generations do not advance on an unchanged player-info
    /// edge. Native evidence waits can compare them without copying or hashing
    /// the ground page or the reach flood.
    pub fn ground_collision_generations(&self) -> Option<(u64, u64, u64)> {
        let snapshot = self.scene_ready()?;
        Some((
            snapshot.scene_generation(),
            snapshot.loc_static_generation(),
            snapshot.loc_model_stamp(),
        ))
    }

    /// All 25 skill slots from the last stat rebuild.
    pub fn stats(&self) -> Option<Observed<&'a [StatView]>> {
        let snapshot = self.ingame()?;
        if snapshot.stats().is_empty()
            || snapshot
                .stats()
                .iter()
                .any(|stat| stat.used && stat.base <= 0)
        {
            return None;
        }
        Some(Observed {
            value: snapshot.stats(),
            stamp: self.stamp,
        })
    }

    /// Last rebuilt run energy. `0` is a real posted value once in-game.
    pub fn run_energy(&self) -> Option<Observed<i32>> {
        let snapshot = self.ingame()?;
        Some(Observed {
            value: snapshot.runenergy(),
            stamp: self.stamp,
        })
    }

    /// Local combat flag and current target. Unready without a local player.
    pub fn in_combat(&self) -> Option<Observed<CombatView>> {
        let snapshot = self.ingame()?;
        let player = snapshot.local_player()?;
        Some(Observed {
            value: CombatView {
                in_combat: player.player.actor.in_combat,
                target: player.player.actor.target,
            },
            stamp: self.stamp,
        })
    }

    /// Overlay prayer bits from varps 83–97. Missing rows stay off; disconnect
    /// is unreadiness, not an all-off overlay.
    pub fn prayers_active(&self) -> Option<Observed<[bool; 15]>> {
        let snapshot = self.ingame()?;
        let mut bits = [false; 15];
        for varp in snapshot.varps() {
            let Some(slot) = varp
                .index
                .checked_sub(83)
                .and_then(|delta| usize::try_from(delta).ok())
            else {
                continue;
            };
            if slot < 15 {
                bits[slot] = varp.value == 1;
            }
        }
        Some(Observed {
            value: bits,
            stamp: self.stamp,
        })
    }

    /// Client varp table, one view per definition. Presence of a row is the
    /// live table; callers decide transmission from selected configs.
    pub fn varps(&self) -> Option<Observed<&'a [VarpView]>> {
        let snapshot = self.ingame()?;
        Some(Observed {
            value: snapshot.varps(),
            stamp: self.stamp,
        })
    }
}
