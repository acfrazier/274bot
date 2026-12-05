//! The isolate side of [`script::hunt`]: the posted scene as the
//! [`script::hunt::scene::Scene`] lens, and the isolate's selected content
//! and walk-wait table as its [`Surface`] (installed once per isolate
//! thread). The steppers read the scene through this lens and decide in
//! the core; nothing here knows a hunt policy.

use crate::scene::observed::{self, EntityRow, ItemRow, Lens, Scene, SceneRow};
use api::game_data::SelectedGameData;
use api::line_of_sight::CollisionQuery;
use script::combat::tables::CombatTables;
use script::hunt::scene::{
    ChatLine, Item, Loc, Npc, Pages, Projectile, Scene as HuntScene, Skill, Skills, Surface, Tile,
    Varp,
};
use script::native::ActionError;
use serde_json::Value;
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
/// [`Pages`]. Converts the rows the hunt observations read; every other
/// getter passes the page's value through.
struct ObservedPages<'a>(Lens<'a>);

fn convert_item(row: &ItemRow) -> Item {
    Item {
        id: row.id,
        count: row.count,
        name: row.name.as_deref().map(str::to_string),
        slot: row.slot,
        ops: observed::strings(&row.ops),
        noted: row.noted,
    }
}

fn convert_loc(row: &SceneRow) -> Loc {
    Loc {
        id: row.id,
        name: row.name.as_deref().map(str::to_string),
        x: row.x,
        z: row.z,
        level: row.level,
        distance: row.distance,
    }
}

fn convert_npc(row: &EntityRow) -> Npc {
    Npc {
        index: row.index,
        id: row.id,
        name: row.name_or_empty().to_string(),
        x: row.x,
        z: row.z,
        level: row.level,
        nx: row.nx,
        nz: row.nz,
        size: row.size,
        distance: row.distance,
        health: row.health,
        in_combat: row.in_combat,
        actions: observed::strings(&row.actions),
        target_kind: row.target_kind,
        target_index: row.target_index,
    }
}

fn convert_skill(row: Option<observed::Skill>) -> Option<Skill> {
    row.map(|skill| Skill {
        base: skill.base,
        effective: skill.effective,
    })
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

    fn chat_options(&self) -> Option<Vec<String>> {
        self.0.chat_options().cloned()
    }

    fn chat_lines(&self) -> Option<Vec<ChatLine>> {
        self.0.chat_lines().map(|lines| {
            lines
                .iter()
                .map(|line| ChatLine {
                    seq: line.seq,
                    text: line.text.to_string(),
                })
                .collect()
        })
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

    fn npcs(&self) -> Option<Vec<Npc>> {
        self.0
            .npcs()
            .map(|rows| rows.iter().map(convert_npc).collect())
    }

    fn locs(&self) -> Option<Vec<Loc>> {
        self.0
            .locs()
            .map(|rows| rows.iter().map(convert_loc).collect())
    }

    fn ground(&self) -> Option<Vec<Loc>> {
        self.0
            .ground()
            .map(|rows| rows.iter().map(convert_loc).collect())
    }

    fn inv(&self) -> Option<Vec<Item>> {
        self.0
            .inv()
            .map(|rows| rows.iter().map(convert_item).collect())
    }

    fn equipment(&self) -> Option<Vec<Item>> {
        self.0
            .equipment()
            .map(|rows| rows.iter().map(convert_item).collect())
    }

    fn bank(&self) -> Option<Vec<Item>> {
        self.0
            .bank()
            .map(|rows| rows.iter().map(convert_item).collect())
    }

    fn bank_side(&self) -> Option<Vec<Item>> {
        self.0
            .bank_side()
            .map(|rows| rows.iter().map(convert_item).collect())
    }

    fn stats(&self) -> Option<Skills> {
        self.0.stats().map(|stats| Skills {
            hitpoints: convert_skill(stats.hitpoints),
            prayer: convert_skill(stats.prayer),
            magic: convert_skill(stats.magic),
        })
    }

    fn varps(&self) -> Option<Vec<Varp>> {
        self.0.varps().map(|rows| {
            rows.iter()
                .map(|row| Varp {
                    index: row.index,
                    value: row.value,
                })
                .collect()
        })
    }

    fn projectiles(&self) -> Option<Vec<Projectile>> {
        self.0.projectiles().map(|rows| {
            rows.iter()
                .map(|row| Projectile {
                    spotanim: row.spotanim,
                    target_player_index: row.target_player_index,
                })
                .collect()
        })
    }

    fn collision(&self) -> Option<CollisionQuery> {
        self.0.collision().cloned()
    }
}

/// The whole isolate scene as the core's [`HuntScene`]: its epochs and its
/// three page sets, built once per read.
pub struct HuntSceneLens<'a> {
    scene: &'a Scene,
    latest: ObservedPages<'a>,
    login: ObservedPages<'a>,
    logout: ObservedPages<'a>,
}

impl<'a> HuntSceneLens<'a> {
    fn new(scene: &'a Scene) -> Self {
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
