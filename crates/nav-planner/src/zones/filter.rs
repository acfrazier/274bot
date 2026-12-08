//! Per-search zone filters: borrowed and incrementally built owned forms.

use std::borrow::Cow;

use api_read::snapshot::WorldTile;

use crate::transport::WildernessRules;

use super::exempt::ZoneExempt;
use super::table::ZoneTable;
use super::zone::ZoneClass;

/// Per-search named exemptions and endpoint context for the original activity predicate.
pub struct ZoneFilter<'a> {
    table: &'a ZoneTable,
    combat: i32,
    mask: Cow<'a, [u64]>,
    origin: Option<WorldTile>,
    destination: Option<WorldTile>,
    all: bool,
}

impl<'a> ZoneFilter<'a> {
    /// Build named whole-walk exemptions and retain the selected endpoints.
    /// Origin permission is continuous and one-way. A destination's active
    /// zones permit entry and movement to the goal, but not exit for transit.
    pub fn new(
        table: &'a ZoneTable,
        combat_level: Option<i32>,
        endpoints: &[WorldTile],
        exempt: &ZoneExempt,
    ) -> Self {
        if exempt.is_all() {
            return Self {
                table,
                combat: combat_level.unwrap_or(0),
                mask: Cow::Owned(Vec::new()),
                origin: endpoints.first().copied(),
                destination: endpoints.get(1).copied(),
                all: true,
            };
        }
        let mut mask = vec![0u64; table.zones.len().div_ceil(64)];
        for packed in exempt.keys() {
            if packed & 0x8000 != 0 {
                let group = usize::from(packed & 0x7fff);
                if let Some(group) = table.groups.get(group) {
                    for zone in group.members.iter().copied() {
                        set_mask(&mut mask, zone);
                    }
                }
            } else {
                set_mask(&mut mask, *packed);
            }
        }
        Self {
            table,
            mask: Cow::Owned(mask),
            combat: combat_level.unwrap_or(0),
            origin: endpoints.first().copied(),
            destination: endpoints.get(1).copied(),
            all: false,
        }
    }

    pub(crate) fn select_destination(&mut self, goal: Option<WorldTile>) {
        self.destination = goal;
    }

    /// All matching zones active under the route predicate, applying named
    /// whole-walk exemptions only. Endpoint rules belong to transitions.
    /// Named exemptions apply throughout the route; endpoint exemptions
    /// require transition context and are not applied here.
    #[inline]
    pub fn blocking_at<'b>(
        &'b self,
        wilderness: &'b WildernessRules,
        tile: WorldTile,
    ) -> impl Iterator<Item = u16> + 'b {
        self.table
            .at(tile)
            .filter(move |&index| !self.whole_masked(index) && self.active(index, wilderness, tile))
    }

    /// Zones that block entering `tile` from `previous`, or leaving an active
    /// destination zone. Origin escape is continuous and cannot be reentered.
    /// Query goal membership once, only when an active unexempted entry can
    /// need the exact-goal exception. The query is not retained by the iterator.
    #[inline]
    pub(crate) fn blocking_transition_at<'b>(
        &'b self,
        wilderness: &'b WildernessRules,
        previous: WorldTile,
        tile: WorldTile,
        is_goal: &dyn Fn() -> bool,
    ) -> impl Iterator<Item = u16> + 'b {
        let mut entering = self.table.at(tile).filter(move |&index| {
            !self.whole_masked(index) && self.active(index, wilderness, tile)
        });
        let first = entering.next();
        let is_goal = first.is_some() && is_goal();
        let entering = first.into_iter().chain(entering).filter(move |&index| {
            if self.origin_active(wilderness, index) {
                return !(self.table.zone_contains(index, previous)
                    && self.active(index, wilderness, previous));
            }
            !self.destination_active(wilderness, index) && !is_goal
        });
        let leaving = self
            .destination
            .into_iter()
            .flat_map(move |_| self.table.at(previous))
            .filter(move |&index| {
                !self.whole_masked(index)
                    && self.active(index, wilderness, previous)
                    && self.destination_active(wilderness, index)
                    && (!self.table.zone_contains(index, tile)
                        || !self.active(index, wilderness, tile))
            });
        entering.chain(leaving)
    }

    /// A safe-pass goal reached only through its exact-tile permission is
    /// terminal. Completion passes may continue within their selected zone.
    pub(crate) fn destination_only_at(
        &self,
        wilderness: &WildernessRules,
        tile: WorldTile,
    ) -> bool {
        self.table.at(tile).any(|index| {
            !self.whole_masked(index)
                && self.active(index, wilderness, tile)
                && !self.origin_active(wilderness, index)
                && !self.destination_active(wilderness, index)
        })
    }

    #[inline]
    pub(crate) fn origin_active(&self, wilderness: &WildernessRules, index: u16) -> bool {
        self.origin.is_some_and(|origin| {
            self.table.zone_contains(index, origin) && self.active(index, wilderness, origin)
        })
    }

    #[inline]
    fn destination_active(&self, wilderness: &WildernessRules, index: u16) -> bool {
        self.destination.is_some_and(|goal| {
            self.table.zone_contains(index, goal) && self.active(index, wilderness, goal)
        })
    }

    /// Number of allocated 64-bit words in the named exemption mask.
    pub fn mask_words(&self) -> usize {
        self.mask.len()
    }

    #[inline]
    fn whole_masked(&self, zone: u16) -> bool {
        if self.all {
            return true;
        }
        let index = usize::from(zone);
        self.mask
            .get(index >> 6)
            .is_some_and(|word| word & (1u64 << (index & 63)) != 0)
    }

    #[inline]
    fn active(&self, index: u16, wilderness: &WildernessRules, tile: WorldTile) -> bool {
        let zone = &self.table.zones[usize::from(index)];
        zone.class == ZoneClass::Always
            || self.combat <= i32::from(zone.cap)
            || wilderness.contains(tile)
    }
}

/// Incrementally built, owned zone predicate for a cooperative search.
/// One `advance` work item expands at most one named zone/group member.
pub struct ZoneFilterOwned {
    zone_count: usize,
    table_address: Option<usize>,
    combat: i32,
    mask: Box<[u64]>,
    origin: Option<WorldTile>,
    destination: Option<WorldTile>,
    all: bool,
    exempt: ZoneExempt,
    key_index: usize,
    group_member_index: usize,
    ready: bool,
    invalid_table: bool,
}

impl ZoneFilterOwned {
    /// Allocate the bounded mask once; group expansion is done by `advance`.
    pub fn new(
        zone_count: usize,
        combat_level: Option<i32>,
        endpoints: &[WorldTile],
        exempt: ZoneExempt,
    ) -> Result<Self, std::collections::TryReserveError> {
        let mut mask = Vec::new();
        if !exempt.is_all() && !exempt.keys().is_empty() {
            mask.try_reserve_exact(zone_count.div_ceil(64))?;
            mask.resize(zone_count.div_ceil(64), 0);
        }
        Ok(Self {
            zone_count,
            table_address: None,
            combat: combat_level.unwrap_or(0),
            mask: mask.into_boxed_slice(),
            origin: endpoints.first().copied(),
            destination: endpoints.get(1).copied(),
            all: exempt.is_all(),
            exempt,
            key_index: 0,
            group_member_index: 0,
            ready: exempt.is_all() || exempt.keys().is_empty(),
            invalid_table: false,
        })
    }

    /// Expand at most `max_members` named members; returns true when ready.
    pub fn advance(&mut self, table: &ZoneTable, max_members: usize) -> bool {
        let address = table as *const ZoneTable as usize;
        if self
            .table_address
            .is_some_and(|previous| previous != address)
            || table.zones.len() != self.zone_count
        {
            self.invalid_table = true;
            self.ready = false;
            return false;
        }
        self.table_address = Some(address);
        if self.invalid_table || self.ready {
            return self.ready && !self.invalid_table;
        }
        let mut processed = 0;
        while processed < max_members {
            let Some(&packed) = self.exempt.keys().get(self.key_index) else {
                self.ready = true;
                break;
            };
            if packed & 0x8000 == 0 {
                set_mask(&mut self.mask, packed);
                self.key_index += 1;
                processed += 1;
                continue;
            }
            let group_index = usize::from(packed & 0x7fff);
            let member = table
                .groups
                .get(group_index)
                .and_then(|group| group.members.get(self.group_member_index).copied());
            if let Some(zone) = member {
                set_mask(&mut self.mask, zone);
                self.group_member_index += 1;
                processed += 1;
            } else {
                self.key_index += 1;
                self.group_member_index = 0;
            }
        }
        if self.exempt.keys().get(self.key_index).is_none() {
            self.ready = true;
        }
        self.ready && !self.invalid_table
    }

    /// Whether all named group members have been expanded.
    pub fn is_ready(&self) -> bool {
        self.ready && !self.invalid_table
    }

    /// Number of rows in the table this filter was sized for.
    pub fn zone_count(&self) -> usize {
        self.zone_count
    }

    /// Select a per-pass completion endpoint without rebuilding the mask.
    pub fn select_destination(&mut self, destination: Option<WorldTile>) {
        self.destination = destination;
    }

    /// Borrow the ready filter only with the exact table used to build it.
    pub fn view<'a>(&'a self, table: &'a ZoneTable) -> Option<ZoneFilter<'a>> {
        let address = table as *const ZoneTable as usize;
        let table_matches = self.table_address == Some(address)
            || (self.table_address.is_none() && (self.all || self.exempt.keys().is_empty()));
        if !self.is_ready() || self.zone_count != table.zones.len() || !table_matches {
            return None;
        }
        Some(ZoneFilter {
            table,
            combat: self.combat,
            mask: Cow::Borrowed(&self.mask),
            origin: self.origin,
            destination: self.destination,
            all: self.all,
        })
    }

    /// Exact builder storage, including inline state and the mask allocation.
    pub fn retained_bytes(&self) -> Option<usize> {
        size_of::<Self>().checked_add(self.mask.len().checked_mul(size_of::<u64>())?)
    }

    /// Static maximum owned bytes for this table size.
    pub fn worst_case_bytes(zone_count: usize) -> Option<usize> {
        size_of::<Self>().checked_add(zone_count.div_ceil(64).checked_mul(size_of::<u64>())?)
    }
}

fn set_mask(mask: &mut [u64], zone: u16) {
    let index = usize::from(zone);
    if let Some(word) = mask.get_mut(index >> 6) {
        *word |= 1u64 << (index & 63);
    }
}
