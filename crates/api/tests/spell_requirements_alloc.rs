//! Own test binary (it installs a counting global allocator): the shared
//! spell-requirement core allocates nothing per call, for a met cast, an
//! unmet one (its verdict borrows from the spell) and an undecided one. Every
//! caster polls it each tick.
//!
//! The spell and the staff table are built by hand (no game data), so the test
//! runs on hosted CI too.

use api::game_data::SpellRune;
use api::selected::Truth;
use api::spell_requirements::{
    check, SpellCheck, SpellNeed, SpellObserver, SpellUnmet, StaffSupply, Supply, Unobserved,
    WornNeed,
};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct Counting;

thread_local! {
    /// Allocation and reallocation events on this thread only, so other test threads cannot disturb a count.
    static EVENTS: Cell<usize> = const { Cell::new(0) };
}

fn bump() {
    let _ = EVENTS.try_with(|events| events.set(events.get() + 1));
}

// SAFETY: every method forwards its arguments unchanged to `System`, which upholds the
// `GlobalAlloc` contract; the only extra work is `bump`, which touches a thread-local
// counter and never allocates (`try_with` on a const-initialised `Cell`).
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        bump();
        System.alloc(layout)
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        bump();
        System.alloc_zeroed(layout)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        bump();
        System.realloc(ptr, layout, new_size)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn events() -> usize {
    EVENTS.with(Cell::get)
}

const AIR: i32 = 556;
const FIRE: i32 = 554;
const AIR_BATTLESTAFF: i32 = 1397;
const IBAN_STAFF: i32 = 1409;

struct Staves;

impl StaffSupply for Staves {
    fn supply(&self, staff: i32, rune: i32) -> Supply {
        if staff == AIR_BATTLESTAFF && rune == AIR {
            Supply::MembersOnly
        } else {
            Supply::None
        }
    }
}

struct Caster {
    world: Truth,
    magic: Option<i32>,
    right_hand: Option<i32>,
}

impl SpellObserver for Caster {
    fn magic_level(&self) -> Option<i32> {
        self.magic
    }
    fn members_world(&self) -> Truth {
        self.world
    }
    fn pack_count(&self, id: i32) -> Option<i32> {
        Some(if id == FIRE { 1 } else { 0 })
    }
    fn right_hand(&self) -> Option<Option<i32>> {
        Some(self.right_hand)
    }
    fn worn(&self, id: i32) -> Option<bool> {
        Some(self.right_hand == Some(id))
    }
}

fn rune(id: i32, count: i32) -> SpellRune {
    SpellRune {
        alias: format!("rune{id}"),
        id,
        name: format!("rune {id}"),
        count,
    }
}

fn polls(need: &SpellNeed<'_>, caster: &Caster) -> (usize, SpellCheck<'static>) {
    // Count first, then reduce the borrowing verdict to a comparable tag.
    let before = events();
    let mut met = 0_u32;
    for _ in 0..1000 {
        if check(need, &Staves, caster) == SpellCheck::Met {
            met += 1;
        }
    }
    let allocations = events() - before;
    let verdict = match check(need, &Staves, caster) {
        SpellCheck::Met => SpellCheck::Met,
        SpellCheck::Unobserved(fact) => SpellCheck::Unobserved(fact),
        SpellCheck::Unmet(SpellUnmet::MembersWorld) => SpellCheck::Unmet(SpellUnmet::MembersWorld),
        SpellCheck::Unmet(SpellUnmet::Level { needs, has }) => {
            SpellCheck::Unmet(SpellUnmet::Level { needs, has })
        }
        SpellCheck::Unmet(SpellUnmet::WornItem { .. }) => {
            SpellCheck::Unmet(SpellUnmet::WornItem { message: None })
        }
        SpellCheck::Unmet(SpellUnmet::Runes { held, .. }) => {
            // The borrowing variant is reported by its held count only.
            SpellCheck::Unmet(SpellUnmet::Level {
                needs: -1,
                has: held,
            })
        }
    };
    assert!(met == 0 || met == 1000);
    (allocations, verdict)
}

#[test]
fn the_core_allocates_nothing_for_any_verdict() {
    let runes = [rune(FIRE, 1), rune(AIR, 3)];
    let need = SpellNeed {
        level: 25,
        members: true,
        runes: &runes,
        worn: Some(WornNeed {
            item_id: IBAN_STAFF,
            message: Some("wear it"),
        }),
    };
    let caster = |world, right_hand| Caster {
        world,
        magic: Some(60),
        right_hand,
    };
    // Met: a members world, the runes held or supplied, the staff worn.
    let (allocations, verdict) = polls(
        &SpellNeed {
            worn: None,
            runes: &runes[..1],
            ..need
        },
        &caster(Truth::True, None),
    );
    assert_eq!((allocations, verdict), (0, SpellCheck::Met));
    // Unmet (a missing worn item), undecided (a world of unknown type) and
    // unmet (a free world) verdicts borrow from the spell and copy nothing.
    let (allocations, _) = polls(&need, &caster(Truth::True, None));
    assert_eq!(allocations, 0, "unmet worn item");
    // A world of unknown type still checks every other requirement: all hold
    // here, so only the world type is missing ...
    let (allocations, verdict) = polls(
        &SpellNeed {
            runes: &runes[..1],
            ..need
        },
        &caster(Truth::Unknown, Some(IBAN_STAFF)),
    );
    assert_eq!(allocations, 0, "unknown world");
    assert_eq!(verdict, SpellCheck::Unobserved(Unobserved::Membership));
    // ... and a short rune is proved unmet (`polls` tags it by its held count).
    let (allocations, verdict) = polls(&need, &caster(Truth::Unknown, Some(IBAN_STAFF)));
    assert_eq!(allocations, 0, "unknown world, short rune");
    assert_eq!(
        verdict,
        SpellCheck::Unmet(SpellUnmet::Level { needs: -1, has: 0 })
    );
    let (allocations, _) = polls(&need, &caster(Truth::False, Some(AIR_BATTLESTAFF)));
    assert_eq!(allocations, 0, "free world");
    // A rune short, a members staff that supplies nothing on a free world.
    let air_only = [rune(AIR, 3)];
    let (allocations, _) = polls(
        &SpellNeed {
            members: false,
            worn: None,
            runes: &air_only,
            ..need
        },
        &caster(Truth::False, Some(AIR_BATTLESTAFF)),
    );
    assert_eq!(allocations, 0, "rune short");
}
