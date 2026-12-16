use super::*;
use api::snapshot::GameSnapshot;
use std::ops::ControlFlow;

struct InvOnlyPages {
    items: Vec<(i32, i32)>,
}

impl Pages for InvOnlyPages {
    fn here(&self) -> Option<Tile> {
        Some(Tile::new(3222, 3218, 0))
    }

    fn hold(&self) -> bool {
        false
    }

    fn inv_size(&self) -> Option<i32> {
        Some(self.items.len() as i32)
    }

    fn self_slot(&self) -> Option<i32> {
        Some(1)
    }

    fn main_modal_id(&self) -> Option<i32> {
        Some(-1)
    }

    fn chat_modal_id(&self) -> Option<i32> {
        Some(-1)
    }

    fn chat_continue(&self) -> Option<bool> {
        Some(false)
    }

    fn count_dialog_open(&self) -> Option<bool> {
        Some(false)
    }

    fn bank_open(&self) -> Option<bool> {
        Some(false)
    }

    fn shop_open(&self) -> Option<bool> {
        Some(false)
    }

    fn hitpoints_zero(&self) -> bool {
        false
    }

    fn nearest_booth(&self) -> Option<BoothRef<'_>> {
        None
    }

    fn puzzle_board(&self) -> Option<BoardPage> {
        None
    }

    fn has_npcs(&self) -> bool {
        false
    }

    fn has_chat_options(&self) -> bool {
        false
    }

    fn for_each_held(&self, f: &mut dyn FnMut(i32, i32) -> ControlFlow<()>) {
        for &(id, count) in &self.items {
            if f(id, count).is_break() {
                break;
            }
        }
    }

    fn for_each_npc<'a>(&'a self, _f: &mut dyn FnMut(NpcRef<'a>) -> ControlFlow<()>) {}
    fn for_each_loc<'a>(&'a self, _f: &mut dyn FnMut(LocRef<'a>) -> ControlFlow<()>) {}
    fn for_each_ground<'a>(&'a self, _f: &mut dyn FnMut(GroundRef<'a>) -> ControlFlow<()>) {}
    fn for_each_inv<'a>(&'a self, _f: &mut dyn FnMut(ItemRef<'a>) -> ControlFlow<()>) {}
    fn for_each_worn<'a>(&'a self, _f: &mut dyn FnMut(ItemRef<'a>) -> ControlFlow<()>) {}
    fn for_each_chat_option<'a>(
        &'a self,
        _f: &mut dyn FnMut(Option<i32>, &'a str) -> ControlFlow<()>,
    ) {
    }
    fn for_each_shop_stock<'a>(&'a self, _f: &mut dyn FnMut(StockRef<'a>) -> ControlFlow<()>) {}
    fn for_each_missing_carry(&self, _f: &mut dyn FnMut(i32, i32) -> ControlFlow<()>) {}
    fn for_each_puzzle_piece(&self, _f: &mut dyn FnMut(i32, i32) -> ControlFlow<()>) {}

    fn observe_chat_death(&self, _latch: &mut crate::native::death::DeathLatch) -> bool {
        false
    }
}

#[test]
fn sherlock_is_registered_in_native_card_registry_without_js() {
    assert!(crate::registry::compiled_cards()
        .iter()
        .any(|card| card.id == crate::registry::CompiledId("Sherlock")));
    assert!(sherlock::CARD.lifecycle.is_none());
}

#[test]
fn owned_clue_sessions_are_isolated_on_the_same_thread() {
    let mut a = ClueSession::new();
    let mut b = ClueSession::new();
    let empty = InvOnlyPages { items: Vec::new() };
    assert!(a.begin_native(None, &empty).is_none());
    a.pause();
    assert!(!b.is_live(1));
    a.resume();
    a.stop();
    b.stop();
}

#[test]
fn identify_held_clue_reads_snapshot_inventory() {
    let mut snap = GameSnapshot::default();
    snap.seed_inv(vec![(999_999, 1)]);
    assert!(identify_held_clue(&snap, None).is_none());
}
