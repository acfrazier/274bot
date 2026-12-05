use super::*;

impl<'a> SnapshotView<'a> {
    /// Plan a bank-booth operation from the local player's server tile.
    /// This uses the same footprint and wall rules as scene queries, without
    /// building a second flood or copying the scene.
    pub fn booth_approach(
        &self,
        loc: &super::LocView,
    ) -> Option<Observed<crate::query::loc_approach::BoothApproach>> {
        let snapshot = self.scene_ready()?;
        let reach = self.reach()?.value;
        let from = snapshot.local_player()?.player.network;
        let options = crate::query::SceneReachOptions {
            max_steps: Some(u32::MAX),
            adjacent_ok: false,
        };
        let value =
            crate::query::loc_approach::booth_approach_by(loc, snapshot.scene(), from, |tile| {
                reach.can_reach(tile, &options)
            })?;
        Some(Observed {
            value,
            stamp: self.stamp,
        })
    }

    pub fn inventory(&self) -> Option<Observed<&'a [ItemView]>> {
        let snapshot = self.snapshot?;
        (snapshot.ingame() && snapshot.inventory_size() > 0).then(|| Observed {
            value: snapshot.inventory(),
            stamp: self.stamp,
        })
    }

    /// Latest received NPC-info generation while the scene is ready.
    ///
    /// Exact NPC operations use this generation with the posted type, tile,
    /// and index. A later NPC-info packet makes that reference stale.
    pub fn npc_info_generation(&self) -> Option<u64> {
        Some(self.scene_ready()?.gens().npc_info)
    }

    /// Latest received packet generation for the inv-tab component while its
    /// item table is available.
    pub fn inventory_packet_generation(&self) -> Option<u64> {
        let snapshot = self.snapshot?;
        (snapshot.ingame() && snapshot.inventory_size() > 0)
            .then(|| snapshot.inventory_packet_generation())
            .flatten()
    }

    /// The latest bank rows while in game, even before the table's loaded flag.
    /// Compatibility readiness accepts a nonempty posted table while the bank
    /// modal is open. Callers that require a complete snapshot use [`Self::bank`].
    pub fn bank_rows(&self) -> Option<Observed<&[ItemView]>> {
        let snapshot = self.ingame()?;
        Some(Observed {
            value: snapshot.bank(),
            stamp: self.stamp,
        })
    }

    pub fn bank(&self) -> Option<Observed<&[ItemView]>> {
        let snapshot = self.snapshot?;
        (snapshot.ingame() && snapshot.bank_loaded()).then(|| Observed {
            value: snapshot.bank(),
            stamp: self.stamp,
        })
    }

    /// Packet generation of the open bank's item table. This is independent
    /// of both the enclosing observation stamp and snapshot readiness.
    pub fn bank_snapshot_generation(&self) -> Option<u64> {
        self.ingame()?.bank_snapshot_generation()
    }

    /// Whether the bank modal is open, with the current session generation.
    /// `bank()` remains the separate readiness gate for its item table.
    pub fn bank_session(&self) -> Option<Observed<BankSessionView>> {
        let snapshot = self.ingame()?;
        Some(Observed {
            value: BankSessionView {
                open: snapshot.bank_component_id() >= 0,
                generation: snapshot.bank_session_generation(),
                side: snapshot.modals().side,
            },
            stamp: self.stamp,
        })
    }

    /// The bank-side backpack once an open bank has raised its side root.
    /// `None` while the side root is down, even if a leftover list is empty;
    /// `Some(&[])` is a posted empty pack. Never inferred from list length.
    pub fn bank_side(&self) -> Option<Observed<&[ItemView]>> {
        let snapshot = self.ingame()?;
        (snapshot.bank_component_id() >= 0 && snapshot.modals().side >= 0).then(|| Observed {
            value: snapshot.bank_side(),
            stamp: self.stamp,
        })
    }

    /// Latest received packet generation for the bank-side component while
    /// its root is raised.
    pub fn bank_side_packet_generation(&self) -> Option<u64> {
        let snapshot = self.ingame()?;
        (snapshot.bank_component_id() >= 0 && snapshot.modals().side >= 0)
            .then(|| snapshot.bank_side_packet_generation())
            .flatten()
    }

    /// Borrow all four current modal roots without allocating. An in-game
    /// observation with every root at `-1` means no local modal is open;
    /// an unavailable or disconnected frame returns `None`.
    pub fn modals(&self) -> Option<Observed<&super::ModalView>> {
        let snapshot = self.ingame()?;
        Some(Observed {
            value: snapshot.modals(),
            stamp: self.stamp,
        })
    }

    /// The m8aq `bankSideSnapshotReady` while the bank and its side root are
    /// open: the side component carries this session's full transmission.
    pub fn bank_side_ready(&self) -> bool {
        self.ingame().is_some_and(|snapshot| {
            snapshot.bank_component_id() >= 0
                && snapshot.modals().side >= 0
                && snapshot.bank_side_ready()
        })
    }

    /// The m8aq `inventorySnapshotReady`: the inv tab is transmitting a full
    /// update.
    pub fn inventory_ready(&self) -> bool {
        self.snapshot
            .is_some_and(|snapshot| snapshot.ingame() && snapshot.inventory_ready())
    }

    /// Current shop modal and its posted stock/player containers.
    pub fn shop(&self) -> Option<Observed<&super::ShopView>> {
        let snapshot = self.ingame()?;
        Some(Observed {
            value: snapshot.shop(),
            stamp: self.stamp,
        })
    }

    /// Current trade roots, counterpart and posted offer/confirmation containers.
    pub fn trade(&self) -> Option<Observed<&'a super::TradeView>> {
        let snapshot = self.ingame()?;
        Some(Observed {
            value: snapshot.trade(),
            stamp: self.stamp,
        })
    }

    /// Products and quantity buttons posted by the chat make menu.
    pub fn make_products(&self) -> Option<Observed<&[super::MakeProductView]>> {
        let snapshot = self.ingame()?;
        Some(Observed {
            value: snapshot.make_products(),
            stamp: self.stamp,
        })
    }

    /// Product rows and item operations posted by a main-modal production menu.
    pub fn main_make(&self) -> Option<Observed<&[ItemView]>> {
        let snapshot = self.ingame()?;
        Some(Observed {
            value: snapshot.main_make(),
            stamp: self.stamp,
        })
    }

    /// Whether the numeric count-entry dialog is currently open.
    pub fn count_dialog_open(&self) -> Option<Observed<bool>> {
        let snapshot = self.ingame()?;
        Some(Observed {
            value: snapshot.count_dialog_open(),
            stamp: self.stamp,
        })
    }

    pub fn quest_statuses(&self) -> Option<Observed<&[QuestStatusView]>> {
        let snapshot = self.snapshot?;
        (snapshot.ingame() && snapshot.quest_statuses_available()).then(|| Observed {
            value: snapshot.quest_statuses(),
            stamp: self.stamp,
        })
    }

    /// True only for a row that was green at a fresh login and stayed green.
    pub fn quest_green_since_fresh_login(&self, index: usize) -> bool {
        self.snapshot
            .is_some_and(|snapshot| snapshot.quest_green_since_fresh_login(index))
    }
}
