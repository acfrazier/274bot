//! Walk-map fixtures for front-end tests (see the parent module).
//!
//! The panel and the TUI build the same small map catalogue here, so their
//! WalkTo town lists are checked against one source of place labels.

use std::sync::Arc;

use api::snapshot::WorldTile;
use nav_planner::collision::{pack_walk, WorldCollision, SQ_BLOCKED};
use nav_planner::map::formats::{
    ClientPois, Coverage, CoverageLevel, ServicePois, NAVPOIS_VERSION,
};
use nav_planner::map::identity::{CatalogueIdentity, Digest};
use nav_planner::map::poi::{
    CapabilityEvidence, DisplayAnchor, EntityKind, Footprint, PoiKey, PoiKind, PoiRecord,
    SourceSpace,
};
use nav_planner::map::{Rows, Text};
use nav_planner::tile::Tile;
use nav_planner::transport::TransportGraph;
use nav_planner::world::NavWorld;

use crate::walk_map::{WalkCatalogue, WalkServices};

/// South-west corner and side of the fixture world (level 0 only walks).
pub const TOWN_WORLD_ORIGIN: (i32, i32) = (3200, 3200);
pub const TOWN_WORLD_SIZE: usize = 64;

/// The blocked tile under the fixture's "Jail" label.
pub const TOWN_BLOCKED: Tile = Tile {
    x: 3205,
    z: 3205,
    level: 0,
};

/// The fixture's place labels as `maps/labels.txt` writes them:
/// name, x, z, priority. "Jail" sits on [`TOWN_BLOCKED`].
pub const TOWN_LABELS: [(&str, i32, i32, u8); 4] = [
    ("Lumbridge", 3222, 3218, 1),
    ("Kingdom Of/Misthalin", 3230, 3250, 2),
    ("Draynor/Village", 3210, 3240, 1),
    ("Jail", 3205, 3205, 0),
];

/// A map catalogue with the [`TOWN_LABELS`] place labels plus a bank
/// booth, a banker and a map symbol that are not towns.
pub fn town_catalogue() -> Arc<WalkCatalogue> {
    let mut flags = vec![0u32; 4 * TOWN_WORLD_SIZE * TOWN_WORLD_SIZE];
    let (ox, oz) = TOWN_WORLD_ORIGIN;
    flags[(TOWN_BLOCKED.z - oz) as usize * TOWN_WORLD_SIZE + (TOWN_BLOCKED.x - ox) as usize] =
        SQ_BLOCKED;
    let (walk, blocked) = pack_walk(&flags);
    let world = Arc::new(NavWorld::from_parts(
        WorldCollision {
            origin: WorldTile {
                x: ox,
                z: oz,
                level: 0,
            },
            width: TOWN_WORLD_SIZE,
            height: TOWN_WORLD_SIZE,
            walk,
            blocked,
            flags: None,
        },
        TransportGraph::default(),
        Vec::new(),
    ));
    let identity = CatalogueIdentity {
        revision: 289,
        policy: Digest([7; 32]),
    };
    let visual = SourceSpace::ClientVisual {
        plane: 0,
        link_below: false,
    };
    let client = Arc::new(ClientPois {
        schema: 1,
        identity,
        coverage: coverage(CoverageLevel::Unavailable, CoverageLevel::Unavailable),
        records: Rows::new(vec![
            record(
                EntityKind::Loc,
                3208,
                3218,
                visual,
                PoiKind::Bank,
                "Bank booth",
            ),
            record(
                EntityKind::MapFunction,
                3215,
                3225,
                visual,
                PoiKind::MapSymbol { symbol: 5 },
                "General store",
            ),
        ])
        .expect("client rows"),
    });
    let game = SourceSpace::ServerGame { plane: 0 };
    let mut services: Vec<PoiRecord> = TOWN_LABELS
        .iter()
        .map(|&(name, x, z, priority)| {
            record(
                EntityKind::Label,
                x,
                z,
                game,
                PoiKind::Label { priority },
                name,
            )
        })
        .collect();
    services.push(record(
        EntityKind::Npc,
        3209,
        3219,
        game,
        PoiKind::Bank,
        "Banker",
    ));
    services.sort_by_key(|record| record.key);
    let bytes = ServicePois {
        schema: NAVPOIS_VERSION,
        coverage: coverage(CoverageLevel::Limited, CoverageLevel::Complete),
        records: Rows::new(services).expect("service rows"),
    }
    .encode_navpois()
    .expect("navpois bytes");
    let services = WalkServices::decode(&bytes).expect("navpois decode");
    Arc::new(
        WalkCatalogue::new(world, identity, Some(client), Some(services)).expect("town catalogue"),
    )
}

/// Client POIs carry no NPC or label coverage; navpois does.
fn coverage(npc_placements: CoverageLevel, place_labels: CoverageLevel) -> Coverage {
    Coverage {
        npc_placements,
        bank_services: CoverageLevel::Limited,
        place_labels,
        unresolved: Rows::new(vec![]).expect("coverage rows"),
    }
}

fn record(
    entity: EntityKind,
    x: i32,
    z: i32,
    source: SourceSpace,
    kind: PoiKind,
    name: &str,
) -> PoiRecord {
    let plane = source
        .game_plane()
        .expect("fixture plane")
        .expect("fixture level");
    let evidence = match kind {
        PoiKind::Label { .. } => CapabilityEvidence::SourceLabel {
            reference: Text::new("maps/labels.txt").expect("reference"),
        },
        PoiKind::MapSymbol { symbol } => CapabilityEvidence::MapFunction { symbol },
        _ => CapabilityEvidence::ActiveQuickBooth,
    };
    PoiRecord {
        key: PoiKey {
            entity,
            id: if entity == EntityKind::Loc { 2213 } else { 1 },
            x,
            z,
            source,
            shape: if entity == EntityKind::Loc { 10 } else { 0 },
            rotation: 0,
        },
        name: Text::new(name).expect("fixture name"),
        kind,
        effective_plane: plane,
        footprint: Footprint {
            width: 1,
            length: 1,
        },
        display: DisplayAnchor {
            x: f64::from(x) + 0.5,
            z: f64::from(z) + 0.5,
            plane,
        },
        evidence: Rows::new(vec![evidence]).expect("evidence rows"),
        walk_target: None,
    }
}
