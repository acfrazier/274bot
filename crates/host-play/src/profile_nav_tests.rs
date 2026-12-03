use super::*;
use api::snapshot::WorldTile;
use nav_bake::pack::{
    encode_canlight_sidecar, encode_reach_sidecar, encode_with_atlas, SidecarSections,
};
use nav_planner::collision::{pack_walk, WorldCollision};
use nav_planner::map::formats::{Coverage, CoverageLevel, ServicePois, NAVPOIS_VERSION};
use nav_planner::map::poi::{
    CapabilityEvidence, DisplayAnchor, EntityKind, Footprint, PoiKey, PoiKind, PoiRecord,
    SourceSpace,
};
use nav_planner::map::{Rows, Text};
use nav_planner::pack::{PackTable, SectionEntry, SectionId};
use nav_planner::reachability::ReachabilityAtlas;
use std::fs;
use std::io::{self, Cursor, SeekFrom};
use std::ops::Range;

struct ReadWatch<'a> {
    cursor: Cursor<&'a [u8]>,
    reads: Vec<Range<u64>>,
}

impl Read for ReadWatch<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let start = self.cursor.position();
        let count = self.cursor.read(buf)?;
        self.reads.push(start..start + count as u64);
        Ok(count)
    }
}

impl Seek for ReadWatch<'_> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.cursor.seek(pos)
    }
}

impl ReadWatch<'_> {
    fn bytes_in(&self, section: &SectionEntry) -> u64 {
        let end = section.offset + section.length;
        self.reads
            .iter()
            .map(|range| {
                range
                    .end
                    .min(end)
                    .saturating_sub(range.start.max(section.offset))
            })
            .sum()
    }
}

fn bank_pois() -> ServicePois {
    ServicePois {
        schema: NAVPOIS_VERSION,
        coverage: Coverage {
            npc_placements: CoverageLevel::Unavailable,
            bank_services: CoverageLevel::Limited,
            place_labels: CoverageLevel::Unavailable,
            unresolved: Rows::new(vec![]).unwrap(),
        },
        records: Rows::new(vec![PoiRecord {
            key: PoiKey {
                entity: EntityKind::Loc,
                id: 2213,
                x: 3200,
                z: 3200,
                source: SourceSpace::ClientVisual {
                    plane: 0,
                    link_below: false,
                },
                shape: 10,
                rotation: 0,
            },
            name: Text::new("Bank booth").unwrap(),
            kind: PoiKind::Bank,
            effective_plane: 0,
            footprint: Footprint {
                width: 1,
                length: 1,
            },
            display: DisplayAnchor {
                x: 3200.5,
                z: 3200.5,
                plane: 0,
            },
            evidence: Rows::new(vec![CapabilityEvidence::ActiveQuickBooth]).unwrap(),
            walk_target: None,
        }])
        .unwrap(),
    }
}

#[test]
fn bind_reads_lite_but_zero_reac_and_pois_bytes() {
    exercise_payloads(true);
}

#[test]
fn older_v21_siblings_supply_paint_light_and_catalogue() {
    exercise_payloads(false);
}

fn exercise_payloads(embedded: bool) {
    let dir = std::env::temp_dir().join(format!("nav-bind-{}-{embedded}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let pack = dir.join("world.navpack");
    let origin = WorldTile {
        x: 3200,
        z: 3200,
        level: 0,
    };
    let (walk, blocked) = pack_walk(&[0; 8]);
    let collision = WorldCollision {
        origin,
        width: 2,
        height: 1,
        walk,
        blocked,
        flags: None,
    };
    let reach = encode_reach_sidecar(origin, 2, 1, &[0b0011]);
    let lite = encode_canlight_sidecar(origin, 2, 1, &[0b1010]);
    let pois = bank_pois().encode_navpois().unwrap();
    let sidecars = SidecarSections {
        reach: embedded.then_some(reach.as_slice()),
        canlight: embedded.then_some(lite.as_slice()),
        pois: embedded.then_some(pois.as_slice()),
    };
    let bytes = encode_with_atlas(
        &collision,
        &Default::default(),
        &[],
        &ReachabilityAtlas::unlabeled(&collision).unwrap(),
        sidecars,
    )
    .unwrap();
    // Stale siblings must never shadow an embedded section. The legacy POI
    // path also supports a renamed pack with the shared 274bot.navpois name.
    for (path, body) in [
        (pack.with_extension("navreach"), &reach),
        (pack.with_extension("navcanlight"), &lite),
        (dir.join("274bot.navpois"), &pois),
    ] {
        fs::write(path, if embedded { b"stale" } else { body.as_slice() }).unwrap();
    }
    let table = PackTable::from_bytes(&bytes).unwrap();
    let mut reader = ReadWatch {
        cursor: Cursor::new(&bytes),
        reads: Vec::new(),
    };
    // No pack exists on disk during bind: every pack read goes through the counter.
    let loaded = bind_nav_reader(
        &mut reader,
        bytes.len(),
        &pack,
        &ProfileProgressObserver::default(),
    )
    .unwrap();
    if embedded {
        for id in [SectionId::REAC, SectionId::LITE, SectionId::POIS] {
            let entry = table.get(id).unwrap();
            let read = reader.bytes_in(entry);
            println!("bind {id}: {read}/{} bytes", entry.length);
            assert_eq!(
                read,
                if id == SectionId::LITE {
                    entry.length
                } else {
                    0
                }
            );
        }
    }
    assert_eq!(loaded.canlight.as_deref(), Some([0b1010].as_slice()));
    let paint = loaded.reach.unwrap();
    assert_eq!(paint.load_count(), 0);
    fs::write(&pack, bytes).unwrap();
    assert_eq!(paint.get().as_deref(), Some([0b0011].as_slice()));
    assert_eq!(paint.get().as_deref(), Some([0b0011].as_slice()));
    assert_eq!(paint.load_count(), 1);
    let world = loaded.world.unwrap();
    let services = crate::load_navpois(&pack, &world).unwrap();
    let identity = nav_planner::map::identity::CatalogueIdentity {
        revision: 289,
        policy: nav_planner::map::identity::Digest::of(b"test"),
    };
    let map =
        crate::walk_map::Catalogue::new(world, identity, None, Some(Arc::new(services))).unwrap();
    let mut search = crate::walk_map::Search::default();
    search.update(&map, "booth").unwrap();
    let [index] = *search.results() else {
        panic!("expected one bank booth: {:?}", search.results());
    };
    assert_eq!(map.entry(index).unwrap().name(), "Bank booth");
    fs::remove_dir_all(dir).unwrap();
}
