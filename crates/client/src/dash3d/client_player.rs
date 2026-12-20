// Port of `~/experiments/Server/webclient/src/dash3d/ClientPlayer.ts`. The
// appearance decoder and model composition live in sibling modules; the
// public player API and recolor tables stay here for existing callers.
use std::sync::LazyLock;

use crate::dash3d::client_entity::ClientEntity;
use crate::dash3d::model::RenderModel;
#[cfg(feature = "render-test-hooks")]
use crate::dash3d::Model;

#[cfg(feature = "render-test-hooks")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderTestPlayerLayout {
    pub model_cache: crate::config::RenderTestCacheLayout,
    pub appearance_slots: usize,
    pub loc_model_box_bytes: usize,
}

#[cfg(feature = "render-test-hooks")]
pub fn render_test_layout() -> Option<RenderTestPlayerLayout> {
    Some(RenderTestPlayerLayout {
        model_cache: crate::config::render_test_cache_layout::<Model>(200)?,
        appearance_slots: std::mem::size_of::<[u16; 12]>() / std::mem::size_of::<u16>(),
        loc_model_box_bytes: std::mem::size_of::<Option<Box<RenderModel>>>(),
    })
}

// `ClientPlayer.recol1d`/`recol2d` from client-ts. `pub(crate)`: the
// design-preview `clientComponent` arm re-colours the kit model with the
// same tables (TS 10797-10804).
pub(crate) fn recol1d() -> &'static [Vec<i32>; 5] {
    static TABLES: LazyLock<[Vec<i32>; 5]> = LazyLock::new(|| {
        [
            vec![
                6798, 107, 10283, 16, 4797, 7744, 5799, 4634, 33697, 22433, 2983, 54193,
            ], // hair
            vec![
                8741, 12, 64030, 43162, 7735, 8404, 1701, 38430, 24094, 10153, 56621, 4783, 1341,
                16578, 35003, 25239,
            ], // torso
            vec![
                25238, 8742, 12, 64030, 43162, 7735, 8404, 1701, 38430, 24094, 10153, 56621, 4783,
                1341, 16578, 35003,
            ], // legs
            vec![4626, 11146, 6439, 12, 4758, 10270], // feet
            vec![4550, 4537, 5681, 5673, 5790, 6806, 8076, 4574], // skin
        ]
    });
    &TABLES
}

pub(crate) fn recol2d() -> &'static [i32; 16] {
    static TABLE: LazyLock<[i32; 16]> = LazyLock::new(|| {
        [
            9104, 10275, 7595, 3610, 7975, 8526, 918, 38802, 24466, 10145, 58654, 5027, 1457,
            16565, 34991, 25486,
        ]
    });
    &TABLE
}

#[derive(Clone)]
pub struct ClientPlayer {
    pub entity: ClientEntity,
    pub name: Option<String>,
    pub ready: bool,
    pub gender: i32,
    /// Legacy 274/289 `g1` headicon bitmask.
    pub headicons: u8,
    /// Java 377 signed PK icon index (`field1678`); -1 means absent.
    pub pk_icon_377: i8,
    /// Java 377 signed prayer icon index (`field1670`); -1 means absent.
    pub prayer_icon_377: i8,
    /// Java 289/377 nonzero equipment-team value.
    pub team: u8,
    pub appearance: [u16; 12],
    pub colour: [u16; 5],
    pub combat_level: i32,
    pub base_id: i64,
    pub low_memory: bool,
    pub model_cache_key: i64,
    pub y: i32,
    pub loc_start_cycle: i32,
    pub loc_stop_cycle: i32,
    pub loc_offset_x: i32,
    pub loc_offset_y: i32,
    pub loc_offset_z: i32,
    pub loc_model: Option<Box<RenderModel>>,
    pub min_tile_x: i32,
    pub min_tile_z: i32,
    pub max_tile_x: i32,
    pub max_tile_z: i32,
    pub transmog: Option<usize>,
    pub skill_level: i32,
    /// TS `ModelSource.minY` (default 1000, updated by `worldRender`).
    pub min_y: i32,
}

impl std::ops::Deref for ClientPlayer {
    type Target = ClientEntity;
    fn deref(&self) -> &ClientEntity {
        &self.entity
    }
}

impl std::ops::DerefMut for ClientPlayer {
    fn deref_mut(&mut self) -> &mut ClientEntity {
        &mut self.entity
    }
}

impl Default for ClientPlayer {
    fn default() -> Self {
        ClientPlayer {
            entity: ClientEntity::default(),
            name: None,
            ready: false,
            gender: 0,
            headicons: 0,
            pk_icon_377: -1,
            prayer_icon_377: -1,
            team: 0,
            appearance: [0; 12],
            colour: [0; 5],
            combat_level: 0,
            base_id: 0,
            low_memory: false,
            model_cache_key: -1,
            y: 0,
            loc_start_cycle: 0,
            loc_stop_cycle: 0,
            loc_offset_x: 0,
            loc_offset_y: 0,
            loc_offset_z: 0,
            loc_model: None,
            min_tile_x: 0,
            min_tile_z: 0,
            max_tile_x: 0,
            max_tile_z: 0,
            transmog: None,
            skill_level: 0,
            min_y: 1000,
        }
    }
}

impl ClientPlayer {
    /// Test/headless constructor: a ready-looking local player on a tile.
    pub fn at(x: i32, z: i32) -> Self {
        let mut player = ClientPlayer::default();
        player.entity.route_x[0] = x;
        player.entity.route_z[0] = z;
        player
    }

    /// `isReady()` from client-ts.
    pub fn is_ready(&self) -> bool {
        self.ready
    }
}
