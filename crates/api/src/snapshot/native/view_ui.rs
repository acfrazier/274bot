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

    /// The m8aq `inventorySnapshotReady`: the inv tab is transmitting a full
    /// update.
    pub fn inventory_ready(&self) -> bool {
        self.snapshot
            .is_some_and(|snapshot| snapshot.ingame() && snapshot.inventory_ready())
    }

    pub fn journal_widgets(
        &self,
        root: i32,
        title_component: i32,
    ) -> Option<Observed<JournalWidgetView<'a>>> {
        let snapshot = self.snapshot?;
        if !snapshot.ingame() || root < 0 || snapshot.modals().main != root {
            return None;
        }
        let widgets = snapshot.widgets();
        let title = widgets
            .iter()
            .find(|widget| {
                widget.root == super::WidgetRoot::Main
                    && widget.root_component_id == root
                    && widget.component_id == title_component
                    && !widget.hidden
            })?
            .text
            .as_deref()?;
        Some(Observed {
            value: JournalWidgetView {
                title,
                root,
                title_component,
                widgets,
            },
            stamp: self.stamp,
        })
    }

    pub fn main_modal(&self) -> Option<Observed<JournalModalView<'_>>> {
        let snapshot = self.snapshot?;
        snapshot.ingame().then(|| Observed {
            value: JournalModalView {
                root: snapshot.modals().main,
                texts: snapshot.main_modal_texts(),
            },
            stamp: self.stamp,
        })
    }

    pub(super) fn ingame(&self) -> Option<&'a GameSnapshot> {
        let snapshot = self.snapshot?;
        snapshot.ingame().then_some(snapshot)
    }

    pub(super) fn scene_ready(&self) -> Option<&'a GameSnapshot> {
        let snapshot = self.ingame()?;
        (snapshot.scene_state() == 2).then_some(snapshot)
    }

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

    /// The newest chat sequence observed, or `0` when no chat is visible.
    pub fn latest_chat_seq(&self) -> i32 {
        let Some(lines) = self.chat_lines(0) else {
            return 0;
        };
        let mut newest = 0;
        for line in lines.value.iter() {
            newest = newest.max(line.sequence);
        }
        newest
    }

    /// Whether any chat line newer than `since_seq` contains `needle`,
    /// ASCII-case-insensitive; an empty `needle` never matches.
    pub fn chat_contains_since(&self, since_seq: i32, needle: &str) -> bool {
        if needle.is_empty() {
            return false;
        }
        let Some(lines) = self.chat_lines(since_seq) else {
            return false;
        };
        let needle = needle.as_bytes();
        for line in lines.value.iter() {
            if line
                .text
                .as_bytes()
                .windows(needle.len())
                .any(|window| window.eq_ignore_ascii_case(needle))
            {
                return true;
            }
        }
        false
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
