use super::select::AvoidedTile;
use api::gather_methods::{
    known_rows, GatherCatalog, GatherMethod, GatherSpot, SceneRegionInput, TargetClass,
};
use api::selected::{Knowledge, Truth};
use api::snapshot::WorldTile;

#[derive(Debug, Clone, Copy, Default)]
pub struct WidenCursor {
    best: Option<WorldTile>,
    ring: u8,
    square: u8,
    pub searched: u8,
}

#[derive(Debug, Clone, Copy)]
pub struct TriedGroup {
    pub tile: WorldTile,
    pub until: u32,
}

impl Default for TriedGroup {
    fn default() -> Self {
        Self {
            tile: WorldTile {
                x: 0,
                z: 0,
                level: 0,
            },
            until: 0,
        }
    }
}

pub enum SearchResult {
    Pending,
    Found(WorldTile),
    Exhausted,
}

pub struct SearchExclusions<'a> {
    pub avoided: &'a [AvoidedTile],
    pub tried: &'a [TriedGroup; 4],
}

impl WidenCursor {
    pub fn reset(&mut self) {
        *self = Self {
            ring: 1,
            ..Self::default()
        };
    }

    /// Exactly one map square intersected with the current distance ring per poll.
    pub fn poll(
        &mut self,
        catalog: &GatherCatalog,
        methods: &[usize],
        start: WorldTile,
        radius: u16,
        exclusions: SearchExclusions<'_>,
        now: u64,
    ) -> SearchResult {
        let SearchExclusions { avoided, tried } = exclusions;
        if self.ring == 0 {
            self.reset();
        }
        let (region, last) = ring_slice(start, self.ring, self.square);
        let sweep = Sweep {
            catalog,
            methods,
            start,
            radius,
            avoided,
            tried,
            now,
        };
        self.scan_square(&sweep, &region);
        self.square += 1;
        if !last {
            return SearchResult::Pending;
        }
        self.searched = self.ring * 32;
        if let Some(best) = self.best.take() {
            return SearchResult::Found(centroid_or(best, &sweep));
        }
        if self.ring == 4 {
            return SearchResult::Exhausted;
        }
        self.ring += 1;
        self.square = 0;
        SearchResult::Pending
    }

    /// Keep the nearest usable, untried placement of the square, outside the inner ring.
    fn scan_square(&mut self, sweep: &Sweep<'_>, region: &SceneRegionInput) {
        let inner = i32::from(self.ring.saturating_sub(1)) * 32;
        for &index in sweep.methods {
            let method = &sweep.catalog.methods()[index];
            let Ok(spots) = sweep.catalog.spots(method, region) else {
                continue;
            };
            for spot in spots {
                let d = distance(sweep.start, spot.origin);
                if (self.ring > 1 && d <= inner)
                    || !usable_candidate(sweep.catalog, method, spot, sweep.avoided, sweep.now)
                    || sweep.tried_within(spot.origin)
                {
                    continue;
                }
                if self.best.is_none_or(|best| {
                    (d, spot.origin.x, spot.origin.z)
                        < (distance(sweep.start, best), best.x, best.z)
                }) {
                    self.best = Some(spot.origin);
                }
            }
        }
    }
}

/// One search's fixed inputs, shared by the square scan and the centroid.
struct Sweep<'a> {
    catalog: &'a GatherCatalog,
    methods: &'a [usize],
    start: WorldTile,
    radius: u16,
    avoided: &'a [AvoidedTile],
    tried: &'a [TriedGroup; 4],
    now: u64,
}

impl Sweep<'_> {
    /// Whether an unexpired tried group lies within the search radius of `tile`.
    fn tried_within(&self, tile: WorldTile) -> bool {
        self.tried.iter().any(|entry| {
            u64::from(entry.until) > self.now
                && distance(entry.tile, tile) <= i32::from(self.radius)
        })
    }
}

/// The centroid of the usable, untried placements around `best` within the
/// search radius, or `best` itself when none remains.
fn centroid_or(best: WorldTile, sweep: &Sweep<'_>) -> WorldTile {
    let radius = i32::from(sweep.radius);
    let region = SceneRegionInput {
        min_x: best.x.saturating_sub(radius),
        min_z: best.z.saturating_sub(radius),
        max_x: best.x.saturating_add(radius),
        max_z: best.z.saturating_add(radius),
        level: best.level,
    };
    let (mut x, mut z, mut n) = (0i64, 0i64, 0i64);
    for &index in sweep.methods {
        let method = &sweep.catalog.methods()[index];
        let Ok(spots) = sweep.catalog.spots(method, &region) else {
            continue;
        };
        for spot in spots {
            if usable_candidate(sweep.catalog, method, spot, sweep.avoided, sweep.now)
                && !sweep.tried_within(spot.origin)
            {
                x += i64::from(spot.origin.x);
                z += i64::from(spot.origin.z);
                n += 1;
            }
        }
    }
    if n == 0 {
        best
    } else {
        WorldTile {
            x: (x / n) as i32,
            z: (z / n) as i32,
            level: best.level,
        }
    }
}

/// Resource admission shared by Auto and named-site anchor selection.
pub(super) fn usable_candidate(
    catalog: &GatherCatalog,
    method: &GatherMethod,
    spot: &GatherSpot,
    avoided: &[AvoidedTile],
    now: u64,
) -> bool {
    catalog.access(method, spot).unwrap_or(Truth::False) == Truth::True
        && known_rows(&method.targets).iter().any(|target| {
            target.entity == spot.entity
                && target.class == TargetClass::Resource
                && matches!(target.respawn, Knowledge::Known(_))
        })
        && !avoided
            .iter()
            .any(|entry| u64::from(entry.until) > now && entry.tile == spot.origin)
}

/// Choose a selected resource placement, not the box centre or an unselected
/// rock/tree. Two lazy passes avoid collecting placements. Comparing against
/// the exact centroid avoids rounding away distance ties.
pub(super) fn site_anchor(
    catalog: &GatherCatalog,
    methods: &[usize],
    region: &SceneRegionInput,
    avoided: &[AvoidedTile],
    now: u64,
) -> Option<WorldTile> {
    let (x, z, n) = origins(catalog, methods, *region, avoided, now)
        .fold((0i64, 0i64, 0i64), |(x, z, n), tile| {
            (x + i64::from(tile.x), z + i64::from(tile.z), n + 1)
        });
    origins(catalog, methods, *region, avoided, now).min_by_key(|tile| {
        (
            (i64::from(tile.x) * n - x)
                .abs()
                .max((i64::from(tile.z) * n - z).abs()),
            tile.x,
            tile.z,
        )
    })
}

/// The origins of every usable placement of `methods` inside `region`.
fn origins<'a>(
    catalog: &'a GatherCatalog,
    methods: &'a [usize],
    region: SceneRegionInput,
    avoided: &'a [AvoidedTile],
    now: u64,
) -> impl Iterator<Item = WorldTile> + 'a {
    methods.iter().flat_map(move |&index| {
        method_origins(catalog, &catalog.methods()[index], region, avoided, now)
    })
}

/// The origins of the usable placements of one method inside `region`.
fn method_origins<'a>(
    catalog: &'a GatherCatalog,
    method: &'a GatherMethod,
    region: SceneRegionInput,
    avoided: &'a [AvoidedTile],
    now: u64,
) -> impl Iterator<Item = WorldTile> + 'a {
    catalog
        .spots(method, &region)
        .into_iter()
        .flatten()
        .filter(move |spot| usable_candidate(catalog, method, spot, avoided, now))
        .map(|spot| spot.origin)
}

pub fn remember_group(tried: &mut [TriedGroup; 4], tile: WorldTile, now: u64, until: u64) -> bool {
    for entry in tried.iter_mut() {
        if u64::from(entry.until) <= now {
            *entry = TriedGroup::default();
        }
    }
    if until <= now {
        return true;
    }
    let Some(entry) = tried
        .iter_mut()
        .find(|entry| entry.until == 0 || entry.tile == tile)
    else {
        return false;
    };
    *entry = TriedGroup {
        tile,
        until: until.min(u64::from(u32::MAX)) as u32,
    };
    true
}

fn distance(a: WorldTile, b: WorldTile) -> i32 {
    if a.level != b.level {
        i32::MAX
    } else {
        a.x.abs_diff(b.x)
            .max(a.z.abs_diff(b.z))
            .min(i32::MAX as u32) as i32
    }
}

fn ring_slice(start: WorldTile, ring: u8, square: u8) -> (SceneRegionInput, bool) {
    let radius = i32::from(ring) * 32;
    let min_x = start.x.saturating_sub(radius);
    let min_z = start.z.saturating_sub(radius);
    let max_x = start.x.saturating_add(radius);
    let max_z = start.z.saturating_add(radius);
    let first_x = min_x.div_euclid(64);
    let first_z = min_z.div_euclid(64);
    let width = max_x.div_euclid(64) - first_x + 1;
    let height = max_z.div_euclid(64) - first_z + 1;
    let x = (first_x + i32::from(square) % width) * 64;
    let z = (first_z + i32::from(square) / width) * 64;
    (
        SceneRegionInput {
            min_x: min_x.max(x),
            min_z: min_z.max(z),
            max_x: max_x.min(x + 63),
            max_z: max_z.min(z + 63),
            level: start.level,
        },
        i32::from(square) + 1 == width * height,
    )
}
