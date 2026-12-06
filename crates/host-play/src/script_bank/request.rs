//! The bank-pick request: its frozen frame and candidates, the queue record
//! an admission fills, and the request queries the job, queue and harness
//! read while a pick is planned, ranked and selected.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use crate::admission::Admission;
use api::named_banks::{BankPreferences, NamedBankFacts};
use api::snapshot::WorldTile;
#[cfg(all(target_os = "linux", feature = "test-support"))]
use nav_planner::router::{find_first_with, find_many_with_avoid_bounded, find_with};
use nav_planner::router::{
    AvoidRect, FindOptions, SearchRequest, SearchRequestShape, BANK_TARGET_BUDGET, NODE_BUDGET,
};
#[cfg(all(target_os = "linux", feature = "test-support"))]
use nav_planner::world::NavWorld;
use nav_planner::WorldState;
use script::native_bank::{
    BankStandAccess, PickKind as NativePickKind, SelectedBank, ServiceFacts,
};

use super::candidates::bank_air_distance;
#[cfg(all(target_os = "linux", feature = "test-support"))]
use super::result::LegacyPickResult;
use super::result::{PickKind, PickResult};
use super::state::{NativePickContext, NativeServicePickContext};

pub(crate) struct BankCandidate {
    pub(crate) index: usize,
    pub(crate) access: Option<(Vec<WorldTile>, BankStandAccess)>,
}
pub(crate) struct BankCandidates {
    pub(crate) order: Vec<BankCandidate>,
    pub(crate) target_count: usize,
}

/// The request fields every admitted pick shares: where it plans from, its
/// options and the frozen gating state.
pub(crate) struct PickFrame {
    pub(crate) from: WorldTile,
    pub(crate) opts: FindOptions,
    pub(crate) state: Arc<WorldState>,
}

/// What only a bank pick request carries beyond the shared frame.
pub(crate) struct BankPickOrigin {
    pub(crate) walk_generation: Option<u64>,
    pub(crate) native: Option<NativePickContext>,
    pub(crate) allow_mage_wilderness: bool,
}

/// What only a service pick request carries beyond the shared frame.
pub(crate) struct ServicePickParts {
    pub(crate) service_rows: ServiceRows,
    pub(crate) service: NativeServicePickContext,
    pub(crate) exclusions: Option<Arc<super::script_nav::ScriptRouteExclusions>>,
}

/// How one admission asks for its pick.
pub(crate) struct BankQueue {
    pub(crate) from: WorldTile,
    pub(crate) opts: FindOptions,
    pub(crate) admission: Option<Admission>,
    pub(crate) request_id: u64,
    pub(crate) preferences: BankPreferences,
    pub(crate) fishing_base: Option<i32>,
    pub(crate) walking: bool,
}

/// What a service pick keeps beside its candidate rows. Banks and shops keep
/// nothing: their access rings are borrowed from facts the request holds.
#[derive(Default)]
pub(crate) struct ServiceRows {
    /// Eligible rows whose stand coverage is unknown. They are not judged, so
    /// no result over this pick proves an absence or the cheapest row.
    pub(crate) unjudged: u16,
    /// The shared stand tiles of a ground pick; one `Arc` for every bot.
    pub(crate) ground_stands: Option<Arc<nav_planner::service_pick::RowStands>>,
}

pub(crate) struct BankPickRequest {
    pub(crate) request_id: u64,
    pub(crate) lease: nav_planner::contract::NavLease,
    pub(crate) facts: Option<Arc<NamedBankFacts>>,
    pub(crate) from: WorldTile,
    pub(crate) opts: FindOptions,
    pub(crate) state: Arc<WorldState>,
    pub(crate) timeout_fallback: AtomicBool,
    pub(crate) order: Vec<BankCandidate>,
    pub(crate) target_count: usize,
    pub(crate) mage_order: Option<usize>,
    pub(crate) walk_generation: Option<u64>,
    pub(crate) native: Option<NativePickContext>,
    pub(crate) service: Option<NativeServicePickContext>,
    pub(crate) exclusions: Option<Arc<super::script_nav::ScriptRouteExclusions>>,
    pub(crate) service_rows: ServiceRows,
}

impl BankPickRequest {
    pub(crate) fn bank_facts(&self) -> &NamedBankFacts {
        self.facts
            .as_deref()
            .expect("bank request retains named-bank facts")
    }
    pub(crate) fn return_target(&self) -> Option<WorldTile> {
        self.native.as_ref().and_then(|native| native.return_to)
    }

    pub(crate) fn return_options(&self) -> FindOptions {
        let mut options = self.opts;
        options.allow_teleports = false;
        options.allow_bank_fetch = false;
        options
    }

    pub(crate) fn mage_candidate(&self) -> Option<&BankCandidate> {
        self.order.get(self.mage_order?)
    }

    pub(crate) fn options_for_bank(&self, index: usize) -> FindOptions {
        FindOptions {
            allow_wilderness: self.opts.allow_wilderness
                || self
                    .mage_candidate()
                    .is_some_and(|mage| mage.index == index),
            ..self.opts
        }
    }

    pub(crate) fn mage_search_options(&self) -> FindOptions {
        FindOptions {
            allow_wilderness: true,
            allow_teleports: self.native.is_none() && self.opts.allow_teleports,
            ..self.opts
        }
    }

    pub(crate) fn mage_search_request(&self) -> Option<SearchRequest> {
        let mage = self.mage_candidate()?;
        let options = self.mage_search_options();
        if self.native.is_some() {
            let access = self.candidate_access(mage)?;
            let mut targets = Vec::new();
            targets.try_reserve_exact(access.len()).ok()?;
            targets.extend_from_slice(access);
            Some(SearchRequest::First {
                from: self.from,
                targets: targets.into_boxed_slice(),
                fallback: Box::default(),
                options,
                avoid: Box::default(),
                max_settles: self.target_budget(),
            })
        } else {
            Some(SearchRequest::Single {
                from: self.from,
                to: self.bank_facts().banks()[mage.index].tile,
                options,
                avoid: Box::default(),
                max_settles: BANK_TARGET_BUDGET,
            })
        }
    }

    pub(crate) fn mage_search_shape(&self) -> Option<SearchRequestShape> {
        let mage = self.mage_candidate()?;
        let options = self.mage_search_options();
        if self.native.is_some() {
            let access = self.candidate_access(mage)?;
            (!access.is_empty()).then_some(SearchRequestShape::First {
                target_capacity: access.len(),
                fallback_capacity: 0,
                options,
                avoid_capacity: 0,
                max_settles: self.target_budget(),
            })
        } else {
            self.bank_facts().banks()[mage.index]
                .routable
                .then_some(SearchRequestShape::Single {
                    options,
                    avoid_capacity: 0,
                    max_settles: BANK_TARGET_BUDGET,
                })
        }
    }

    pub(crate) fn single_search_request(&self) -> Option<SearchRequest> {
        let index = self.first()?;
        let facts = self.facts.as_deref()?;
        Some(SearchRequest::Single {
            from: self.from,
            to: facts.banks()[index].tile,
            options: self.options_for_bank(index),
            avoid: Box::default(),
            max_settles: NODE_BUDGET,
        })
    }

    pub(crate) fn single_search_shape(&self) -> Option<SearchRequestShape> {
        let index = self.first()?;
        Some(SearchRequestShape::Single {
            options: self.options_for_bank(index),
            avoid_capacity: 0,
            max_settles: NODE_BUDGET,
        })
    }
}

impl BankPickRequest {
    pub(crate) fn allow_air_fallback(&self) -> bool {
        self.native
            .as_ref()
            .is_some_and(|native| native.allow_air_fallback)
    }

    pub(crate) fn target_budget(&self) -> usize {
        if self.allow_air_fallback() {
            BANK_TARGET_BUDGET
        } else {
            NODE_BUDGET
        }
    }

    pub(crate) fn first(&self) -> Option<usize> {
        self.order.first().map(|candidate| candidate.index)
    }
    pub(crate) fn service_avoid_rects(&self) -> &[AvoidRect] {
        self.exclusions
            .as_deref()
            .map_or(&[], |exclusions| exclusions.avoid.as_slice())
    }
    pub(crate) fn candidate_access<'a>(
        &'a self,
        candidate: &'a BankCandidate,
    ) -> Option<&'a [WorldTile]> {
        match self.service.as_ref().map(|service| &service.request.facts) {
            Some(ServiceFacts::ShopKeeper(facts)) => {
                facts.rows().get(candidate.index).map(|row| row.access())
            }
            Some(ServiceFacts::GroundSpawn(_)) => {
                let stands = self.service_rows.ground_stands.as_ref()?;
                Some(stands.access(u16::try_from(candidate.index).ok()?))
            }
            Some(ServiceFacts::Bank(_)) | None => {
                candidate.access.as_ref().map(|(tiles, _)| tiles.as_slice())
            }
        }
    }

    pub(crate) fn route_key(
        &self,
        index: usize,
    ) -> (
        WorldTile,
        i32,
        bool,
        bool,
        bool,
        nav_planner::zones::ZoneExempt,
    ) {
        (
            self.bank_facts().banks()[index].tile,
            0,
            self.opts.allow_teleports,
            self.options_for_bank(index).allow_wilderness,
            self.opts.allow_bank_fetch,
            self.opts.zones,
        )
    }

    pub(crate) fn route_target(&self, index: usize) -> WorldTile {
        let Some(candidate) = self.order.iter().find(|candidate| candidate.index == index) else {
            return self.bank_facts().banks()[index].tile;
        };
        let Some((tiles, _)) = candidate.access.as_ref() else {
            return self.bank_facts().banks()[index].tile;
        };
        self.preferred_tile(index, tiles)
    }

    fn preferred_tile(&self, index: usize, tiles: &[WorldTile]) -> WorldTile {
        // Timeout fallback remains candidate order, not a
        // reachability claim. Normal native ranking routes all tiles.
        tiles
            .iter()
            .copied()
            .min_by_key(|tile| {
                (
                    *tile != self.bank_facts().banks()[index].tile,
                    tile.level != self.from.level,
                    bank_air_distance(self.from, *tile),
                    tile.x,
                    tile.z,
                )
            })
            .unwrap_or(self.bank_facts().banks()[index].tile)
    }

    pub(crate) fn selected(&self, result: &PickResult) -> Option<SelectedBank> {
        let candidate = result
            .index
            .and_then(|index| candidate_by_index(&self.order, index))?;
        let kind = result.kind;
        let access_tile = result.access_tile;
        let index = candidate.index;
        let bank_index = u16::try_from(index).ok()?;
        if bank_index == u16::MAX {
            return None;
        }
        if kind == PickKind::AirFallback {
            if !self.allow_air_fallback() {
                return None;
            }
            return Some(SelectedBank {
                bank_index,
                access_tile: self.bank_facts().banks()[index].air_tile(),
                kind: NativePickKind::AirFallback,
                access: None,
                assessment: None,
            });
        }
        let (tiles, access) = candidate.access.as_ref()?;
        let access_tile = match (kind, access_tile) {
            (PickKind::Reachable, Some(tile)) if tiles.contains(&tile) => tile,
            (PickKind::NearShortcut, None) if self.allow_air_fallback() => self.route_target(index),
            _ => return None,
        };
        Some(SelectedBank {
            bank_index,
            access_tile,
            kind: match kind {
                PickKind::NearShortcut => NativePickKind::NearShortcut,
                PickKind::Reachable => NativePickKind::Reachable,
                PickKind::NoCandidate | PickKind::AirFallback => return None,
            },
            access: Some(Arc::new(access.clone())),
            assessment: result.assessment.clone(),
        })
    }
}

fn candidate_by_index(order: &[BankCandidate], index: usize) -> Option<&BankCandidate> {
    order.iter().find(|candidate| candidate.index == index)
}

#[cfg(all(target_os = "linux", feature = "test-support"))]
impl BankPickRequest {
    fn legacy_fallback(&self, world: &NavWorld) -> LegacyPickResult {
        let index = self.first();
        let mut route = None;
        if self.walk_generation.is_some() {
            if let Some(index) = index {
                route = find_with(
                    &world.collision,
                    &world.graph,
                    self.from,
                    self.bank_facts().banks()[index].tile,
                    self.opts,
                    &self.state,
                )
                .ok();
            }
        }
        LegacyPickResult {
            index,
            access_tile: None,
            kind: PickKind::AirFallback,
            route,
        }
    }

    pub(crate) fn legacy_calculate(&self, world: &NavWorld, route_only: bool) -> LegacyPickResult {
        if route_only {
            return self.legacy_fallback(world);
        }
        if self.native.is_some() {
            return self.legacy_native_route(world);
        }
        self.legacy_routed_route(world)
    }

    fn legacy_native_route(&self, world: &NavWorld) -> LegacyPickResult {
        let targets: Vec<_> = self
            .order
            .iter()
            .filter_map(|candidate| candidate.access.as_ref())
            .flat_map(|(tiles, _)| tiles.iter().copied())
            .collect();
        let mut opts = self.opts;
        opts.allow_teleports = false;
        match find_first_with(
            &world.collision,
            &world.graph,
            self.from,
            &targets,
            opts,
            &self.state,
        )
        .into_route()
        {
            Ok(route) => LegacyPickResult {
                index: candidate_for_dest(&self.order, route.dest),
                access_tile: Some(route.dest),
                kind: PickKind::Reachable,
                route: None,
            },
            Err(_) => LegacyPickResult {
                index: None,
                access_tile: None,
                kind: PickKind::NoCandidate,
                route: None,
            },
        }
    }

    fn legacy_routed_route(&self, world: &NavWorld) -> LegacyPickResult {
        let routed: Vec<_> = self
            .order
            .iter()
            .filter(|candidate| self.bank_facts().banks()[candidate.index].routable)
            .map(|candidate| candidate.index)
            .collect();
        if routed.is_empty() {
            return self.legacy_fallback(world);
        }
        let targets: Vec<_> = routed
            .iter()
            .map(|&index| self.route_target(index))
            .collect();
        let routes = find_many_with_avoid_bounded(
            nav_planner::router::SearchEnv {
                collision: &world.collision,
                graph: &world.graph,
                state: &self.state,
                avoid: &[],
            },
            self.from,
            &targets,
            self.opts,
            BANK_TARGET_BUDGET,
        );
        let mut best = None;
        let mut cost = f64::INFINITY;
        for (i, result) in routes.results().iter().enumerate() {
            if let Ok(result) = result {
                if result.ticks < cost {
                    cost = result.ticks;
                    best = Some(i);
                }
            }
        }
        let Some(target) = best else {
            drop(routes);
            return self.legacy_fallback(world);
        };
        let route = self.walk_generation.map(|_| {
            routes
                .route(target)
                .expect("a settled target has a reconstructible route")
        });
        LegacyPickResult {
            index: Some(routed[target]),
            access_tile: None,
            kind: PickKind::Reachable,
            route,
        }
    }
}

#[cfg(all(target_os = "linux", feature = "test-support"))]
fn candidate_for_dest(order: &[BankCandidate], dest: WorldTile) -> Option<usize> {
    for candidate in order {
        if let Some((tiles, _)) = candidate.access.as_ref() {
            if tiles.contains(&dest) {
                return Some(candidate.index);
            }
        }
    }
    None
}
