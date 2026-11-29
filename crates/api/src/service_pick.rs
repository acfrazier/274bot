//! Borrowed candidates for a nearest-service search over account-eligible rows.

use crate::game_data::{ObjSpawn, SelectedGameData};
use crate::shop_facts::{self, KeeperFact};
use crate::snapshot::WorldTile;

/// The source of a candidate row. Search treats every kind the same way.
///
/// Bank rows come from the selected bank placements; shop keeper rows come
/// from the pinned `data/shops/keepers.npc` and selected NPC placements;
/// ground-spawn rows are the selected `OBJ` rows of the map files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceKind {
    /// A selected bank stand from the bound named-bank facts.
    Bank,
    /// A pinned shop keeper's selected NPC placement.
    ShopKeeper,
    /// A map `OBJ` row: a ground item the engine places at load. Its row index
    /// is its position in [`SelectedGameData::obj_spawns`].
    GroundSpawn,
}

/// Ground rows of one item that this world loads, with their pick indices.
///
/// The engine loads a row on a members world, and on a free world only when
/// the row's zone is free and the item is not a members item (`GameMap.ts`
/// `loadObjs`). An item that the data does not know has no rows. Stand tiles
/// are not here: nav resolves them once for each loaded world.
pub fn ground_rows_for(
    data: &SelectedGameData,
    item_id: i32,
    members_world: bool,
) -> impl Iterator<Item = (u16, &ObjSpawn)> + '_ {
    let members_item = data.item_by_id(item_id).map(|item| item.members);
    data.obj_spawns()
        .iter()
        .enumerate()
        .filter(move |(_, row)| {
            row.obj_id == item_id
                && members_item.is_some_and(|item| members_world || (row.free && !item))
        })
        .filter_map(|(index, row)| Some((u16::try_from(index).ok()?, row)))
}

/// Whether `tile` can be a stand for `row`: the spawn tile itself or one of the
/// four tiles in line with it. The script checks a routed ground result with
/// this, without the stand list; nav only ever offers such tiles.
pub fn ground_stand_is_valid(row: &ObjSpawn, tile: WorldTile) -> bool {
    tile.level == row.plane && (tile.x - row.x).abs() + (tile.z - row.z).abs() <= 1
}

/// A route cost in half ticks.
///
/// The router walks one tile in half a tick at the run rate and charges a
/// transport whole ticks, so every route cost is a whole count of half ticks.
/// Comparing half ticks is exact: a shop at half a tick and a spawn at one
/// tick are not tied. The value is a cost, not a duration to wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct RouteCost(u32);

impl RouteCost {
    /// A route of no cost.
    pub const ZERO: Self = Self(0);

    /// The cost of this many whole ticks. A count above the range saturates.
    pub const fn from_ticks(ticks: u32) -> Self {
        Self(ticks.saturating_mul(2))
    }

    /// The cost of this many half ticks.
    pub const fn from_half_ticks(half_ticks: u32) -> Self {
        Self(half_ticks)
    }

    /// The cost as a count of half ticks. Use this for every comparison.
    pub const fn half_ticks(self) -> u32 {
        self.0
    }

    /// The cost in whole ticks, rounded up. For text only, never for a comparison.
    pub const fn ticks_ceil(self) -> u32 {
        self.0.div_ceil(2)
    }

    /// The sum of two costs. A sum above the range saturates.
    pub const fn saturating_add(self, other: Self) -> Self {
        Self(self.0.saturating_add(other.0))
    }

    /// This cost repeated `count` times. A product above the range saturates.
    pub const fn saturating_mul(self, count: u32) -> Self {
        Self(self.0.saturating_mul(count))
    }
}

/// A borrowed view of a retained row whose access tiles nav has validated.
#[derive(Debug, Clone, Copy)]
pub struct ServiceCandidate<'a> {
    /// The retained facts that own this row.
    pub kind: ServiceKind,
    /// The row index in its owner's shared facts.
    pub index: u16,
    /// The footprint's south-west corner, including its level.
    pub tile: WorldTile,
    /// Rotated east-west extent; NPC keeper placements use one tile.
    pub width: u8,
    /// Rotated north-south extent; NPC keeper placements use one tile.
    pub length: u8,
    /// Standable, permitted neighbours validated against the bound nav world.
    pub access: &'a [WorldTile],
}

/// A selected row and the standable tile from which it can be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServicePick {
    /// The selected row in the candidate owner's shared facts.
    pub index: u16,
    /// The selected standable access tile, never the service's footprint.
    pub access_tile: WorldTile,
}

/// A pinned keeper placement with its nav-validated one-tile access ring.
///
/// Keeper identity is borrowed from `data/shops/keepers.npc`; placement is
/// selected-content `npc_placements`. A one-tile footprint has four neighbours,
/// so the access ring is retained inline, not in a per-request allocation.
#[derive(Debug)]
pub struct ResolvedShopKeeper {
    /// The row index in this world's [`ShopKeeperFacts`].
    pub index: u16,
    /// The pinned config/`owned_shop` join, not a display-name match.
    pub keeper: KeeperFact<'static>,
    /// This occurrence of the keeper in selected `npc_placements`.
    pub tile: WorldTile,
    access: [WorldTile; 4],
    access_len: u8,
}

impl ResolvedShopKeeper {
    /// Retain nav's at most four standable neighbours for a pinned NPC placement.
    ///
    /// `index` is this row's position in its owning facts. The supplied access
    /// must already satisfy the one-tile shared-edge rule; this value does not
    /// consult collision or add permission to a selected-content keeper.
    pub fn new(
        index: u16,
        keeper: KeeperFact<'static>,
        tile: WorldTile,
        access: impl IntoIterator<Item = WorldTile>,
    ) -> Self {
        let mut row = Self {
            index,
            keeper,
            tile,
            access: [WorldTile {
                x: 0,
                z: 0,
                level: 0,
            }; 4],
            access_len: 0,
        };
        for stand in access {
            row.access[usize::from(row.access_len)] = stand;
            row.access_len += 1;
        }
        row
    }

    /// The standable neighbours nav admitted for this selected placement.
    pub fn access(&self) -> &[WorldTile] {
        &self.access[..usize::from(self.access_len)]
    }

    /// Borrow this selected placement and its retained access ring for search.
    pub fn candidate(&self) -> ServiceCandidate<'_> {
        ServiceCandidate {
            kind: ServiceKind::ShopKeeper,
            index: self.index,
            tile: self.tile,
            width: 1,
            length: 1,
            access: self.access(),
        }
    }
}

/// Resolved pinned shop placements, bound once per revision-specific nav world.
///
/// The generated shop records join keeper configs to the selected NPC type and
/// every selected `npc_placements` occurrence. All bots borrow this owner's
/// rows; a pick neither copies the rows nor rebuilds their access rings.
#[derive(Debug, Default)]
pub struct ShopKeeperFacts {
    rows: Box<[ResolvedShopKeeper]>,
}

impl ShopKeeperFacts {
    /// Take ownership of nav-resolved pinned placement rows without copying.
    ///
    /// Each row's `index` must be its position in this selected-content owner.
    pub fn from_rows(rows: Box<[ResolvedShopKeeper]>) -> Self {
        Self { rows }
    }

    /// Bind the pinned keeper placements using nav's shared-edge access filter.
    ///
    /// The callback must yield the at most four standable neighbours of a
    /// one-tile, all-sides-open footprint, excluding the footprint itself and
    /// walls on the shared edge. The pin bounds the row count to a `u16` index.
    /// This is world assembly, not a bot or per-request operation.
    pub fn resolve<I>(data: &SelectedGameData, mut access: impl FnMut(WorldTile) -> I) -> Self
    where
        I: IntoIterator<Item = WorldTile>,
    {
        let placements = data
            .npc_placements()
            .map_or(&[][..], |facts| facts.rows.as_slice());
        let source = || {
            shop_facts::keepers(data)
                .into_iter()
                .flatten()
                .flat_map(move |keeper| {
                    placements
                        .iter()
                        .filter(move |placement| placement.npc_id == keeper.keeper_id)
                        .map(move |placement| {
                            (
                                keeper,
                                WorldTile {
                                    x: placement.x,
                                    z: placement.z,
                                    level: placement.plane,
                                },
                            )
                        })
                })
        };
        let count = source().count();
        assert!(count <= usize::from(u16::MAX), "pinned keeper row domain");
        let mut source = source();
        let rows = (0..count)
            .map(|index| {
                let (keeper, tile) = source.next().expect("counted keeper placement");
                ResolvedShopKeeper::new(
                    u16::try_from(index).expect("checked keeper row domain"),
                    keeper,
                    tile,
                    access(tile),
                )
            })
            .collect();
        Self::from_rows(rows)
    }

    /// Every selected placement of every joined pinned keeper, in content order.
    pub fn rows(&self) -> &[ResolvedShopKeeper] {
        &self.rows
    }

    /// Borrow rows stocking this selected item and permitted on this world.
    ///
    /// Stock and membership come from the generated shop records joined to the
    /// selected item rows. Empty nav access excludes a placement. Account-area
    /// gates remain the caller's filter before collecting a routed index list.
    pub fn candidates_for<'a>(
        &'a self,
        data: &'a SelectedGameData,
        item_id: i32,
        members: bool,
    ) -> impl Iterator<Item = ServiceCandidate<'a>> + 'a {
        let alias = data
            .item_by_id(item_id)
            .and_then(|item| item.alias.as_deref());
        self.rows.iter().filter_map(move |row| {
            let item = row
                .keeper
                .record
                .items
                .iter()
                .find(|item| Some(item.obj.as_str()) == alias)?;
            (!row.access().is_empty() && (members || !item.members)).then(|| row.candidate())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::selected::ClientRevision;

    fn tile(x: i32, z: i32) -> WorldTile {
        WorldTile { x, z, level: 0 }
    }

    #[test]
    fn keeper_candidates_borrow_access_and_apply_stock_membership_and_access_gates() {
        if !crate::test_support::embedded_game_data_available() {
            return;
        }
        for revision in [ClientRevision::R274, ClientRevision::R289] {
            let data = crate::game_data::for_revision(revision).expect("selected content");
            let keeper = shop_facts::keepers(&data)
                .expect("generated shop facts")
                .find(|keeper| keeper.keeper_config == "harry")
                .expect("pinned Harry");
            let facts = ShopKeeperFacts::from_rows(
                vec![
                    ResolvedShopKeeper::new(0, keeper, tile(10, 10), [tile(9, 10)]),
                    ResolvedShopKeeper::new(1, keeper, tile(20, 20), []),
                ]
                .into_boxed_slice(),
            );
            let big_net = data.item_by_alias("big_net").expect("members big net").id;
            let harpoon = data.item_by_alias("harpoon").expect("free harpoon").id;
            let axe = data
                .item_by_alias("bronze_axe")
                .expect("not Harry's stock")
                .id;
            let access = facts.rows()[0].access().as_ptr();
            let measured = allocation_counter::measure(|| {
                assert!(facts.candidates_for(&data, big_net, false).next().is_none());
                assert!(facts.candidates_for(&data, axe, true).next().is_none());
                assert!(facts.candidates_for(&data, i32::MAX, true).next().is_none());
                for (item, members) in [(big_net, true), (harpoon, false)] {
                    let mut candidates = facts.candidates_for(&data, item, members);
                    let candidate = candidates.next().expect("one accessible Harry placement");
                    assert_eq!(candidate.kind, ServiceKind::ShopKeeper);
                    assert_eq!(candidate.index, 0);
                    assert_eq!(candidate.tile, tile(10, 10));
                    assert_eq!((candidate.width, candidate.length), (1, 1));
                    assert_eq!(candidate.access.as_ptr(), access);
                    assert!(
                        candidates.next().is_none(),
                        "an empty access row is excluded"
                    );
                }
            });
            assert_eq!(measured.count_total, 0, "{revision:?}");
        }
    }
}

#[cfg(test)]
mod route_cost_tests {
    use super::RouteCost;

    #[test]
    fn half_tick_costs_stay_exact_and_order_below_whole_ticks() {
        let shop = RouteCost::from_half_ticks(1);
        let ground = RouteCost::from_ticks(1);
        assert_eq!(shop.half_ticks(), 1);
        assert_eq!(ground.half_ticks(), 2);
        assert!(shop < ground, "a half tick is not tied with one tick");
        assert_eq!(
            [ground, shop].into_iter().min(),
            Some(shop),
            "the cheaper half-tick route wins a comparison across kinds"
        );
    }

    #[test]
    fn text_rounds_up_and_sums_stay_in_half_ticks() {
        assert_eq!(RouteCost::ZERO.ticks_ceil(), 0);
        assert_eq!(RouteCost::from_half_ticks(1).ticks_ceil(), 1);
        assert_eq!(RouteCost::from_half_ticks(2).ticks_ceil(), 1);
        assert_eq!(RouteCost::from_half_ticks(3).ticks_ceil(), 2);
        let sum = RouteCost::from_half_ticks(3).saturating_add(RouteCost::from_ticks(2));
        assert_eq!(sum.half_ticks(), 7);
        assert_eq!(
            RouteCost::from_half_ticks(3).saturating_mul(4).half_ticks(),
            12
        );
    }

    #[test]
    fn out_of_range_costs_saturate() {
        assert_eq!(RouteCost::from_ticks(u32::MAX).half_ticks(), u32::MAX);
        let top = RouteCost::from_half_ticks(u32::MAX);
        assert_eq!(top.saturating_add(RouteCost::from_half_ticks(1)), top);
        assert_eq!(top.saturating_mul(2), top);
        assert_eq!(top.ticks_ceil(), u32::MAX / 2 + 1);
    }
}

#[cfg(test)]
mod ground_row_tests {
    use super::{ground_rows_for, ground_stand_is_valid};
    use crate::game_data::{for_revision, ObjSpawn, SelectedGameData};
    use crate::selected::ClientRevision;
    use crate::snapshot::WorldTile;
    use std::sync::Arc;

    fn data_289() -> Option<Arc<SelectedGameData>> {
        crate::test_support::embedded_game_data_available()
            .then(|| for_revision(ClientRevision::R289).expect("selected 289 content"))
    }

    /// A spawn row as `(x, z, plane, free)`.
    type Row = (i32, i32, i32, bool);

    fn rows_of(data: &SelectedGameData, alias: &str, members_world: bool) -> Vec<Row> {
        let item = data.item_by_alias(alias).expect("known item alias").id;
        let mut rows: Vec<_> = ground_rows_for(data, item, members_world)
            .map(|(_, row)| (row.x, row.z, row.plane, row.free))
            .collect();
        rows.sort_unstable();
        rows
    }

    /// The 21 placed pickaxe variants include a broken adamant, not a usable one
    /// (`maps/m43_43.jm2:10094`, `pack/obj.pack:477`).
    #[test]
    fn pickaxe_rows_on_289_keep_the_broken_adamant_distinct() {
        let Some(data) = data_289() else { return };
        let expected: [(&str, &[Row]); 7] = [
            ("macro_broken_adamant_pickaxe", &[(2800, 2797, 0, false)]),
            ("adamant_pickaxe", &[]),
            ("steel_pickaxe", &[(2812, 4571, 0, false)]),
            (
                "iron_pickaxe",
                &[
                    (2672, 3728, 0, false),
                    (2770, 4515, 0, false),
                    (3348, 9754, 0, false),
                    (3348, 9818, 0, false),
                    (3349, 9753, 0, false),
                    (3349, 9817, 0, false),
                    (3350, 9816, 0, false),
                    (3351, 9752, 0, false),
                ],
            ),
            (
                "bronze_pickaxe",
                &[
                    (2795, 4579, 0, false),
                    (2801, 4493, 0, false),
                    (2801, 4513, 0, false),
                    (2811, 4572, 0, false),
                    (2963, 3216, 0, true),
                    (3009, 3342, 0, true),
                    (3081, 3429, 0, true),
                    (3229, 3215, 2, true),
                    (3229, 3223, 2, true),
                    (3288, 9431, 0, false),
                    (3288, 9442, 0, false),
                ],
            ),
            ("mithril_pickaxe", &[]),
            ("rune_pickaxe", &[]),
        ];
        let mut total = 0;
        for (alias, rows) in expected {
            let mut rows = rows.to_vec();
            rows.sort_unstable();
            assert_eq!(rows_of(&data, alias, true), rows, "{alias}");
            total += rows.len();
        }
        assert_eq!(total, 21);
        assert_eq!(
            rows_of(&data, "bronze_pickaxe", false).len(),
            5,
            "a free world loads the 5 free bronze rows"
        );
        assert!(rows_of(&data, "iron_pickaxe", false).is_empty());
    }

    /// Design r1 section 2.1: 13 knives. Design r1 section 2.4: 25 logs.
    #[test]
    fn knife_and_log_spawns_on_289_are_the_design_counts() {
        let Some(data) = data_289() else { return };
        let knives = rows_of(&data, "knife", true);
        assert_eq!(
            knives
                .iter()
                .map(|&(x, z, p, _)| (x, z, p))
                .collect::<Vec<_>>(),
            [
                (2529, 3030, 0),
                (2543, 3288, 0),
                (2564, 9669, 0),
                (2567, 9526, 0),
                (2653, 9767, 0),
                (2681, 3717, 0),
                (2700, 3407, 0),
                (2704, 3475, 0),
                (2820, 3450, 0),
                (2903, 3148, 0),
                (3215, 9625, 0),
                (3218, 3418, 1),
                (3224, 3202, 0),
            ]
        );
        let free_knives = rows_of(&data, "knife", false);
        assert_eq!(free_knives.len(), 4);
        assert!(free_knives.iter().all(|row| row.3));
        assert!(free_knives.contains(&(3224, 3202, 0, true)));
        let logs = rows_of(&data, "logs", true);
        assert_eq!(logs.len(), 25);
        assert_eq!(rows_of(&data, "logs", false).len(), 22);
        assert_eq!(
            logs.iter().filter(|row| row.2 == 2).count(),
            4,
            "four logs lie on level 2 of Lumbridge castle"
        );
    }

    /// The engine loads a members item only on a members world, even in a free zone.
    #[test]
    fn a_free_world_loads_only_free_rows_of_free_items() {
        let Some(data) = data_289() else { return };
        let members_item_in_a_free_zone = data
            .obj_spawns()
            .iter()
            .find(|row| row.free && data.item_by_id(row.obj_id).is_some_and(|item| item.members))
            .expect("289 has a members item in a free zone");
        let item = members_item_in_a_free_zone.obj_id;
        assert!(ground_rows_for(&data, item, false).next().is_none());
        assert!(ground_rows_for(&data, item, true).any(|(_, row)| row.free));
        for (index, row) in ground_rows_for(&data, data.item_by_alias("logs").unwrap().id, false) {
            assert!(row.free);
            assert_eq!(&data.obj_spawns()[usize::from(index)], row);
        }
        assert!(ground_rows_for(&data, i32::MAX, true).next().is_none());
    }

    /// The table is the shared revision data: no bot copies it.
    #[test]
    fn the_ground_table_is_shared_and_its_row_is_20_bytes() {
        let Some(first) = data_289() else { return };
        let second = for_revision(ClientRevision::R289).expect("selected 289 content");
        assert!(std::ptr::eq(
            first.obj_spawns().as_ptr(),
            second.obj_spawns().as_ptr()
        ));
        assert_eq!(std::mem::size_of::<ObjSpawn>(), 20);
        assert_eq!(first.obj_spawns().len(), 1204);
        let allocated = allocation_counter::measure(|| {
            assert_eq!(
                first.obj_spawns().iter().filter(|row| row.free).count(),
                452
            );
            assert!(ground_rows_for(&first, 946, true).next().is_some());
        });
        assert_eq!(allocated.count_total, 0, "a row scan allocates nothing");
    }

    #[test]
    fn a_stand_is_the_spawn_tile_or_one_in_line_neighbour() {
        let row = ObjSpawn {
            obj_id: 946,
            x: 10,
            z: 10,
            plane: 1,
            count: 1,
            free: true,
        };
        let at = |x, z, level| WorldTile { x, z, level };
        for (x, z) in [(10, 10), (11, 10), (9, 10), (10, 11), (10, 9)] {
            assert!(ground_stand_is_valid(&row, at(x, z, 1)), "{x},{z}");
        }
        for (x, z) in [(11, 11), (12, 10), (10, 8)] {
            assert!(!ground_stand_is_valid(&row, at(x, z, 1)), "{x},{z}");
        }
        assert!(!ground_stand_is_valid(&row, at(10, 10, 0)));
    }
}
