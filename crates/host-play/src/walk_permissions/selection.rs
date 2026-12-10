//! Danger authority for the selection queries: one callback's zone access,
//! plain and crossing, answered from the same permissions as a native walk.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::sync::Arc;

use nav_planner::zones::ZoneExempt;
use script::native::{WalkOptions, WalkPermissions};

use super::{native_admission, selection_access_tiles};

/// One callback's borrowed danger authority. Construction only borrows inputs.
/// The first selection query resolves the same permissions as a native walk.
/// It answers as a walk with no named crossing; [`crossing`] answers as a walk
/// whose request names zones to cross (a Quester stage or step `cross`). The
/// selection does not see those names, so it admits every zone a crossing could
/// name; the walk's own decision then grants only the named ones.
///
/// [`crossing`]: script::native::WalkDangerQuery::crossing
pub(crate) struct SelectionDangerQuery<'a> {
    plain: SelectionAccess<'a>,
    crossing: CrossingDangerQuery<'a>,
}

/// The crossing answer of one [`SelectionDangerQuery`].
struct CrossingDangerQuery<'a>(SelectionAccess<'a>);

/// The access decision for one named-crossing grant, the argument
/// [`native_admission`] takes for a walk.
struct SelectionAccess<'a> {
    navs: &'a Arc<crate::SharedMutex<HashMap<String, crate::NavBot>>>,
    name: &'a str,
    world: &'a nav_planner::world::NavWorld,
    snapshot: Option<&'a api::snapshot::GameSnapshot>,
    session_permissions: Option<WalkPermissions>,
    cross: ZoneExempt,
    resolved: OnceCell<SelectionDanger>,
}

enum SelectionDanger {
    Allowed,
    Filtered(nav_planner::zones::ZoneFilterOwned),
    Unavailable,
}

impl<'a> SelectionDangerQuery<'a> {
    pub(crate) fn new(
        navs: &'a Arc<crate::SharedMutex<HashMap<String, crate::NavBot>>>,
        name: &'a str,
        world: &'a nav_planner::world::NavWorld,
        snapshot: Option<&'a api::snapshot::GameSnapshot>,
        session_permissions: Option<WalkPermissions>,
    ) -> Self {
        let access = |cross| SelectionAccess {
            navs,
            name,
            world,
            snapshot,
            session_permissions,
            cross,
            resolved: OnceCell::new(),
        };
        Self {
            plain: access(ZoneExempt::NONE),
            crossing: CrossingDangerQuery(access(ZoneExempt::all())),
        }
    }
}

impl SelectionAccess<'_> {
    fn resolved(&self) -> &SelectionDanger {
        self.resolved.get_or_init(|| self.resolve_danger())
    }

    fn resolve_danger(&self) -> SelectionDanger {
        let (options, _) = native_admission(
            self.navs,
            self.name,
            WalkOptions::default(),
            self.session_permissions,
            self.cross,
        );
        if options.zones.is_all() {
            return SelectionDanger::Allowed;
        }
        let Some(table) = self.world.graph.zones.as_ref() else {
            return SelectionDanger::Unavailable;
        };
        let combat = self
            .snapshot
            .and_then(|snapshot| snapshot.local_player())
            .map(|player| player.player.combat_level);
        match nav_planner::zones::ZoneFilterOwned::new(
            table.zones().len(),
            combat,
            &[],
            options.zones,
        ) {
            Ok(filter) => SelectionDanger::Filtered(filter),
            Err(_) => SelectionDanger::Unavailable,
        }
    }
}

impl SelectionAccess<'_> {
    fn check(
        &self,
        target: api::WorldTile,
        loc_id: Option<i32>,
        radius: u16,
        arrival: nav_planner::contract::ArrivalKind,
    ) -> script::native::WalkDanger<'_> {
        use script::native::WalkDanger;

        let filter = match self.resolved() {
            SelectionDanger::Allowed => return WalkDanger::Allowed,
            SelectionDanger::Unavailable => return WalkDanger::Unavailable,
            SelectionDanger::Filtered(filter) => filter,
        };
        let Some(table) = self.world.graph.zones.as_ref() else {
            return WalkDanger::Unavailable;
        };
        let Some(filter) = filter.view(table) else {
            return WalkDanger::Unavailable;
        };
        let mut denied = None;
        for tile in
            selection_access_tiles(self.world, self.snapshot, target, loc_id, radius, arrival)
        {
            match filter
                .blocking_at(&self.world.graph.wilderness, tile)
                .next()
            {
                None => return WalkDanger::Allowed,
                Some(index) => denied = denied.or(Some(index)),
            }
        }
        match denied {
            Some(index) => {
                let zone = &table.zones()[usize::from(index)];
                let label = match table.key(index) {
                    nav_planner::zones::ZoneKey::Group(group) => {
                        &table.groups()[usize::from(group)].label
                    }
                    nav_planner::zones::ZoneKey::Zone(_) => {
                        &table.kinds()[usize::from(zone.kind)].label
                    }
                };
                WalkDanger::Denied { zone: label }
            }
            None => WalkDanger::Allowed,
        }
    }

    /// The denial test for this selection, or `None` when no zone can deny it.
    fn denial_test(
        &self,
    ) -> Result<Option<impl Fn(api::WorldTile) -> bool + '_>, script::native::WalkGoalsError> {
        use script::native::WalkGoalsError;

        let filter = match self.resolved() {
            SelectionDanger::Allowed => return Ok(None),
            SelectionDanger::Unavailable => return Err(WalkGoalsError::Empty),
            SelectionDanger::Filtered(filter) => filter,
        };
        let Some(table) = self.world.graph.zones.as_ref() else {
            return Err(WalkGoalsError::Empty);
        };
        let Some(filter) = filter.view(table) else {
            return Err(WalkGoalsError::Empty);
        };
        Ok(Some(move |tile: api::WorldTile| {
            filter
                .blocking_at(&self.world.graph.wilderness, tile)
                .next()
                .is_some()
        }))
    }

    /// The selection's access tiles for one target, radius and arrival rule.
    fn access_tiles(
        &self,
        target: api::WorldTile,
        loc_id: Option<i32>,
        radius: u16,
        arrival: nav_planner::contract::ArrivalKind,
    ) -> impl Iterator<Item = api::WorldTile> + '_ {
        selection_access_tiles(self.world, self.snapshot, target, loc_id, radius, arrival)
    }

    fn safe_access_goals(
        &self,
        target: api::WorldTile,
        loc_id: Option<i32>,
        radius: u16,
        arrival: nav_planner::contract::ArrivalKind,
        existing: Option<&script::native::WalkGoals>,
    ) -> Result<Option<script::native::WalkGoals>, script::native::WalkGoalsError> {
        use script::native::{WalkGoals, WalkGoalsError};

        let Some(is_denied) = self.denial_test()? else {
            return Ok(None);
        };
        let (safe_count, denied) = match existing {
            Some(existing) => tally_access(existing_tiles(existing), &is_denied),
            None => tally_access(
                self.access_tiles(target, loc_id, radius, arrival),
                &is_denied,
            ),
        };
        if !denied {
            return Ok(None);
        }
        if safe_count == 0 {
            return Err(WalkGoalsError::Empty);
        }
        if safe_count > WalkGoals::MAX {
            return Err(WalkGoalsError::TooMany {
                count: safe_count,
                limit: WalkGoals::MAX,
            });
        }

        let mut safe_goals = Vec::with_capacity(safe_count);
        match existing {
            Some(existing) => {
                extend_undenied(&mut safe_goals, existing_tiles(existing), &is_denied);
                let mut safe_preferred = Vec::with_capacity(existing.preferred().len());
                extend_undenied(
                    &mut safe_preferred,
                    existing.preferred().iter().copied(),
                    &is_denied,
                );
                Ok(Some(WalkGoals::with_preferred(
                    safe_goals,
                    &safe_preferred,
                )?))
            }
            None => {
                extend_undenied(
                    &mut safe_goals,
                    self.access_tiles(target, loc_id, radius, arrival),
                    &is_denied,
                );
                Ok(Some(WalkGoals::new(safe_goals)?))
            }
        }
    }
}

/// Counts the tiles the denial test allows, and whether it denies any.
fn tally_access(
    tiles: impl Iterator<Item = api::WorldTile>,
    is_denied: impl Fn(api::WorldTile) -> bool,
) -> (usize, bool) {
    let mut safe_count = 0usize;
    let mut denied = false;
    for tile in tiles {
        if is_denied(tile) {
            denied = true;
        } else {
            safe_count += 1;
        }
    }
    (safe_count, denied)
}

/// Appends the tiles the denial test allows to `out`, in order.
fn extend_undenied(
    out: &mut Vec<api::WorldTile>,
    tiles: impl Iterator<Item = api::WorldTile>,
    is_denied: impl Fn(api::WorldTile) -> bool,
) {
    out.extend(tiles.filter(|&tile| !is_denied(tile)));
}

/// The retained goal tiles of an existing walk.
fn existing_tiles(
    existing: &script::native::WalkGoals,
) -> impl Iterator<Item = api::WorldTile> + '_ {
    existing.as_slice().iter().copied()
}

impl script::native::WalkDangerQuery for SelectionDangerQuery<'_> {
    fn check(
        &self,
        target: api::WorldTile,
        loc_id: Option<i32>,
        radius: u16,
        arrival: nav_planner::contract::ArrivalKind,
    ) -> script::native::WalkDanger<'_> {
        self.plain.check(target, loc_id, radius, arrival)
    }

    fn safe_access_goals(
        &self,
        target: api::WorldTile,
        loc_id: Option<i32>,
        radius: u16,
        arrival: nav_planner::contract::ArrivalKind,
        existing: Option<&script::native::WalkGoals>,
    ) -> Result<Option<script::native::WalkGoals>, script::native::WalkGoalsError> {
        self.plain
            .safe_access_goals(target, loc_id, radius, arrival, existing)
    }

    fn crossing(&self) -> &dyn script::native::WalkDangerQuery {
        &self.crossing
    }
}

impl script::native::WalkDangerQuery for CrossingDangerQuery<'_> {
    fn check(
        &self,
        target: api::WorldTile,
        loc_id: Option<i32>,
        radius: u16,
        arrival: nav_planner::contract::ArrivalKind,
    ) -> script::native::WalkDanger<'_> {
        self.0.check(target, loc_id, radius, arrival)
    }

    fn safe_access_goals(
        &self,
        target: api::WorldTile,
        loc_id: Option<i32>,
        radius: u16,
        arrival: nav_planner::contract::ArrivalKind,
        existing: Option<&script::native::WalkGoals>,
    ) -> Result<Option<script::native::WalkGoals>, script::native::WalkGoalsError> {
        self.0
            .safe_access_goals(target, loc_id, radius, arrival, existing)
    }

    fn crossing(&self) -> &dyn script::native::WalkDangerQuery {
        self
    }
}
