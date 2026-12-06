//! Trapdoor producer: closed placements (`trapdoors.rs2`) plus already-open
//! leaves. `oploc1,trapdoor` only `loc_change`s to the open loc;
//! `oploc1,trapdoor_open` `p_telejump`s `coord() ± 6400`.
use super::super::*;
use super::model::*;
use super::resolve::{landing_tile, push_edge, LandingEdge};
use super::script::parse_script;

/// Closed trapdoor placements plus already-open leaves. One edge per closed
/// map placement, dest baked from the loc tile (live landing is the player's
/// tile).
pub(in crate::transport) fn trapdoor_edges(
    content_root: &Path,
    ids: &HashMap<String, i32>,
    positions: &HashMap<i32, Vec<Placement>>,
    collision: &WorldCollision,
    graph: &mut TransportGraph,
    skipped: &mut HashMap<&'static str, usize>,
) {
    let path = content_root
        .join("scripts")
        .join("general_use")
        .join("scripts")
        .join("trapdoors.rs2");
    let Ok(text) = fs::read_to_string(&path) else {
        return;
    };
    let mut rules = ScriptRules::new();
    parse_script(&text, TransportKind::Ladder, &mut rules);
    let trapdoors = Trapdoors {
        ids,
        positions,
        collision,
        rules: &rules,
    };
    for (closed_name, open_name) in [
        ("trapdoor", "trapdoor_open"),
        ("trapdoor_level1", "trapdoor_open_level1"),
    ] {
        trapdoors.pair(closed_name, open_name, graph, skipped);
    }
}

/// The read-only inputs of one trapdoor family.
struct Trapdoors<'a> {
    ids: &'a HashMap<String, i32>,
    positions: &'a HashMap<i32, Vec<Placement>>,
    collision: &'a WorldCollision,
    rules: &'a ScriptRules,
}

/// The landing shared by one closed/open trapdoor pair.
struct TrapPair<'a> {
    closed_id: i32,
    open_id: Option<i32>,
    landing: &'a Landing,
    ticks: i32,
}

impl Trapdoors<'_> {
    /// Emit the edges of one closed/open pair; the open leaf skips any tile
    /// the closed placements already used.
    fn pair(
        &self,
        closed_name: &str,
        open_name: &str,
        graph: &mut TransportGraph,
        skipped: &mut HashMap<&'static str, usize>,
    ) {
        let Some(&closed_id) = self.ids.get(closed_name) else {
            return;
        };
        let open_id = self.ids.get(open_name).copied();
        let Some((_, open_rule)) = self.rules.get(&(open_name.to_string(), 1)) else {
            return;
        };
        let Some(Outcome::Landing(landing)) = open_rule.fallback.as_ref() else {
            return;
        };
        let Some(extra) = extra_ticks(closed_name).or_else(|| extra_ticks(open_name)) else {
            bump(
                skipped,
                SKIP_UNPRICED,
                self.positions.get(&closed_id).map_or(0, Vec::len),
            );
            return;
        };
        let pair = TrapPair {
            closed_id,
            open_id,
            landing,
            ticks: 1 + extra,
        };
        let mut seen = HashSet::new();
        self.place_closed(&pair, graph, skipped, &mut seen);
        if let Some(open_id) = open_id {
            self.place_open(&pair, open_id, graph, skipped, &mut seen);
        }
    }

    fn place_closed(
        &self,
        pair: &TrapPair<'_>,
        graph: &mut TransportGraph,
        skipped: &mut HashMap<&'static str, usize>,
        seen: &mut HashSet<WorldTile>,
    ) {
        let edge = LandingEdge {
            kind: TransportKind::Ladder,
            loc_id: pair.closed_id,
            option: 1,
            ticks: pair.ticks,
            open_loc_id: pair.open_id,
        };
        for loc in self.placements(pair.closed_id) {
            let at = tile_of(loc);
            let Some(to) = landing_tile(pair.landing, loc, &at, self.collision) else {
                bump(skipped, SKIP_SCATTER_NO_TILE, 1);
                continue;
            };
            if !in_world_box(&to) {
                bump(skipped, SKIP_DEST_OUTSIDE, 1);
                continue;
            }
            seen.insert(at);
            push_edge(graph, edge, pair.landing, at, to);
        }
    }

    fn place_open(
        &self,
        pair: &TrapPair<'_>,
        open_id: i32,
        graph: &mut TransportGraph,
        skipped: &mut HashMap<&'static str, usize>,
        seen: &mut HashSet<WorldTile>,
    ) {
        let edge = LandingEdge {
            kind: TransportKind::Ladder,
            loc_id: open_id,
            option: 1,
            ticks: pair.ticks,
            open_loc_id: None,
        };
        for loc in self.placements(open_id) {
            let at = tile_of(loc);
            if !seen.insert(at) {
                continue;
            }
            let Some(to) = landing_tile(pair.landing, loc, &at, self.collision) else {
                bump(skipped, SKIP_SCATTER_NO_TILE, 1);
                continue;
            };
            if !in_world_box(&to) {
                bump(skipped, SKIP_DEST_OUTSIDE, 1);
                continue;
            }
            push_edge(graph, edge, pair.landing, at, to);
        }
    }

    fn placements(&self, id: i32) -> &[Placement] {
        self.positions.get(&id).map_or(&[], Vec::as_slice)
    }
}

fn tile_of(loc: &Placement) -> WorldTile {
    WorldTile {
        x: loc.x,
        z: loc.z,
        level: loc.level,
    }
}
