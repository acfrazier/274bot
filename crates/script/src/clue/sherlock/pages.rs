//! The clue machine's borrowed view of one observed Sherlock frame.

use super::*;
use crate::reach_rules::Target;
use api::snapshot::{GameSnapshot, SnapshotView};
use std::ops::ControlFlow;
/// The observed frame as the clue machine's [`Pages`]: every row scan below
/// borrows the snapshot's own rows and hands the machine borrowed views, so
/// one pass marshals nothing. A frame without a snapshot posts no pages at
/// all, exactly the page set the wrapper left absent.
pub(super) struct SherlockPages<'a> {
    here: Option<(i32, i32, i32)>,
    hold: bool,
    pub(super) selected: Option<&'a SelectedGameData>,
    snapshot: Option<&'a GameSnapshot>,
    names: Option<&'a api::obj_names::ObjNames>,
    view: SnapshotView<'a>,
}

impl<'a> SherlockPages<'a> {
    /// Lend this tick's observed frame: the borrow below extracts the
    /// frame's own long-lived rows, so the lens never keeps the tick itself
    /// borrowed.
    pub(super) fn new(tick: &NativeTick<'a>) -> Self {
        let frame = tick.frame();
        Self {
            here: frame.here(),
            hold: frame.compiled().hold,
            selected: frame.compiled().selected,
            snapshot: frame.snapshot(),
            names: frame.obj_names(),
            view: tick.cx.snapshot(),
        }
    }

    /// The frame's own object-name table, when it has one.
    fn name(&self, id: i32) -> Option<&'a str> {
        self.names.and_then(|names| names.name(id))
    }
}

impl Pages for SherlockPages<'_> {
    fn here(&self) -> Option<Tile> {
        self.here.map(|(x, z, level)| Tile { x, z, level })
    }

    fn hold(&self) -> bool {
        self.hold
    }

    fn inv_size(&self) -> Option<i32> {
        Some(self.snapshot?.inventory_size())
    }

    fn self_slot(&self) -> Option<i32> {
        Some(self.snapshot?.self_slot())
    }

    fn main_modal_id(&self) -> Option<i32> {
        Some(self.snapshot?.modals().main)
    }

    fn chat_modal_id(&self) -> Option<i32> {
        Some(self.snapshot?.modals().chat)
    }

    fn chat_continue(&self) -> Option<bool> {
        Some(self.snapshot?.chat_continue_component_id() != -1)
    }

    fn count_dialog_open(&self) -> Option<bool> {
        Some(self.snapshot?.count_dialog_open())
    }

    fn bank_open(&self) -> Option<bool> {
        Some(self.snapshot?.bank_component_id() != -1)
    }

    fn shop_open(&self) -> Option<bool> {
        Some(self.snapshot?.shop().open)
    }

    fn hitpoints_zero(&self) -> bool {
        hitpoints_zero(self.snapshot.map(|snapshot| snapshot.stats()))
    }

    fn nearest_booth(&self) -> Option<BoothRef<'_>> {
        let loc = self.snapshot?.nearest_use_quickly_booth()?;
        let mut booth = BoothRef {
            x: loc.tile.x,
            z: loc.tile.z,
            level: loc.tile.level,
            id: loc.id,
            name: loc.name.as_deref().filter(|name| !name.is_empty()),
            action: loc
                .actions
                .iter()
                .flatten()
                .find(|action| action.eq_ignore_ascii_case("Use-quickly"))
                .map(String::as_str),
            // Native pages always carry the approach projection; the reach
            // flood itself never crosses the lens.
            approach_present: true,
            approach: None,
        };
        if let Some(facts) = Target::loc(loc).stand_facts(self.view) {
            booth.approach = Some(BoothApproach {
                can_operate: facts.ready,
                dest: facts.stand.map(|dest| Tile {
                    x: dest.x,
                    z: dest.z,
                    level: dest.level,
                }),
            });
        }
        Some(booth)
    }

    fn puzzle_board(&self) -> Option<BoardPage> {
        let board = self.snapshot?.puzzle_board();
        Some(BoardPage {
            component_id: board.component_id,
            size: board.size,
            generation: Some(board.generation),
        })
    }

    fn has_npcs(&self) -> bool {
        true
    }

    fn has_chat_options(&self) -> bool {
        self.snapshot.is_some_and(chat_text_present)
    }

    fn for_each_held(&self, f: &mut dyn FnMut(i32, i32) -> ControlFlow<()>) {
        let Some(snapshot) = self.snapshot else {
            return;
        };
        for item in snapshot.inventory() {
            if f(item.def.id, item.count).is_break() {
                break;
            }
        }
    }

    fn for_each_npc<'a>(&'a self, f: &mut dyn FnMut(NpcRef<'a>) -> ControlFlow<()>) {
        let Some(snapshot) = self.snapshot else {
            return;
        };
        for npc in snapshot.npcs() {
            let (target_kind, target_index) = wire_target(npc.target);
            let row = NpcRef {
                index: Some(npc.index as i32),
                id: Some(npc.r#type.map_or(-1, |kind| kind as i32)),
                name: npc.name.as_deref(),
                level: Some(npc.network.level),
                network: network_tile(npc.network.x, npc.network.z, npc.network.level, npc.size),
                actions: Actions::Slots(&npc.actions),
                target_kind: Some(target_kind),
                target_index: Some(target_index),
            };
            if f(row).is_break() {
                break;
            }
        }
    }

    fn for_each_loc<'a>(&'a self, f: &mut dyn FnMut(LocRef<'a>) -> ControlFlow<()>) {
        let Some(snapshot) = self.snapshot else {
            return;
        };
        for loc in snapshot.locs() {
            let row = LocRef {
                id: Some(loc.id),
                tile: Some(Tile {
                    x: loc.tile.x,
                    z: loc.tile.z,
                    level: loc.tile.level,
                }),
                actions: Actions::Slots(&loc.actions),
                can_operate_here: self.loc_operable_here(loc),
            };
            if f(row).is_break() {
                break;
            }
        }
    }

    fn for_each_ground<'a>(&'a self, f: &mut dyn FnMut(GroundRef<'a>) -> ControlFlow<()>) {
        let Some(snapshot) = self.snapshot else {
            return;
        };
        for item in snapshot.ground_items() {
            let row = GroundRef {
                id: Some(item.def.id),
                name: self.name(item.def.id),
                tile: Some(Tile {
                    x: item.tile.x,
                    z: item.tile.z,
                    level: item.tile.level,
                }),
                actions: Actions::Slots(&item.actions),
            };
            if f(row).is_break() {
                break;
            }
        }
    }

    fn for_each_inv<'a>(&'a self, f: &mut dyn FnMut(ItemRef<'a>) -> ControlFlow<()>) {
        let Some(snapshot) = self.snapshot else {
            return;
        };
        for item in snapshot.inventory() {
            let row = ItemRef {
                id: Some(item.def.id),
                name: self.name(item.def.id).or(item.def.name.as_deref()),
                count: Some(item.count),
            };
            if f(row).is_break() {
                break;
            }
        }
    }

    fn for_each_worn<'a>(&'a self, f: &mut dyn FnMut(ItemRef<'a>) -> ControlFlow<()>) {
        let Some(snapshot) = self.snapshot else {
            return;
        };
        for item in snapshot.equipment() {
            let row = ItemRef {
                id: Some(item.def.id),
                name: self
                    .name(item.def.id)
                    .or(item.def.name.as_deref())
                    .filter(|name| !name.is_empty()),
                count: Some(item.count),
            };
            if f(row).is_break() {
                break;
            }
        }
    }

    fn for_each_chat_option<'a>(
        &'a self,
        f: &mut dyn FnMut(Option<i32>, &'a str) -> ControlFlow<()>,
    ) {
        let Some(snapshot) = self.snapshot else {
            return;
        };
        for (index, option) in snapshot.chat_options().iter().enumerate() {
            // The empty rows keep the original 1-based slots so a dropped row
            // does not renumber the ones around it.
            if !option.text.is_empty() && f(Some(index as i32 + 1), &option.text).is_break() {
                break;
            }
        }
    }

    fn for_each_shop_stock<'a>(&'a self, f: &mut dyn FnMut(StockRef<'a>) -> ControlFlow<()>) {
        let Some(snapshot) = self.snapshot else {
            return;
        };
        if !snapshot.shop().open {
            return;
        }
        for item in snapshot.shop().stock.iter() {
            let row = StockRef {
                id: Some(item.def.id),
                name: item.def.name.as_deref().filter(|name| !name.is_empty()),
                slot: Some(item.slot),
                component: Some(item.component_id),
            };
            if f(row).is_break() {
                break;
            }
        }
    }

    fn for_each_missing_carry(&self, _f: &mut dyn FnMut(i32, i32) -> ControlFlow<()>) {}

    fn for_each_puzzle_piece(&self, f: &mut dyn FnMut(i32, i32) -> ControlFlow<()>) {
        let Some(snapshot) = self.snapshot else {
            return;
        };
        let board = snapshot.puzzle_board();
        for item in board.items {
            if f(item.slot, item.def.id).is_break() {
                break;
            }
        }
    }

    fn observe_chat_death(&self, _latch: &mut crate::native::death::DeathLatch) -> bool {
        // Native death authority is the typed `death_observed` argument the
        // card passes to `next_native`; the machine never runs the
        // compatibility chat scan on a native call.
        false
    }
}

impl SherlockPages<'_> {
    /// Native-only approach proof for a clue loc near the player: the reach
    /// capability's operate verdict for a footprint loc
    /// (`Target::footprint_operable`). Keep it off distant rows (outside the
    /// clue arrival radius the page is read at) and omit unknown geometry
    /// rather than posting a guessed false.
    fn loc_operable_here(&self, loc: &api::snapshot::LocView) -> Option<bool> {
        let (x, z, level) = self.here?;
        if loc.tile.level != level
            || (i64::from(loc.tile.x) - i64::from(x))
                .abs()
                .max((i64::from(loc.tile.z) - i64::from(z)).abs())
                > i64::from(ARRIVE_RADIUS)
        {
            return None;
        }
        Target::loc(loc).footprint_operable(self.view)
    }
}

/// Whether any posted chat option carries text.
fn chat_text_present(snapshot: &GameSnapshot) -> bool {
    snapshot
        .chat_options()
        .iter()
        .any(|row| !row.text.is_empty())
}
