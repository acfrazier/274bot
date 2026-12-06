use super::view_entity::{EntityQueryView, WorldQueryView};
use super::{chebyshev_to, normalized, wildcard_match, NameOrId, Query, WorldArea};
use crate::snapshot::WorldTile;

/// Entity filters: name/id/index/action matching (the m8aq `EntityQuery`).
pub trait EntityQueryExt<'a, T> {
    fn with_name(&mut self, names: &[&str]) -> &mut Self;
    fn with_id(&mut self, ids: &[i32]) -> &mut Self;
    fn with_index(&mut self, indexes: &[usize]) -> &mut Self;
    fn with_action(&mut self, actions: &[&str]) -> &mut Self;
    fn name_contains(&mut self, terms: &[&str]) -> &mut Self;
    fn matches_wildcard(&mut self, patterns: &[&str]) -> &mut Self;
    fn matches_regex<F>(&mut self, matcher: F) -> &mut Self
    where
        F: Fn(&str) -> bool + 'a;
    fn with_name_or_id(&mut self, values: &[NameOrId]) -> &mut Self;
}

impl<'a, T: EntityQueryView> EntityQueryExt<'a, T> for Query<'a, T> {
    fn with_name(&mut self, names: &[&str]) -> &mut Self {
        let wanted: Vec<String> = names.iter().map(|n| normalized(n)).collect();
        self.where_(move |v: &T| match v.view_name() {
            Some(name) => wanted.contains(&normalized(name)),
            None => false,
        })
    }

    fn with_id(&mut self, ids: &[i32]) -> &mut Self {
        let ids: Vec<i32> = ids.to_vec();
        self.where_(move |v: &T| match v.view_id() {
            Some(id) => ids.contains(&id),
            None => false,
        })
    }

    fn with_index(&mut self, indexes: &[usize]) -> &mut Self {
        let indexes: Vec<usize> = indexes.to_vec();
        self.where_(move |v: &T| match v.view_index() {
            Some(i) => indexes.contains(&i),
            None => false,
        })
    }

    fn with_action(&mut self, actions: &[&str]) -> &mut Self {
        let wanted: Vec<String> = actions.iter().map(|a| normalized(a)).collect();
        self.where_(move |v: &T| {
            for action in v.view_actions() {
                if let Some(action) = action.as_deref() {
                    if wanted.contains(&normalized(action)) {
                        return true;
                    }
                }
            }
            false
        })
    }

    fn name_contains(&mut self, terms: &[&str]) -> &mut Self {
        let wanted: Vec<String> = terms.iter().map(|t| normalized(t)).collect();
        self.where_(move |v: &T| {
            let Some(name) = v.view_name() else {
                return false;
            };
            let name = normalized(name);
            for term in &wanted {
                if name.contains(term.as_str()) {
                    return true;
                }
            }
            false
        })
    }

    fn matches_wildcard(&mut self, patterns: &[&str]) -> &mut Self {
        let patterns: Vec<String> = patterns.iter().map(|p| p.to_ascii_lowercase()).collect();
        self.where_(move |v: &T| {
            let Some(name) = v.view_name() else {
                return false;
            };
            let name = name.to_ascii_lowercase();
            for p in &patterns {
                if wildcard_match(p, &name) {
                    return true;
                }
            }
            false
        })
    }

    fn matches_regex<F>(&mut self, matcher: F) -> &mut Self
    where
        F: Fn(&str) -> bool + 'a,
    {
        self.where_(move |v: &T| v.view_name().is_some_and(&matcher))
    }

    fn with_name_or_id(&mut self, values: &[NameOrId]) -> &mut Self {
        let names: Vec<String> = values
            .iter()
            .filter_map(|v| match v {
                NameOrId::Name(n) => Some(normalized(n)),
                NameOrId::Id(_) => None,
            })
            .collect();
        let ids: Vec<i32> = values
            .iter()
            .filter_map(|v| match v {
                NameOrId::Id(i) => Some(*i),
                NameOrId::Name(_) => None,
            })
            .collect();
        self.where_(move |v: &T| {
            let name_match = match v.view_name() {
                Some(name) => names.contains(&normalized(name)),
                None => false,
            };
            let id_match = match v.view_id() {
                Some(id) => ids.contains(&id),
                None => false,
            };
            name_match || id_match
        })
    }
}

/// World filters over native actor path heads or static loc/ground tiles.
///
/// Actor radius and nearest queries require [`Query::with_origin`] with the
/// local player's network tile. Static rows retain their posted distance.
pub trait WorldQueryExt<'a, T>: EntityQueryExt<'a, T> {
    /// Keep rows within this distance; actors require [`Query::with_origin`].
    fn within_distance(&mut self, distance: i32) -> &mut Self;
    /// Keep rows near `point`, using server path-head tiles for actors.
    fn within_distance_to(&mut self, point: WorldTile, distance: i32) -> &mut Self;
    /// Keep rows inside these inclusive bounds, using server tiles for actors.
    fn inside(&mut self, area: WorldArea) -> &mut Self;
    /// Keep rows on this level, using the server level for actors.
    fn on_level(&mut self, level: i32) -> &mut Self;
    /// Keep rows on this tile, using server path-head tiles for actors.
    fn on_tile(&mut self, tile: WorldTile) -> &mut Self;
    /// Choose the closest row; actors require [`Query::with_origin`].
    fn nearest(&self) -> Option<&T>;
    /// Choose the row closest to `point`, using server tiles for actors.
    fn nearest_to(&self, point: WorldTile) -> Option<&T>;
}

impl<'a, T: WorldQueryView> WorldQueryExt<'a, T> for Query<'a, T> {
    fn within_distance(&mut self, distance: i32) -> &mut Self {
        let origin = self.origin;
        self.where_(move |v: &T| match v.view_distance(origin) {
            Some(posted) => posted <= distance,
            None => false,
        })
    }

    fn within_distance_to(&mut self, point: WorldTile, distance: i32) -> &mut Self {
        self.where_(move |v: &T| chebyshev_to(v.view_tile(), point) <= distance)
    }

    fn inside(&mut self, area: WorldArea) -> &mut Self {
        self.where_(move |v: &T| area.contains_tile(v.view_tile()))
    }

    fn on_level(&mut self, level: i32) -> &mut Self {
        self.where_(move |v: &T| v.view_tile().level == level)
    }

    fn on_tile(&mut self, tile: WorldTile) -> &mut Self {
        self.where_(move |v: &T| v.view_tile() == tile)
    }

    fn nearest(&self) -> Option<&T> {
        let mut best: Option<(&T, i32)> = None;
        for value in self.values.as_slice() {
            if !self.predicates.iter().all(|predicate| predicate(value)) {
                continue;
            }
            let Some(distance) = value.view_distance(self.origin) else {
                continue;
            };
            match best {
                None => best = Some((value, distance)),
                Some((_, best_distance)) if distance < best_distance => {
                    best = Some((value, distance));
                }
                Some(_) => {}
            }
        }
        best.map(|(value, _)| value)
    }

    fn nearest_to(&self, point: WorldTile) -> Option<&T> {
        let mut best: Option<(&T, i32)> = None;
        for value in self.values.as_slice() {
            if !self.predicates.iter().all(|predicate| predicate(value)) {
                continue;
            }
            let distance = chebyshev_to(value.view_tile(), point);
            match best {
                None => best = Some((value, distance)),
                Some((_, best_distance)) if distance < best_distance => {
                    best = Some((value, distance));
                }
                Some(_) => {}
            }
        }
        best.map(|(value, _)| value)
    }
}
