use super::*;

impl<'a> SnapshotView<'a> {
    /// Side-tab rows after their interface family has posted.
    pub fn side_tabs(&self) -> Option<Observed<&'a [SideTabView]>> {
        let snapshot = self.ingame()?;
        snapshot.side_tabs_available.then_some(Observed {
            value: snapshot.side_tabs(),
            stamp: self.stamp,
        })
    }

    /// The selected side-tab index after the side-tab family has posted.
    pub fn active_side_tab(&self) -> Option<Observed<i32>> {
        let snapshot = self.ingame()?;
        snapshot.side_tabs_available.then_some(Observed {
            value: snapshot.active_side_tab(),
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

    /// Worn items. An in-game frame posts the worn table; disconnect is not
    /// an empty worn set.
    pub fn equipment(&self) -> Option<Observed<&'a [ItemView]>> {
        let snapshot = self.ingame()?;
        if !snapshot.equipment_available {
            return None;
        }
        Some(Observed {
            value: snapshot.equipment(),
            stamp: self.stamp,
        })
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

    /// Chat history newer than `since` (the last observed `sequence`).
    /// Newest-first ring order is preserved; no allocation.
    pub fn chat_lines(&self, since: i32) -> Option<Observed<ChatLines<'a>>> {
        let snapshot = self.ingame()?;
        Some(Observed {
            value: ChatLines {
                lines: snapshot.chat_lines(),
                since,
            },
            stamp: self.stamp,
        })
    }

    /// Chat modal root, body texts, BUTTON_OK options, and continue id.
    /// `root == -1` is an observed closed chat, not unreadiness.
    pub fn chat_modal(&self) -> Option<Observed<ChatModalView<'a>>> {
        let snapshot = self.ingame()?;
        Some(Observed {
            value: ChatModalView {
                root: snapshot.modals().chat,
                texts: snapshot.chat_modal_texts(),
                options: snapshot.chat_options(),
                continue_component_id: snapshot.chat_continue_component_id(),
            },
            stamp: self.stamp,
        })
    }

    /// BUTTON_OK choices of the open chat modal.
    pub fn chat_options(&self) -> Option<Observed<&'a [ChatOptionView]>> {
        let snapshot = self.ingame()?;
        Some(Observed {
            value: snapshot.chat_options(),
            stamp: self.stamp,
        })
    }

    /// Continue-button component; `-1` while latched or closed.
    pub fn chat_continue(&self) -> Option<Observed<i32>> {
        let snapshot = self.ingame()?;
        Some(Observed {
            value: snapshot.chat_continue_component_id(),
            stamp: self.stamp,
        })
    }

    /// Main-modal TYPE_TEXT lines. Distinct from [`Self::main_modal`], which
    /// also carries the root id.
    pub fn main_modal_texts(&self) -> Option<Observed<&'a [String]>> {
        let snapshot = self.ingame()?;
        Some(Observed {
            value: snapshot.main_modal_texts(),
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

    pub fn widgets(&self) -> Option<Observed<&'a [super::WidgetView]>> {
        let snapshot = self.snapshot?;
        snapshot.ingame().then(|| Observed {
            value: snapshot.widgets(),
            stamp: self.stamp,
        })
    }

    /// The open puzzle board: the identified piece container under the main
    /// modal, its observed slot count, its session generation and its rows.
    /// `component_id` is `-1` while no board is open. `None` only before the
    /// first in-game frame.
    pub fn puzzle_board(&self) -> Option<Observed<super::PuzzleBoardView<'a>>> {
        let snapshot = self.snapshot?;
        snapshot.ingame().then(|| Observed {
            value: snapshot.puzzle_board(),
            stamp: self.stamp,
        })
    }
}
