//! Own test binary (it installs a counting global allocator): polling a compiled
//! spell's readiness every tick allocates nothing, whether the cast is ready,
//! still waiting on an unobserved fact, or held back by a members staff on a
//! world of unknown type. A step polls this each tick until it sends.
//!
//! The spell is built by hand (no game data), so the test runs on hosted CI too.

use api::game_data::{CastSpell, SpellRune};
use api::quest_progress::EvidenceStamp;
use api::selected::{RunKey, Truth};
use api::snapshot::{
    GameSnapshot, ItemActionFamily, ItemContainer, ItemView, SideTabView, SnapshotView, StatView,
    WidgetKind, WidgetRoot, WidgetView,
};
use script::cast::{CastSource, Readiness, StaffRow};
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

const MAGIC_ROOT: i32 = 1151;
const COMPONENT: i32 = 1164;
const AIR: i32 = 556;
const FIRE: i32 = 554;
const LAW: i32 = 563;
const AIR_BATTLESTAFF: i32 = 1397;

fn rune(alias: &str, id: i32, name: &str, count: i32) -> SpellRune {
    SpellRune {
        alias: alias.into(),
        id,
        name: name.into(),
        count,
    }
}

fn item(id: i32, slot: i32, count: i32, container: ItemContainer) -> ItemView {
    ItemView {
        def: api::obj_names::ItemDefView {
            id,
            name: Some(format!("item {id}")),
            stackable: false,
            members: false,
            base_value: 1,
            noted: false,
            certificate_link: -1,
            certificate_template: -1,
        },
        container,
        action_family: ItemActionFamily::Held,
        slot,
        count,
        actions: Vec::new(),
        component_id: 3214,
    }
}

fn widget(component_id: i32, parent_id: i32) -> WidgetView {
    WidgetView {
        kind: WidgetKind::Widget,
        component_id,
        layer_id: parent_id,
        parent_id,
        root_component_id: MAGIC_ROOT,
        root: WidgetRoot::Main,
        type_: 5,
        button_type: 1,
        client_code: -1,
        x: 0,
        y: 0,
        width: 1,
        height: 1,
        scroll_height: 0,
        scroll_position: 0,
        hidden: false,
        text: None,
        alternate_text: None,
        button_text: None,
        target_verb: None,
        target_base: None,
        target_mask: 0,
        model_type: 0,
        model_id: -1,
        alternate_model_type: 0,
        alternate_model_id: -1,
        scripts: None,
        script_comparators: None,
        script_operands: None,
        varp_bindings: Vec::new(),
        colour: 0,
        actions: Vec::new(),
        inventory_ready: false,
        items: Vec::new(),
    }
}

/// A logged-in account with a full pack of 28 rows and the magic tab shown.
fn account(magic: i32, weapon: Option<i32>, spell_shown: bool) -> GameSnapshot {
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_stats(vec![StatView {
        index: 6,
        name: "Magic".into(),
        effective: magic,
        base: magic,
        xp: 0,
        used: true,
    }]);
    let mut pack = vec![
        item(FIRE, 0, 1, ItemContainer::Inventory),
        item(AIR, 1, 3, ItemContainer::Inventory),
        item(LAW, 2, 1, ItemContainer::Inventory),
    ];
    pack.extend((3..28).map(|slot| item(1000 + slot, slot, 1, ItemContainer::Inventory)));
    snapshot.seed_inventory(pack, 28);
    snapshot.seed_equipment(
        weapon
            .map(|id| item(id, 3, 1, ItemContainer::Equipment))
            .into_iter()
            .collect(),
    );
    snapshot.seed_side_tabs(
        vec![SideTabView {
            index: 6,
            root_component_id: MAGIC_ROOT,
            available: true,
            active: false,
            visible: false,
            widgets: if spell_shown {
                vec![widget(MAGIC_ROOT, -1), widget(COMPONENT, MAGIC_ROOT)]
            } else {
                Vec::new()
            },
        }],
        0,
    );
    snapshot
}

fn view(snapshot: &GameSnapshot, world: Truth) -> SnapshotView<'_> {
    SnapshotView::new(
        Some(snapshot),
        EvidenceStamp {
            run: RunKey {
                slot: 1,
                run: 1,
                session: 1,
            },
            tick: 1,
            sequence: 1,
        },
    )
    .with_world_members(world)
}

fn varrock(runes: &[SpellRune]) -> CastSpell<'_> {
    CastSpell {
        name: "Varrock",
        source_row: "magic_spell_teleport_varrock",
        component_id: COMPONENT,
        level: 25,
        members: false,
        runes,
        aims: &[],
        worn: None,
    }
}

fn polls(source: &CastSource, snapshot: &GameSnapshot, world: Truth) -> (usize, Readiness) {
    let view = view(snapshot, world);
    let mut last = source.readiness_in(view);
    let before = events();
    for _ in 0..1000 {
        last = source.readiness_in(view);
    }
    (events() - before, last)
}

#[test]
fn a_ready_cast_allocates_nothing_per_poll() {
    let runes = [
        rune("firerune", FIRE, "Fire rune", 1),
        rune("airrune", AIR, "Air rune", 3),
        rune("lawrune", LAW, "Law rune", 1),
    ];
    let spell = varrock(&runes);
    let source = CastSource::with_staves(&spell, Vec::new());
    let snapshot = account(60, None, true);
    let (allocations, last) = polls(&source, &snapshot, Truth::Unknown);
    assert!(matches!(last, Readiness::Ready), "{last:?}");
    assert_eq!(allocations, 0, "1000 ready polls");
}

#[test]
fn a_waiting_cast_allocates_nothing_per_poll() {
    let runes = [rune("firerune", FIRE, "Fire rune", 1)];
    let spell = varrock(&runes);
    let source = CastSource::with_staves(&spell, Vec::new());
    // The magic tab does not show the spell yet.
    let snapshot = account(60, None, false);
    let (allocations, last) = polls(&source, &snapshot, Truth::Unknown);
    assert!(matches!(last, Readiness::Unobserved), "{last:?}");
    assert_eq!(allocations, 0, "1000 waiting polls");
}

#[test]
fn a_staff_check_allocates_nothing_per_poll() {
    // A members staff supplies the air runes on a members world only: the poll
    // consults the staff table and the right hand every tick.
    let runes = [rune("airrune", AIR, "Air rune", 30)];
    let spell = varrock(&runes);
    let source = CastSource::with_staves(
        &spell,
        vec![StaffRow {
            staff: AIR_BATTLESTAFF,
            rune: AIR,
            members: true,
        }],
    );
    let snapshot = account(60, Some(AIR_BATTLESTAFF), true);
    let (allocations, last) = polls(&source, &snapshot, Truth::True);
    assert!(matches!(last, Readiness::Ready), "{last:?}");
    assert_eq!(allocations, 0, "1000 members-world staff polls");
}
