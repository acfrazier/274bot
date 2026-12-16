use serde::Serialize;

use crate::obj_names::ItemDefView;
use std::hash::{Hash, Hasher};

/// A world tile: absolute `x`/`z` plus the plane (`level`). The key type
/// loc/ground-item/player families are positioned by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorldTile {
    pub x: i32,
    pub z: i32,
    pub level: i32,
}

impl WorldTile {
    /// A world tile from its three coordinates.
    pub const fn new(x: i32, z: i32, level: i32) -> Self {
        Self { x, z, level }
    }

    /// Chebyshev distance across the `x`/`z` plane, ignoring `level`.
    #[inline]
    pub const fn chebyshev_xz(self, other: Self) -> i32 {
        let dx = (self.x - other.x).abs();
        let dz = (self.z - other.z).abs();
        if dx > dz {
            dx
        } else {
            dz
        }
    }

    /// Chebyshev distance; a level mismatch is infinitely far.
    #[inline]
    pub const fn chebyshev(self, other: Self) -> i32 {
        if self.level != other.level {
            i32::MAX
        } else {
            self.chebyshev_xz(other)
        }
    }
}

impl Hash for WorldTile {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        let mut bytes = [0; 12];
        bytes[..4].copy_from_slice(&self.x.to_ne_bytes());
        bytes[4..8].copy_from_slice(&self.z.to_ne_bytes());
        bytes[8..].copy_from_slice(&self.level.to_ne_bytes());
        state.write(&bytes);
    }
}

/// A tile relative to the scene origin (`level` is implicit in the world
/// build). The loc/ground-item families' scene coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LocalTile {
    pub lx: i32,
    pub lz: i32,
}

/// A family of world state, mirroring the `ClientGens` counters.
/// `Loc`/`GroundItem` have no counters of their own: loc and ground-item
/// changes bump `gens.scene`, so both track it with a dedicated slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Npc,
    Player,
    Inv,
    Varp,
    Stat,
    Chat,
    Scene,
    Iface,
    Camera,
    MapFlag,
    World,
    Loc,
    GroundItem,
    /// Task 4 iface-derived families. They re-read the materialized
    /// `client.ifaces` (and the inv slot data) instead of deep-copying
    /// the world; each tracks its own gen gate.
    Inventory,
    Equipment,
    Bank,
    BankSide,
    Trade,
    Shop,
    Widgets,
    SideTabs,
    ChatOptions,
    MakeProducts,
    /// Main-modal TYPE_INV rows whose component ops start with Make
    /// (the anvil skill-multi panel). Distinct from chat `MakeProducts`.
    MainMake,
    QuestStatuses,
    Modals,
    Controls,
    Menu,
}

/// The sim-world layer a placed loc occupies (the m8aq `LocSnapshot.layer`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum LocLayer {
    Wall,
    WallDecoration,
    Ground,
    GroundDecoration,
}

/// One placed loc: the packed typecodes plus the decoded shape/angle and
/// the resolved definition (name/actions/footprint/block flags) from the
/// loc table.
#[derive(Debug, Clone, Serialize)]
pub struct LocView {
    pub typecode: i32,
    pub info: i32,
    pub id: i32,
    pub name: Option<String>,
    pub description: Option<String>,
    pub actions: Vec<Option<String>>,
    pub tile: WorldTile,
    pub distance: i32,
    pub layer: LocLayer,
    pub shape: i32,
    pub angle: i32,
    pub width: i32,
    pub length: i32,
    pub footprint_width: i32,
    pub footprint_length: i32,
    pub block_walk: bool,
    pub block_range: bool,
    pub active: bool,
    pub animation: i32,
    pub map_function: i32,
    pub map_scene: i32,
    pub force_approach: i32,
}

/// One object stack on the ground: the obj definition plus the stack count
/// and the ground menu ops.
#[derive(Debug, Clone, Serialize)]
pub struct GroundItemView {
    pub def: ItemDefView,
    pub count: i32,
    pub actions: Vec<Option<String>>,
    pub tile: WorldTile,
    pub distance: i32,
}

/// The built scene: the collision grid the nav/query surface reads, as a
/// flat row-major `x * width + z` flag list.
#[derive(Debug, Clone, Serialize, Default)]
pub struct SceneView {
    pub available: bool,
    pub base_x: i32,
    pub base_z: i32,
    pub level: i32,
    pub width: i32,
    pub height: i32,
    pub collision_flags: CollisionFlags,
}

/// Backing storage for a shared read-only collision plane.
pub trait CollisionBacking: Send + Sync {
    /// Flat row-major collision flags for the scene plane.
    fn flat_flags(&self) -> &[i32];
}

/// A scene's collision flags as a flat `[i32]`. A snapshot of a live client
/// shares the client's collision plane (every snapshot of one slot reads
/// the same allocation); writing through `DerefMut` first copies it.
#[derive(Clone)]
pub enum CollisionFlags {
    /// The client's plane, shared.
    Shared(std::sync::Arc<dyn CollisionBacking>),
    /// Flags this view owns.
    Owned(Vec<i32>),
}

impl Default for CollisionFlags {
    fn default() -> Self {
        Self::Owned(Vec::new())
    }
}

impl From<Vec<i32>> for CollisionFlags {
    fn from(flags: Vec<i32>) -> Self {
        Self::Owned(flags)
    }
}

impl FromIterator<i32> for CollisionFlags {
    fn from_iter<I: IntoIterator<Item = i32>>(flags: I) -> Self {
        Self::Owned(flags.into_iter().collect())
    }
}

impl std::ops::Deref for CollisionFlags {
    type Target = [i32];
    fn deref(&self) -> &[i32] {
        match self {
            Self::Shared(map) => map.flat_flags(),
            Self::Owned(flags) => flags,
        }
    }
}

impl std::ops::DerefMut for CollisionFlags {
    fn deref_mut(&mut self) -> &mut [i32] {
        if let Self::Shared(map) = self {
            *self = Self::Owned(map.flat_flags().to_vec());
        }
        match self {
            Self::Owned(flags) => flags,
            Self::Shared(_) => unreachable!("shared flags were copied above"),
        }
    }
}

impl std::fmt::Debug for CollisionFlags {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl Serialize for CollisionFlags {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.iter())
    }
}

/// Bounded projection inputs for the synchronous ClientAdapter world readers.
/// These are native-only and intentionally omitted from snapshot JSON.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProjectionSceneView {
    pub available: bool,
    pub level: i32,
    pub camera_x: i32,
    pub camera_y: i32,
    pub camera_z: i32,
    pub sin_pitch: i32,
    pub cos_pitch: i32,
    pub sin_yaw: i32,
    pub cos_yaw: i32,
    /// Ground heights for `level`, flattened as `x * 105 + z`.
    pub heights: std::sync::Arc<[i32]>,
    /// Ground heights for `level + 1`, empty on the top plane.
    pub heights_above: std::sync::Arc<[i32]>,
    /// LinkBelow flags for tiles, flattened as `x * 104 + z`.
    pub link_below: std::sync::Arc<[u8]>,
    /// Static geometry of every loc on all four planes, one row each, built
    /// once per scene while the projection is wanted. Rows carry their own
    /// `level`, `shape` and `angle`, so a reader needs no `LocView` pairing
    /// (the `LocView` rows cover the bot's plane only).
    pub locs: std::sync::Arc<[ProjectionLocView]>,
}

/// Scene-space geometry and identity needed to project one placed location's hull.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProjectionLocView {
    pub id: i32,
    pub name: Option<std::sync::Arc<str>>,
    pub level: i32,
    /// Wall, ground-scene, wall-decoration, ground-decoration precedence.
    pub rank: i32,
    pub scene_x: i32,
    pub scene_z: i32,
    pub min_tile_x: i32,
    pub max_tile_x: i32,
    pub min_tile_z: i32,
    pub max_tile_z: i32,
    pub half_width: i32,
    pub half_length: i32,
    pub top_height: i32,
    /// The loc's shape (0 straight wall, 10 centrepiece, ...), as `LocView.shape`.
    pub shape: i32,
    /// The loc's quarter-turn angle (0-3), as `LocView.angle`.
    pub angle: i32,
    /// Whether the definition blocks walking or shooting.
    pub blocks: bool,
}

/// The client's world scalars (the m8aq `WorldStateSnapshot`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
pub struct WorldStateView {
    pub map_base_x: i32,
    pub map_base_z: i32,
    pub level: i32,
    pub members: bool,
    pub multi_combat: bool,
    pub player_count: i32,
    pub npc_count: i32,
    pub cycle: i32,
}

/// The camera state: the follow-camera eye plus the orbit target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
pub struct CameraView {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub pitch: i32,
    pub yaw: i32,
    pub orbit_pitch: i32,
    pub orbit_yaw: i32,
    pub cinematic: bool,
}

/// The minimap destination flag, in scene-local tiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct MapFlagView {
    pub lx: i32,
    pub lz: i32,
}

/// The native coordinate hint target. The client normalizes wire hint
/// types 2–6 to type 2 before the snapshot reads these world coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct HintTileView {
    pub x: i32,
    pub z: i32,
    pub level: i32,
}
