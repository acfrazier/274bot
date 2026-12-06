//! Owned row views of the decoded scene: the rows and summaries readers hold.

use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tile {
    pub x: i32,
    pub z: i32,
    pub level: i32,
}

/// Decode an actor's posted south-west path head, never its rendered tile.
/// A non-positive size means the network position was not posted.
pub(crate) fn network_tile(nx: i32, nz: i32, level: i32, size: i32) -> Option<Tile> {
    (size > 0).then_some(Tile {
        x: nx,
        z: nz,
        level,
    })
}

/// Chebyshev distance between two native path-head tiles, with other levels
/// infinitely far. Public rendered positions and cached distances are separate.
pub(crate) fn network_distance(from: Tile, to: Tile) -> i32 {
    api::query::chebyshev_to(
        api::snapshot::WorldTile {
            x: from.x,
            z: from.z,
            level: from.level,
        },
        api::snapshot::WorldTile {
            x: to.x,
            z: to.z,
            level: to.level,
        },
    )
}

/// One inv/bank/equipment/shop/trade/panel row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ItemRow {
    pub id: i32,
    pub count: i32,
    pub name: Option<Text>,
    pub ops: Ops,
    pub noted: bool,
    pub cert: i32,
    /// `None` when the row omitted the slot (not `-1`).
    pub component_id: Option<i32>,
    /// `None` when the row omitted the slot (not `-1`).
    pub slot: Option<i32>,
}

impl ItemRow {
    pub(super) fn read(row: &Row<'_>, strings: &mut Interner) -> Self {
        Self {
            id: row.id(),
            count: row.count(),
            name: row.name().map(|name| strings.text(name)),
            ops: strings.ops(row.ops()),
            noted: row.noted(),
            cert: row.cert(),
            component_id: row.has_component_id().then(|| row.component_id()),
            slot: row.has_slot().then(|| row.slot()),
        }
    }

    /// The name, or `""` when the row posted none.
    pub fn name_or_empty(&self) -> &str {
        self.name.as_deref().unwrap_or_default()
    }

    /// The posted slot, or the reader's `-1` default.
    pub fn slot_or_unset(&self) -> i32 {
        self.slot.unwrap_or(-1)
    }

    /// The posted component id, or the reader's `-1` default.
    pub fn component_or_unset(&self) -> i32 {
        self.component_id.unwrap_or(-1)
    }
}

/// One npc row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntityRow {
    pub index: i32,
    pub id: i32,
    pub name: Option<Text>,
    pub x: i32,
    pub z: i32,
    pub level: i32,
    pub distance: i32,
    pub health: i32,
    pub max_health: i32,
    pub in_combat: bool,
    pub animating: bool,
    /// The primary animation id, -1 for none (an omitted slot reads -1).
    pub animation: i32,
    pub actions: Ops,
    pub reachable: bool,
    pub reachable_adj: bool,
    pub combat_level: i32,
    pub target_kind: i32,
    pub target_index: i32,
    pub size: i32,
    pub nx: i32,
    pub nz: i32,
}

impl Default for EntityRow {
    /// The reader's per-field defaults for an omitted slot.
    fn default() -> Self {
        Self {
            index: 0,
            id: 0,
            name: None,
            x: 0,
            z: 0,
            level: 0,
            distance: 0,
            health: -1,
            max_health: -1,
            in_combat: false,
            animating: false,
            animation: -1,
            actions: Ops::default(),
            reachable: false,
            reachable_adj: false,
            combat_level: 0,
            target_kind: 0,
            target_index: -1,
            size: 0,
            nx: 0,
            nz: 0,
        }
    }
}

impl EntityRow {
    pub(super) fn read(row: &SceneEntity<'_>, strings: &mut Interner) -> Self {
        Self {
            index: row.index(),
            id: row.id(),
            name: row.name().map(|name| strings.text(name)),
            x: row.x(),
            z: row.z(),
            level: row.level(),
            distance: row.distance(),
            health: row.health(),
            max_health: row.max_health(),
            in_combat: row.in_combat(),
            animating: row.animating(),
            animation: row.animation(),
            actions: strings.ops(row.actions()),
            reachable: row.reachable(),
            reachable_adj: row.reachable_adj(),
            combat_level: row.combat_level(),
            target_kind: row.target_kind(),
            target_index: row.target_index(),
            size: row.size(),
            nx: row.nx(),
            nz: row.nz(),
        }
    }

    pub fn name_or_empty(&self) -> &str {
        self.name.as_deref().unwrap_or_default()
    }

    pub fn tile(&self) -> Tile {
        tile_of(self.x, self.z, self.level)
    }

    /// The NPC's posted south-west path-head tile, absent for an unknown size.
    pub fn network_tile(&self) -> Option<Tile> {
        network_tile(self.nx, self.nz, self.level, self.size)
    }
}

/// One loc, ground stack or other player: identity, place and ops.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SceneRow {
    pub id: i32,
    pub name: Option<Text>,
    pub x: i32,
    pub z: i32,
    pub level: i32,
    pub distance: i32,
    pub actions: Ops,
    pub in_combat: bool,
    /// Placed loc wall shape; zero for rows that are not locs.
    pub shape: u8,
    /// Placed loc wall angle; zero for rows that are not locs.
    pub angle: u8,
}

impl SceneRow {
    pub(super) fn read(row: &SceneEntity<'_>, strings: &mut Interner) -> Self {
        Self {
            id: row.id(),
            name: row.name().map(|name| strings.text(name)),
            x: row.x(),
            z: row.z(),
            level: row.level(),
            distance: row.distance(),
            actions: strings.ops(row.actions()),
            in_combat: row.in_combat(),
            shape: u8::try_from(row.shape()).unwrap_or_default(),
            angle: u8::try_from(row.angle()).unwrap_or_default(),
        }
    }

    pub fn name_or_empty(&self) -> &str {
        self.name.as_deref().unwrap_or_default()
    }

    pub fn tile(&self) -> Tile {
        tile_of(self.x, self.z, self.level)
    }
}

/// One other player, with targeting identity and path-head facts beside the
/// shared rendered scene fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayerRow {
    pub row: SceneRow,
    pub index: i32,
    pub target_kind: i32,
    pub target_index: i32,
    /// Positive only when the player path-head coordinates were posted.
    pub network_size: i32,
    pub network_x: i32,
    pub network_z: i32,
    /// The primary animation id, -1 for none (an omitted slot reads -1).
    pub animation: i32,
}

impl std::ops::Deref for PlayerRow {
    type Target = SceneRow;

    fn deref(&self) -> &Self::Target {
        &self.row
    }
}

impl PlayerRow {
    pub(super) fn read(row: &SceneEntity<'_>, strings: &mut Interner) -> Self {
        Self {
            row: SceneRow::read(row, strings),
            index: row.index(),
            target_kind: row.target_kind(),
            target_index: row.target_index(),
            network_size: row.size(),
            network_x: row.nx(),
            network_z: row.nz(),
            animation: row.animation(),
        }
    }

    /// The remote player's posted path-head tile, absent for an unknown row.
    pub fn network_tile(&self) -> Option<Tile> {
        network_tile(
            self.network_x,
            self.network_z,
            self.level,
            self.network_size,
        )
    }
}

/// One posted UI button row. The combat tab's style buttons and the magic
/// tab's target buttons arrive with the same shape: a varp mode, the button's
/// own label, and its component id.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ButtonRow {
    pub mode: i32,
    pub label: Text,
    pub component_id: i32,
}

impl ButtonRow {
    pub(super) fn read(row: &CombatStyle<'_>, strings: &mut Interner) -> Self {
        Self {
            mode: row.mode(),
            label: strings.text(row.label().unwrap_or_default()),
            component_id: row.component_id(),
        }
    }
}

/// One posted skill row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Skill {
    pub xp: i32,
    pub base: i32,
    pub effective: i32,
}

/// The skills machines read from a posted stats page. A skill the page did
/// not carry is `None`. `hitpoints` matches the posted name exactly; the
/// others match it case-insensitively. The first matching row wins.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Skills {
    pub hitpoints: Option<Skill>,
    pub thieving: Option<Skill>,
    pub prayer: Option<Skill>,
    pub magic: Option<Skill>,
    pub firemaking: Option<Skill>,
    pub fishing: Option<Skill>,
    pub(crate) melee_base: [Option<NonZeroI32>; 3],
    /// Every skill the client uses (`Skill::used`, by stat index) has a
    /// posted base level above 0. The rs2b0t `activeStatsReady` rule: a
    /// freshly logged-in client posts 0 until the stat packets arrive.
    pub ready: bool,
}

impl Skills {
    pub(crate) fn melee_levels(&self) -> Option<[f64; 3]> {
        let [attack, strength, defence] = self.melee_base;
        Some([
            attack?.get().into(),
            strength?.get().into(),
            defence?.get().into(),
        ])
    }

    pub(super) fn read<'a>(rows: TableVector<'a, Stat<'a>>) -> Self {
        let mut skills = Self::default();
        // Bit `i`: stat slot `i` posted a base level above 0.
        let mut loaded = 0u64;
        for row in rows.into_iter().flat_map(|rows| rows.iter()) {
            if row.base() > 0 {
                if let Ok(i) = u32::try_from(row.index()) {
                    loaded |= 1u64.checked_shl(i).unwrap_or(0);
                }
            }
            let name = row.name().unwrap_or_default();
            if let Some(index) = melee_index(name) {
                if skills.melee_base[index].is_none() && row.base() > 0 {
                    skills.melee_base[index] = NonZeroI32::new(row.base());
                }
                continue;
            }
            if let Some(slot) = skill_slot(&mut skills, name) {
                slot.get_or_insert(Skill {
                    xp: row.xp(),
                    base: row.base(),
                    effective: row.effective(),
                });
            }
        }
        skills.ready = ready_bits(loaded);
        skills
    }
}

/// The melee stat a row names: attack, strength or defence.
fn melee_index(name: &str) -> Option<usize> {
    if name.eq_ignore_ascii_case("attack") {
        Some(0)
    } else if name.eq_ignore_ascii_case("strength") {
        Some(1)
    } else if name.eq_ignore_ascii_case("defence") {
        Some(2)
    } else {
        None
    }
}

/// The skill slot a row names; `None` for a stat the scene does not keep.
fn skill_slot<'s>(skills: &'s mut Skills, name: &str) -> Option<&'s mut Option<Skill>> {
    match name {
        "hitpoints" => Some(&mut skills.hitpoints),
        n if n.eq_ignore_ascii_case("thieving") => Some(&mut skills.thieving),
        n if n.eq_ignore_ascii_case("prayer") => Some(&mut skills.prayer),
        n if n.eq_ignore_ascii_case("magic") => Some(&mut skills.magic),
        n if n.eq_ignore_ascii_case("firemaking") => Some(&mut skills.firemaking),
        n if n.eq_ignore_ascii_case("fishing") => Some(&mut skills.fishing),
        _ => None,
    }
}

/// Whether every stat the snapshot's table uses was posted with a base level.
fn ready_bits(loaded: u64) -> bool {
    (0..u64::BITS as usize)
        .filter(|&i| api::snapshot::stat_used(i))
        .all(|i| loaded & (1 << i) != 0)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VarpRow {
    pub index: i32,
    pub value: i32,
}
/// One projectile's immutable classification facts, retained from the
/// verified isolate page for borrowed Hunt protection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProjectileRow {
    pub spotanim: i32,
    pub target_player_index: Option<i32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatLine {
    pub seq: i32,
    /// Shared, not interned: readers clone the `Rc`, never the text.
    pub text: Text,
}

/// The chat lines as `(seq, text)` pairs, for the death latches.
pub(crate) fn chat_seq_text(lines: &[ChatLine]) -> impl Iterator<Item = (i32, &str)> {
    lines.iter().map(|line| (line.seq, line.text.as_ref()))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MakeProduct {
    pub object_id: i32,
    pub name: String,
    pub buttons: Vec<MakeButton>,
}

/// The Rust-picked nearest Use-quickly booth.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NearestBooth {
    pub tile: Tile,
    pub id: i32,
    pub name: Option<Text>,
    pub op: Option<Text>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BankApproach {
    pub loc_id: i32,
    pub tile: Tile,
    pub can_operate: bool,
    /// `None` when the host posted no usable destination.
    pub dest: Option<Tile>,
}

/// The main modal's paired text walk. `root == -1` is the closed pair.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModalTexts {
    pub root: i32,
    pub texts: Vec<String>,
}
/// One selected widget row. Inventory components carry their observed row
/// count, including zero; other widgets carry `-1`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WidgetRow {
    pub component_id: i32,
    pub text: Text,
    pub item_count: i32,
}

/// One posted quest-tab row. `component_id` is omitted when the host did not
/// walk a click target; a present `0` is a real id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestStatusRow {
    pub name: Text,
    pub status: Text,
    pub component_id: Option<i32>,
}

impl QuestStatusRow {
    pub(super) fn read(row: &QuestStatus<'_>, strings: &mut Interner) -> Self {
        Self {
            name: strings.text(row.name().unwrap_or_default()),
            status: strings.text(row.status().unwrap_or("unknown")),
            component_id: row.component_id(),
        }
    }
}

/// Posted quest journal tab. `Unbound` is the host's null tab; `Bound` is a
/// present table, possibly empty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuestTab {
    Unbound,
    Bound(Vec<QuestStatusRow>),
}

/// The reach bit views the fire planner reads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reach {
    pub available: bool,
    pub base_x: i32,
    pub base_z: i32,
    pub level: i32,
    pub width: i32,
    pub height: i32,
    pub walkable: Vec<u32>,
    pub step: Vec<u8>,
    pub canlight: Vec<u32>,
}

/// Posted puzzle board plus the generation that rides a click.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PuzzlePage {
    pub component_id: i32,
    pub size: i32,
    pub items: Vec<PuzzlePiece>,
    pub generation: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PuzzlePiece {
    pub slot: i32,
    pub id: i32,
}

/// One navigator-named Carry short from a walk outcome.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CarryRow {
    pub id: i32,
    pub count: i32,
    pub name: Option<Text>,
}

/// The host's last published walk outcome and current matching route progress.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WalkOutcome {
    pub seq: u64,
    pub generation: u64,
    pub request_id: u64,
    pub failed: bool,
    pub tile: Tile,
    pub radius: i32,
    pub allow_teleports: bool,
    /// The settled route end is frozen `'blocked'`.
    pub blocked: bool,
    /// The host proved that no route exists.
    pub no_path: bool,
    /// Request id for the current Traveller progress value, or 0 when idle.
    pub remaining_request_id: u64,
    pub remaining: u64,
}

/// A host-observed door crossing ledger. Match `request_id` before use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DoorCrossingRow {
    pub request_id: u64,
    pub tile: Tile,
    pub name: Text,
    pub open_sent: u64,
    pub opened: u64,
    pub stepped: u64,
    pub crossed: u64,
}

impl DoorCrossingRow {
    pub(super) fn read(row: &DoorCrossing<'_>, strings: &mut Interner) -> Self {
        let tile = row.tile();
        Self {
            request_id: row.request_id(),
            tile: Tile {
                x: tile.x(),
                z: tile.z(),
                level: tile.level(),
            },
            name: strings.text(row.name()),
            open_sent: row.open_sent(),
            opened: row.opened(),
            stepped: row.stepped(),
            crossed: row.crossed(),
        }
    }
}

/// Which post carried a page, in which scene. Equal stamps are the same
/// posted table; a new table or a `ResetSession` changes the stamp.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Stamp {
    pub(super) epoch: u64,
    pub(super) post: u64,
}

/// The tile at `x`, `z` on `level`.
fn tile_of(x: i32, z: i32, level: i32) -> Tile {
    Tile { x, z, level }
}
