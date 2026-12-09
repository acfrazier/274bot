//! What the viewport draws, copied out of the focused bot's snapshot once a
//! pump: the height grids and loc hulls by reference count, the actors, the
//! ground items and the projectiles by value into retained buffers.

use std::sync::Arc;

use api::snapshot::{
    ActorKind, GameSnapshot, GroundItemView, NpcView, PlayerView, ProjectileView, WorldTile,
};

use super::book::Book;
use super::camera::Angles;
use super::locs::LocShapes;
use super::project::TILE;

/// Half a tile: where a tile's centre lies.
const HALF: f32 = TILE / 2.0;

/// What kind of actor a pawn stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PawnKind {
    Npc,
    Player,
}

/// One actor on the bot's plane, in scene units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pawn {
    pub kind: PawnKind,
    pub index: usize,
    /// An NPC's config type, for its cache model.
    pub npc_type: Option<usize>,
    pub x: f32,
    pub z: f32,
    /// The client's 2048-circle orientation (0 south, 512 west).
    pub yaw: i32,
    /// Tiles to a side.
    pub size: u8,
}

/// One projectile: from where it left to where it is going, and how far.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shot {
    pub from: (f32, f32),
    pub to: (f32, f32),
    pub progress: f32,
}

/// The hitpoints and run energy the HUD shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Vitals {
    pub hitpoints: Option<(i32, i32)>,
    pub run: Option<i32>,
}

/// One frame's scene, retained between pumps.
#[derive(Default)]
pub struct SceneInput {
    /// The projection scene built and the local player known.
    pub ready: bool,
    pub level: i32,
    /// The world tile of scene tile `(0, 0)`.
    pub base: (i32, i32),
    pub heights: Arc<[i32]>,
    pub heights_above: Arc<[i32]>,
    pub link_below: Arc<[u8]>,
    pub shapes: LocShapes,
    pub here: Option<WorldTile>,
    pub here_yaw: i32,
    pub name: String,
    pub pawns: Vec<Pawn>,
    pub items: Vec<(f32, f32)>,
    pub shots: Vec<Shot>,
    /// The client's orbit camera.
    pub camera: Angles,
    pub vitals: Vitals,
    /// The names and menu actions of what the pick list can name.
    pub book: Book,
}

/// The scene position of the centre of world tile `(x, z)`.
pub fn tile_centre(base: (i32, i32), x: i32, z: i32) -> (f32, f32) {
    (
        (x - base.0) as f32 * TILE + HALF,
        (z - base.1) as f32 * TILE + HALF,
    )
}

impl SceneInput {
    /// Drop everything, freeing the grids (a no-op until a scene was
    /// copied).
    pub fn release(&mut self) {
        if self.ready {
            *self = Self::default();
        }
    }

    /// Copy `snapshot`'s scene. Not ready (and the grids dropped) until the
    /// bot is in game with a built projection scene.
    pub fn copy_from(&mut self, snapshot: &GameSnapshot) {
        let scene = snapshot.projection_scene();
        let Some(local) = snapshot.local_player().filter(|_| scene.available) else {
            self.release();
            return;
        };
        let world = snapshot.world();
        self.ready = true;
        self.level = scene.level;
        self.base = (world.map_base_x, world.map_base_z);
        self.heights = Arc::clone(&scene.heights);
        self.heights_above = Arc::clone(&scene.heights_above);
        self.link_below = Arc::clone(&scene.link_below);
        self.shapes.sync(&scene.locs, scene.level);
        let tile = local.player.actor.tile;
        self.here = Some(tile);
        self.here_yaw = local.player.actor.orientation;
        self.name.clear();
        self.name
            .push_str(local.player.actor.name.as_deref().unwrap_or(""));
        let camera = snapshot.camera();
        self.camera = Angles::new(camera.orbit_yaw, camera.orbit_pitch);
        self.vitals = vitals(snapshot, local.energy);
        self.copy_actors(snapshot, tile.level);
        self.copy_items(snapshot.ground_items(), tile.level);
        self.book.fill(snapshot, self.base, tile);
        self.copy_shots(snapshot.projectiles(), world.cycle, tile.level);
    }

    fn copy_actors(&mut self, snapshot: &GameSnapshot, level: i32) {
        self.pawns.clear();
        for npc in snapshot.npcs().iter().filter(|npc| npc.tile.level == level) {
            self.pawns.push(npc_pawn(npc));
        }
        for player in snapshot.players() {
            if player.actor.tile.level == level {
                self.pawns.push(player_pawn(self.base, player));
            }
        }
    }

    fn copy_items(&mut self, items: &[GroundItemView], level: i32) {
        self.items.clear();
        let base = self.base;
        self.items.extend(
            items
                .iter()
                .filter(|item| item.tile.level == level)
                .map(|item| tile_centre(base, item.tile.x, item.tile.z)),
        );
    }

    fn copy_shots(&mut self, shots: &[ProjectileView], cycle: i32, level: i32) {
        self.shots.clear();
        for shot in shots.iter().filter(|shot| shot.level == level) {
            if let Some(shot) = self.shot(shot, cycle) {
                self.shots.push(shot);
            }
        }
    }

    /// A projectile in flight towards a pawn that is still on the plane.
    fn shot(&self, shot: &ProjectileView, cycle: i32) -> Option<Shot> {
        let target = shot.target?;
        let kind = match target.kind {
            ActorKind::Npc => PawnKind::Npc,
            ActorKind::Player => PawnKind::Player,
        };
        let pawn = self
            .pawns
            .iter()
            .find(|pawn| pawn.kind == kind && pawn.index == target.index)?;
        let span = (shot.t2 - shot.t1).max(1) as f32;
        Some(Shot {
            from: tile_centre(self.base, shot.src.x, shot.src.z),
            to: (pawn.x, pawn.z),
            progress: ((cycle - shot.t1) as f32 / span).clamp(0.0, 1.0),
        })
    }
}

fn npc_pawn(npc: &NpcView) -> Pawn {
    Pawn {
        kind: PawnKind::Npc,
        index: npc.index,
        npc_type: npc.r#type,
        x: npc.x as f32,
        z: npc.z as f32,
        yaw: npc.orientation,
        size: npc.size.clamp(1, 6) as u8,
    }
}

fn player_pawn(base: (i32, i32), player: &PlayerView) -> Pawn {
    let (x, z) = tile_centre(base, player.actor.tile.x, player.actor.tile.z);
    Pawn {
        kind: PawnKind::Player,
        index: player.index,
        npc_type: None,
        x,
        z,
        yaw: player.actor.orientation,
        size: 1,
    }
}

fn vitals(snapshot: &GameSnapshot, energy: i32) -> Vitals {
    let hitpoints = snapshot
        .stats()
        .iter()
        .find(|stat| stat.used && stat.name.eq_ignore_ascii_case("hitpoints"))
        .map(|stat| (stat.effective, stat.base));
    Vitals {
        hitpoints,
        run: Some(energy.clamp(0, 100)),
    }
}
