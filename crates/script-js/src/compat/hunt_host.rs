//! The isolate side of [`script::hunt`]: the posted scene as the
//! [`script::hunt::scene::Scene`] lens, and the isolate's selected content
//! and walk-wait table as its [`Surface`] (installed once per isolate
//! thread). The steppers read the scene through this lens and decide in
//! the core; nothing here knows a hunt policy.
//!
//! The lens is zero-copy: the row scans below borrow the isolate's
//! interned pages and hand the core borrowed row views, so a scan
//! allocates nothing and each observation's own copy is its only one.

use crate::scene::observed::{self, EntityRow, ItemRow, Lens, Scene, SceneRow};
use api::game_data::SelectedGameData;
use api::line_of_sight::CollisionQuery;
use script::combat::tables::CombatTables;
use script::hunt::scene::{
    CarryRef, ChatLineRef, DoorCrossingRef, ItemRef, LocRef, NpcRef, Pages, Projectile,
    Scene as HuntScene, Skill, Skills, Surface, Tile, Varp,
};
use script::native::ActionError;
use serde_json::Value;
use std::ops::ControlFlow;
use std::sync::Arc;

impl From<observed::Tile> for Tile {
    fn from(t: observed::Tile) -> Self {
        Self {
            x: t.x,
            z: t.z,
            level: t.level,
        }
    }
}

/// One page set of the isolate scene ([`observed::Lens`]) as the core's
/// [`Pages`]. The row scans below borrow the interned pages and hand the
/// core borrowed row views; every other getter passes the page's value
/// through.
pub(crate) struct ObservedPages<'a>(pub(crate) Lens<'a>);

fn convert_skill(row: Option<observed::Skill>) -> Option<Skill> {
    row.map(|skill| Skill {
        base: skill.base,
        effective: skill.effective,
    })
}

/// The core's borrowed view of one interned item row.
pub(crate) fn item_ref(row: &ItemRow) -> ItemRef<'_> {
    ItemRef {
        id: row.id,
        count: row.count,
        name: row.name.as_deref(),
        slot: row.slot,
        component: row.component_id,
        ops: row.ops.as_ref(),
        noted: row.noted,
    }
}

/// The core's borrowed view of one interned npc row.
fn npc_ref(row: &EntityRow) -> NpcRef<'_> {
    NpcRef {
        index: row.index,
        id: row.id,
        name: row.name_or_empty(),
        x: row.x,
        z: row.z,
        level: row.level,
        nx: row.nx,
        nz: row.nz,
        size: row.size,
        distance: row.distance,
        health: row.health,
        in_combat: row.in_combat,
        actions: row.actions.as_ref(),
        target_kind: row.target_kind,
        target_index: row.target_index,
        animation: row.animation,
    }
}

/// The core's borrowed view of one interned loc or ground row.
fn loc_ref(row: &SceneRow) -> LocRef<'_> {
    LocRef {
        id: row.id,
        name: row.name.as_deref(),
        x: row.x,
        z: row.z,
        level: row.level,
        distance: row.distance,
        actions: row.actions.as_ref(),
        shape: row.shape,
        angle: row.angle,
    }
}

impl Pages for ObservedPages<'_> {
    fn here(&self) -> Option<Tile> {
        self.0.here().map(Tile::from)
    }

    fn ingame(&self) -> Option<bool> {
        self.0.ingame()
    }

    fn hold(&self) -> Option<bool> {
        self.0.hold()
    }

    fn ours(&self) -> Option<bool> {
        self.0.ours()
    }

    fn scene_state(&self) -> Option<i32> {
        self.0.scene_state()
    }

    fn user_move_intent_seq(&self) -> Option<u64> {
        self.0.user_move_intent_seq()
    }

    fn chat_continue(&self) -> Option<bool> {
        self.0.chat_continue()
    }

    fn chat_open(&self) -> Option<bool> {
        self.0.chat_open()
    }

    fn chat_modal_id(&self) -> Option<i32> {
        self.0.chat_modal_id()
    }

    fn main_modal_id(&self) -> Option<i32> {
        self.0.main_modal_id()
    }

    fn animating(&self) -> Option<bool> {
        self.0.animating()
    }

    fn self_target_kind(&self) -> Option<i32> {
        self.0.self_target_kind()
    }

    fn self_target_index(&self) -> Option<i32> {
        self.0.self_target_index()
    }

    fn self_slot(&self) -> Option<i32> {
        self.0.self_slot()
    }

    fn inv_size(&self) -> Option<i32> {
        self.0.inv_size()
    }

    fn bank_open(&self) -> Option<bool> {
        self.0.bank_open()
    }

    fn bank_loaded(&self) -> Option<bool> {
        self.0.bank_loaded()
    }

    fn bank_generation(&self) -> Option<u64> {
        self.0.bank_generation()
    }

    fn bank_op_result_seq(&self) -> Option<u64> {
        self.0.bank_op_result_seq()
    }

    fn bank_op_result(&self) -> Option<bool> {
        self.0.bank_op_result()
    }

    fn withdraw_x_result_seq(&self) -> Option<u64> {
        self.0.withdraw_x_result_seq()
    }

    fn withdraw_x_result(&self) -> Option<bool> {
        self.0.withdraw_x_result()
    }

    fn stats(&self) -> Option<Skills> {
        self.0.stats().map(|stats| Skills {
            hitpoints: convert_skill(stats.hitpoints),
            prayer: convert_skill(stats.prayer),
            magic: convert_skill(stats.magic),
        })
    }

    fn collision(&self) -> Option<CollisionQuery> {
        self.0.collision().cloned()
    }

    fn door_crossing(&self) -> Option<DoorCrossingRef<'_>> {
        self.0.door_crossing().map(|row| DoorCrossingRef {
            request_id: row.request_id,
            tile: Tile::from(row.tile),
            name: &row.name,
            open_sent: row.open_sent,
            opened: row.opened,
            stepped: row.stepped,
            crossed: row.crossed,
        })
    }

    fn has_npcs(&self) -> bool {
        self.0.npcs().is_some()
    }

    fn has_projectiles(&self) -> bool {
        self.0.projectiles().is_some()
    }

    fn has_varps(&self) -> bool {
        self.0.varps().is_some()
    }

    fn has_inv(&self) -> bool {
        self.0.inv().is_some()
    }

    fn has_walk_missing_carry(&self) -> bool {
        self.0.walk_missing_carry().is_some()
    }

    fn for_each_npc(&self, f: &mut dyn FnMut(NpcRef<'_>) -> ControlFlow<()>) {
        let Some(rows) = self.0.npcs() else {
            return;
        };
        for row in rows {
            if f(npc_ref(row)).is_break() {
                break;
            }
        }
    }

    fn for_each_loc(&self, f: &mut dyn FnMut(LocRef<'_>) -> ControlFlow<()>) {
        let Some(rows) = self.0.locs() else {
            return;
        };
        for row in rows {
            if f(loc_ref(row)).is_break() {
                break;
            }
        }
    }

    fn for_each_ground(&self, f: &mut dyn FnMut(LocRef<'_>) -> ControlFlow<()>) {
        let Some(rows) = self.0.ground() else {
            return;
        };
        for row in rows {
            if f(loc_ref(row)).is_break() {
                break;
            }
        }
    }

    fn for_each_inv(&self, f: &mut dyn FnMut(ItemRef<'_>) -> ControlFlow<()>) {
        let Some(rows) = self.0.inv() else {
            return;
        };
        for row in rows {
            if f(item_ref(row)).is_break() {
                break;
            }
        }
    }

    fn for_each_equipment(&self, f: &mut dyn FnMut(ItemRef<'_>) -> ControlFlow<()>) {
        let Some(rows) = self.0.equipment() else {
            return;
        };
        for row in rows {
            if f(item_ref(row)).is_break() {
                break;
            }
        }
    }

    fn for_each_bank(&self, f: &mut dyn FnMut(ItemRef<'_>) -> ControlFlow<()>) {
        let Some(rows) = self.0.bank() else {
            return;
        };
        for row in rows {
            if f(item_ref(row)).is_break() {
                break;
            }
        }
    }

    fn for_each_bank_side(&self, f: &mut dyn FnMut(ItemRef<'_>) -> ControlFlow<()>) {
        let Some(rows) = self.0.bank_side() else {
            return;
        };
        for row in rows {
            if f(item_ref(row)).is_break() {
                break;
            }
        }
    }

    fn for_each_chat_line(&self, f: &mut dyn FnMut(ChatLineRef<'_>) -> ControlFlow<()>) {
        let Some(lines) = self.0.chat_lines() else {
            return;
        };
        for line in lines {
            let view = ChatLineRef {
                seq: line.seq,
                text: line.text.as_ref(),
            };
            if f(view).is_break() {
                break;
            }
        }
    }

    fn for_each_chat_option(&self, f: &mut dyn FnMut(&str) -> ControlFlow<()>) {
        let Some(options) = self.0.chat_options() else {
            return;
        };
        for option in options {
            if f(option.as_str()).is_break() {
                break;
            }
        }
    }

    fn for_each_varp(&self, f: &mut dyn FnMut(Varp) -> ControlFlow<()>) {
        let Some(rows) = self.0.varps() else {
            return;
        };
        for row in rows {
            if f(Varp {
                index: row.index,
                value: row.value,
            })
            .is_break()
            {
                break;
            }
        }
    }

    fn for_each_projectile(&self, f: &mut dyn FnMut(Projectile) -> ControlFlow<()>) {
        let Some(rows) = self.0.projectiles() else {
            return;
        };
        for row in rows {
            if f(Projectile {
                spotanim: row.spotanim,
                target_player_index: row.target_player_index,
            })
            .is_break()
            {
                break;
            }
        }
    }

    fn for_each_walk_missing_carry(&self, f: &mut dyn FnMut(CarryRef) -> ControlFlow<()>) {
        let Some(rows) = self.0.walk_missing_carry() else {
            return;
        };
        for row in rows {
            if f(CarryRef {
                id: row.id,
                count: row.count,
            })
            .is_break()
            {
                break;
            }
        }
    }
}

/// The whole isolate scene as the core's [`HuntScene`]: its epochs and its
/// three page sets, built once per read.
pub struct HuntSceneLens<'a> {
    pub(crate) scene: &'a Scene,
    pub(crate) latest: ObservedPages<'a>,
    pub(crate) login: ObservedPages<'a>,
    logout: ObservedPages<'a>,
}

impl<'a> HuntSceneLens<'a> {
    pub(crate) fn new(scene: &'a Scene) -> Self {
        Self {
            scene,
            latest: ObservedPages(scene.latest()),
            login: ObservedPages(scene.since_login()),
            logout: ObservedPages(scene.since_logout()),
        }
    }
}

impl HuntScene for HuntSceneLens<'_> {
    fn epoch(&self) -> u64 {
        self.scene.epoch()
    }

    fn tick(&self) -> Option<u64> {
        self.scene.tick()
    }

    fn session_tick(&self) -> Option<u64> {
        self.scene.session_tick()
    }

    fn latest(&self) -> &dyn Pages {
        &self.latest
    }

    fn since_login(&self) -> &dyn Pages {
        &self.login
    }

    fn since_logout(&self) -> &dyn Pages {
        &self.logout
    }
}

/// The isolate's hunt services: the posted scene, the selected content and
/// its combat index, and the walk-wait table. A stateless front over the
/// thread's own stores, so one `'static` value serves every isolate thread.
struct HuntSurface;

impl Surface for HuntSurface {
    fn scene(&self, read: &mut dyn FnMut(&dyn HuntScene)) {
        observed::with(|scene| read(&HuntSceneLens::new(scene)));
    }

    fn selected_data(&self) -> Option<Arc<SelectedGameData>> {
        crate::scene::selected_data::selected_data()
    }

    fn combat_tables(&self) -> Result<Arc<CombatTables>, ActionError> {
        crate::scene::selected_data::combat_tables()
    }

    fn random_event_casket_id(&self) -> Option<i32> {
        crate::scene::selected_data::random_event_casket_id()
    }

    fn walk_wait(&self, input: &Value) -> Value {
        crate::scene::walk_wait::dispatch(input)
    }

    fn walk_wait_update_baseline(&self, token: u64, baseline: u64) {
        crate::scene::walk_wait::update_baseline(token, baseline);
    }
}

static HUNT_SURFACE: HuntSurface = HuntSurface;

/// Install this isolate thread's hunt [`Surface`]; called once, before any
/// script hook can run.
pub(crate) fn install() {
    script::hunt::install_surface(&HUNT_SURFACE);
}
