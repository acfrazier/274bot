//! A headless client (no 3D `World`) answers every simulation query from the
//! shared region base and its loc overlay exactly as a client with a `World`
//! does, on real revision-289 scenes, through real loc-change packets; a
//! hydrated `World` reproduces the changed scene; focus flips leak nothing.
//!
//! Needs an unpacked revision-289 runtime snapshot (`config`, `versionlist`,
//! `maps.bin`, `models.bin`): set `CLIENT_289_SNAPSHOT_DIR` to it. Without
//! it the tests report a skip and pass.
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, LazyLock};
use std::time::Instant;

use client::client::{Client, ClientConfig, ClientPlayer, ClientRevision};
use client::config::{Cache, IfType, IfTypeMut};
use client::core::region_cache::LocWord;
use client::core::World;
use client::dash3d::{ClientProj, LocLayer, MapSpotAnim, MapSpotAnimSpec, ProjLaunch};
use client::io::{JagFile, Packet, ServerProt289};
use client::render::Renderer;

#[path = "common/isolation.rs"]
mod isolation;

struct Counting;

thread_local! {
    /// Net bytes this thread allocated while counting (`None` = off).
    static LIVE: Cell<Option<i64>> = const { Cell::new(None) };
}

fn track(delta: i64) {
    let _ = LIVE.try_with(|live| {
        if let Some(bytes) = live.get() {
            live.set(Some(bytes + delta));
        }
    });
}

// SAFETY: every call forwards unchanged to `System`; the thread-local only
// records the size of each allocation the counting thread makes.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        track(layout.size() as i64);
        // SAFETY: the caller's valid layout, unchanged.
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        track(layout.size() as i64);
        // SAFETY: the caller's valid layout, unchanged.
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        track(size as i64 - layout.size() as i64);
        // SAFETY: the caller's allocation and layouts, unchanged.
        unsafe { System.realloc(ptr, layout, size) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        track(-(layout.size() as i64));
        // SAFETY: the caller's allocation and layout, unchanged.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Net bytes `f` leaves allocated on this thread.
fn net_bytes(f: impl FnOnce()) -> i64 {
    LIVE.with(|live| live.set(Some(0)));
    f();
    LIVE.with(|live| {
        live.replace(None)
            .expect("allocation counter was armed before the measured closure")
    })
}

const LUMBRIDGE: (i32, i32) = (400, 402);
const VARROCK: (i32, i32) = (402, 428);

/// The shared tables and map records of one unpacked snapshot.
struct Content {
    cache: Arc<Cache>,
    ifaces: Arc<Vec<Option<Box<IfType>>>>,
    ifaces_mut: Arc<Vec<Option<Arc<IfTypeMut>>>>,
    /// `map_index`: square id -> (land file, loc file).
    squares: HashMap<i32, (i32, i32)>,
    /// `maps.bin` records by file id.
    maps: HashMap<i32, Vec<u8>>,
}

static CONTENT: LazyLock<Option<Content>> = LazyLock::new(|| {
    let Ok(dir) = std::env::var("CLIENT_289_SNAPSHOT_DIR") else {
        eprintln!("SKIP region residency: CLIENT_289_SNAPSHOT_DIR is unset");
        return None;
    };
    Some(load_content(Path::new(&dir)))
});

/// The tests share process-wide model and region state and measure this
/// thread's allocations, so they run one at a time.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn content() -> Option<&'static Content> {
    CONTENT.as_ref()
}

fn load_content(dir: &Path) -> Content {
    let parent = dir.parent().expect("snapshot dir has a parent");
    client::unpack::load_snapshot_once(
        dir.to_str().expect("path is valid UTF-8"),
        parent.to_str().expect("path is valid UTF-8"),
    )
    .expect("load the snapshot's models and anims");
    client::graphics::Pix3D::init_colour_table(0.8);
    let loader = isolation::IsolatedClient::with_config_preserving_cache(
        ClientConfig {
            host: String::new(),
            port: 0,
            cache_dir: dir.display().to_string(),
            members: true,
            lowmem: false,
        },
        ClientRevision::R289,
        None,
    );
    assert!(!loader.error_loading, "snapshot config must load");
    let versionlist =
        JagFile::new(std::fs::read(dir.join("versionlist")).expect("file is readable"));
    let index = versionlist
        .read("map_index")
        .expect("versionlist map_index");
    let mut squares = HashMap::new();
    let mut buf = Packet::new(index);
    for _ in 0..buf.data().len() / 7 {
        let square = buf.g2();
        let land = buf.g2();
        let loc = buf.g2();
        buf.g1();
        squares.insert(square, (land, loc));
    }
    let bytes = std::fs::read(dir.join("maps.bin")).expect("file is readable");
    let mut maps = HashMap::new();
    let mut at = 0;
    while at < bytes.len() {
        let id = i32::from_le_bytes(
            bytes[at..at + 4]
                .try_into()
                .expect("slice has the expected fixed length"),
        );
        let len = u32::from_le_bytes(
            bytes[at + 4..at + 8]
                .try_into()
                .expect("slice has the expected fixed length"),
        ) as usize;
        maps.insert(id, bytes[at + 8..at + 8 + len].to_vec());
        at += 8 + len;
    }
    Content {
        cache: loader.cache.clone(),
        ifaces: loader.ifaces.clone(),
        ifaces_mut: Arc::new(loader.ifaces_mut.as_vec_snapshot()),
        squares,
        maps,
    }
}

/// A host-style client with the squares of `centre` parked, ready for
/// `check_scene`.
fn client(content: &Content, centre: (i32, i32), lowmem: bool, world: bool) -> Client {
    let mut c = Client::from_shared_with_revision(
        ClientConfig {
            host: String::new(),
            port: 0,
            cache_dir: String::new(),
            members: true,
            lowmem,
        },
        content.cache.clone(),
        content.ifaces.clone(),
        content.ifaces_mut.clone(),
        ClientRevision::R289,
    );
    c.set_render_world_wanted(world);
    c.ingame = true;
    c.awaiting_player_info = false;
    c.local_player = Some(ClientPlayer::at(52, 52));
    let (zx, zz) = centre;
    c.map_build_centre_zone_x = zx;
    c.map_build_centre_zone_z = zz;
    c.map_build_base_x = (zx - 6) * 8;
    c.map_build_base_z = (zz - 6) * 8;
    c.map_build_prev_base_x = c.map_build_base_x;
    c.map_build_prev_base_z = c.map_build_base_z;
    c.map_build_index.clear();
    c.map_build_ground_file.clear();
    c.map_build_location_file.clear();
    c.map_build_ground_data.clear();
    c.map_build_location_data.clear();
    for x in (zx - 6) / 8..=(zx + 6) / 8 {
        for z in (zz - 6) / 8..=(zz + 6) / 8 {
            let square = (x << 8) + z;
            let (land, loc) = content.squares.get(&square).copied().unwrap_or((-1, -1));
            c.map_build_index.push(square);
            c.map_build_ground_file.push(land);
            c.map_build_location_file.push(loc);
            c.map_build_ground_data
                .push(content.maps.get(&land).cloned().map(Arc::from));
            c.map_build_location_data
                .push(content.maps.get(&loc).cloned().map(Arc::from));
        }
    }
    c.scene_state = 1;
    assert_eq!(c.check_scene(), 0, "scene at {centre:?} must build offline");
    c
}

/// One tile layer's occupant as the 3D world holds it.
fn world_word(world: &World, level: i32, x: i32, z: i32, layer: i32) -> Option<LocWord> {
    let word = |typecode: i32, typecode2: i32| LocWord {
        typecode,
        info: typecode2 as u8,
    };
    match layer {
        LocLayer::WALL => world
            .get_wall(level, x, z)
            .map(|w| word(w.typecode, w.typecode2)),
        LocLayer::WALL_DECOR => world
            .get_decor(level, x, z)
            .map(|w| word(w.typecode, w.typecode2)),
        LocLayer::GROUND => world
            .get_scene(level, x, z)
            .map(|w| word(w.typecode, w.typecode2)),
        _ => world
            .get_gd(level, x, z)
            .map(|w| word(w.typecode, w.typecode2)),
    }
}

/// Every collision cell and tile layer that differs between a headless
/// client's answers and a world's. Each layer also checks `type_code2`.
fn mismatches(headless: &Client, world: &World, reference: &Client) -> (usize, usize) {
    assert!(headless.world().is_none());
    let mut collision = 0;
    for level in 0..4 {
        for x in 0..104 {
            for z in 0..104 {
                if headless.collision[level].flags[x][z] != reference.collision[level].flags[x][z] {
                    collision += 1;
                }
            }
        }
    }
    let mut locs = 0;
    for level in 0..4 {
        for x in 0..104 {
            for z in 0..104 {
                for layer in 0..4 {
                    let want = world_word(world, level, x, z, layer);
                    let got = headless.loc_word(level, x, z, layer);
                    let info_ok = want.is_none_or(|w| {
                        headless.type_code2(level, x, z, w.typecode)
                            == world.type_code2(level, x, z, w.typecode)
                    });
                    if want != got || !info_ok {
                        locs += 1;
                    }
                }
            }
        }
    }
    (collision, locs)
}

/// Deterministic loc changes over a scene's real locs: every third occupied
/// layer on level 0 (from the reference world) is deleted, and every other
/// one re-placed rotated, through `UPDATE_ZONE_PARTIAL_FOLLOWS` +
/// `LOC_DEL`/`LOC_ADD_CHANGE` and the client's change queue.
fn loc_changes(world: &World) -> Vec<(i32, i32, i32, i32, i32)> {
    let mut changes = Vec::new();
    let mut seen = 0;
    for x in 8..96 {
        for z in 8..96 {
            for layer in 0..4 {
                let Some(word) = world_word(world, 0, x, z, layer) else {
                    continue;
                };
                seen += 1;
                if seen % 3 != 0 || changes.len() >= 120 {
                    continue;
                }
                let info = i32::from(word.info);
                let (shape, angle) = (info & 0x1f, info >> 6);
                let id = if changes.len() % 2 == 0 {
                    -1
                } else {
                    (word.typecode >> 14) & 0x7fff
                };
                changes.push((x, z, shape, (angle + 1) & 3, id));
            }
        }
    }
    changes
}

fn dispatch(c: &mut Client, opcode: i32, bytes: &[u8]) {
    c.psize = bytes.len() as i32;
    let mut packet = Packet::new(bytes.to_vec());
    packet.set_frame_end(bytes.len());
    c.handle_packet(opcode, &mut packet);
}

fn apply(c: &mut Client, changes: &[(i32, i32, i32, i32, i32)]) {
    for &(x, z, shape, angle, id) in changes {
        dispatch(
            c,
            ServerProt289::UPDATE_ZONE_PARTIAL_FOLLOWS,
            &[(x & !7) as u8, (z & !7) as u8],
        );
        let pos = (((x & 7) << 4) | (z & 7)) as u8;
        let info = ((shape << 2) | angle) as u8;
        if id < 0 {
            dispatch(c, ServerProt289::ZONE_LOC_DEL, &[pos, info]);
        } else {
            dispatch(
                c,
                ServerProt289::ZONE_LOC_ADD_CHANGE,
                &[pos, info, (id >> 8) as u8, id as u8],
            );
        }
    }
    // Queued changes apply on the next game loop passes.
    for _ in 0..3 {
        c.game_loop();
    }
}

#[test]
fn headless_scene_matches_world_scene_before_and_after_loc_changes() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Some(content) = content() else {
        return;
    };
    let mut report = Vec::new();
    for (name, centre) in [("lumbridge", LUMBRIDGE), ("varrock", VARROCK)] {
        for lowmem in [false, true] {
            let mut reference = client(content, centre, lowmem, true);
            let mut headless = client(content, centre, lowmem, false);
            let world = reference.world().expect("standalone client keeps a world");
            let changes = loc_changes(world);
            assert!(changes.len() >= 40, "{name}: too few locs to change");
            let before = mismatches(&headless, reference.world().unwrap(), &reference);
            apply(&mut reference, &changes);
            apply(&mut headless, &changes);
            assert!(
                !headless.loc_overlay().is_empty(),
                "{name}: changes reached the overlay"
            );
            let after = mismatches(&headless, reference.world().unwrap(), &reference);

            // Hydrate the headless client's world and compare it to the
            // reference world tile layer by tile layer.
            headless.set_render_world_wanted(true);
            let hydrated = headless.world().expect("hydrated").to_owned_snapshot();
            headless.set_render_world_wanted(false);
            let mut hydration = 0;
            for level in 0..4 {
                for x in 0..104 {
                    for z in 0..104 {
                        for layer in 0..4 {
                            let got = hydrated.get(&(level, x, z, layer)).copied();
                            let want = world_word(reference.world().unwrap(), level, x, z, layer);
                            if got != want {
                                if hydration < 8 {
                                    eprintln!(
                                        "HYDRATE-DIFF {name} lowmem={lowmem} ({level},{x},{z}) \
                                         layer={layer} hydrated={got:?} reference={want:?}"
                                    );
                                }
                                hydration += 1;
                            }
                        }
                    }
                }
            }
            report.push(format!(
                "{name} lowmem={lowmem} changes={} collision_cells=43264 loc_layers=173056 \
                 before=({}, {}) after=({}, {}) hydrated_layer_mismatches={hydration}",
                changes.len(),
                before.0,
                before.1,
                after.0,
                after.1
            ));
            assert_eq!(before, (0, 0), "{name} lowmem={lowmem}: built scene");
            assert_eq!(after, (0, 0), "{name} lowmem={lowmem}: after loc changes");
            assert_eq!(hydration, 0, "{name} lowmem={lowmem}: hydrated world");
        }
    }
    for line in report {
        println!("PARITY {line}");
    }
}

/// The loc layers of a world, keyed `(level, x, z, layer)`.
trait WorldSnapshot {
    fn to_owned_snapshot(&self) -> HashMap<(i32, i32, i32, i32), LocWord>;
}

impl WorldSnapshot for World {
    fn to_owned_snapshot(&self) -> HashMap<(i32, i32, i32, i32), LocWord> {
        let mut out = HashMap::new();
        for level in 0..4 {
            for x in 0..104 {
                for z in 0..104 {
                    for layer in 0..4 {
                        if let Some(word) = world_word(self, level, x, z, layer) {
                            out.insert((level, x, z, layer), word);
                        }
                    }
                }
            }
        }
        out
    }
}

#[test]
fn second_bot_in_a_region_shares_its_base_and_focus_flips_leak_nothing() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Some(content) = content() else {
        return;
    };
    let first = client(content, LUMBRIDGE, true, false);
    let mut second = None;
    let second_bot = net_bytes(|| second = Some(client(content, LUMBRIDGE, true, false)));
    let mut second = second.unwrap();
    assert!(
        Arc::ptr_eq(first.region(), second.region()),
        "one shared base"
    );
    for level in 0..4 {
        assert!(Arc::ptr_eq(
            &first.collision[level],
            &second.collision[level]
        ));
    }
    assert!(second.world().is_none());

    // Warm process-wide model state with one flip, then ten more must
    // return to the same live bytes.
    second.set_render_world_wanted(true);
    second.set_render_world_wanted(false);
    let mut samples = Vec::with_capacity(10);
    let leaked = net_bytes(|| {
        for _ in 0..10 {
            let started = Instant::now();
            second.set_render_world_wanted(true);
            samples.push(started.elapsed());
            assert!(second.world().is_some());
            second.set_render_world_wanted(false);
        }
    });
    samples.sort();
    println!(
        "RESIDENCY client_inline_bytes={} second_bot_net_bytes={second_bot} \
         focus_flip_leak_bytes={leaked} \
         hydrate_median_us={} hydrate_max_us={}",
        std::mem::size_of::<Client>(),
        samples[samples.len() / 2].as_micros(),
        samples[samples.len() - 1].as_micros()
    );
    assert_eq!(leaked, 0, "ten focus flips must leave no live bytes behind");
    // The second bot's own heap: the client struct and its tables, no
    // scene graph. Parked squares stay without a prepared map archive.
    let parked: usize = second
        .map_build_ground_data
        .iter()
        .chain(&second.map_build_location_data)
        .flatten()
        .map(|bytes| bytes.len())
        .sum();
    assert!(
        (second_bot as usize).saturating_sub(parked) <= 960 * 1024,
        "second headless bot net heap {second_bot} B (parked squares {parked} B)"
    );
}

/// A headless bot ticks its projectiles and map spotanims every cycle without
/// ever building a 3D `World`.
#[test]
fn headless_hosted_animations_advance_without_hydrating_the_world() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Some(content) = content() else {
        return;
    };
    let mut c = client(content, LUMBRIDGE, true, false);
    assert_eq!(c.scene_state, 2);
    assert!(c.world().is_none() && !c.draw);

    // A spotanim whose first frame outlasts one tick, so one cycle moves
    // its clock without completing (and unlinking) it.
    let spot = (0..content.cache.spots.len())
        .find(|&id| {
            content.cache.spot(id).seq.is_some_and(|seq| {
                let seq = content.cache.seq(seq);
                seq.num_frames > 1 && seq.get_delay(0) >= 2
            })
        })
        .expect("snapshot has a multi-frame spotanim") as i32;
    let (level, cycle) = (c.minusedlevel, c.loop_cycle);
    let mut proj = ClientProj::new(
        0,
        level,
        ProjLaunch {
            src_x: 3328,
            h1: 0,
            src_z: 3328,
            t1: cycle,
            t2: cycle + 30,
            angle: 0,
            startpos: 0,
            target: 0,
            h2: 0,
        },
    );
    proj.mobile = true;
    proj.velocity_x = 2.0;
    proj.velocity_z = -3.0;
    c.projectiles.push(proj);
    c.spotanims.push(MapSpotAnim::new(MapSpotAnimSpec {
        id: spot,
        level,
        x: 3392,
        z: 3392,
        y: 0,
        cycle,
        delay: 0,
    }));

    c.advance_hosted_animations(false);

    let proj = c.projectiles.head().expect("projectile still in flight");
    assert_eq!((proj.x, proj.z), (2.0, -3.0), "one tick of flight");
    let anim = c.spotanims.head().expect("spotanim still playing");
    assert_eq!(anim.anim_cycle, 1, "one tick of animation");
    assert!(
        c.world().is_none(),
        "ticking effects must not build a World"
    );
}

/// A bot that gains a head after its scene was built unheaded has no `World`
/// when the first frame's minimap pass reads one.
#[test]
fn first_headed_frame_of_a_headless_scene_hydrates_before_the_minimap() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Some(content) = content() else {
        return;
    };
    let mut c = client(content, LUMBRIDGE, true, false);
    assert_eq!(c.scene_state, 2);
    c.set_draw(false);
    assert!(c.world().is_none());
    assert_ne!(c.minimap_level, c.minusedlevel);

    c.set_draw(true);
    let mut renderer = Renderer::new(true);
    renderer.mainredraw(&mut c);

    assert!(c.world().is_some(), "the frame hydrated the World");
    assert_eq!(
        c.minimap_level, c.minusedlevel,
        "the minimap composed for the current level"
    );
}

#[test]
#[cfg_attr(debug_assertions, ignore = "hydration timing needs an optimized build")]
fn world_hydration_stays_under_eight_milliseconds() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let Some(content) = content() else {
        return;
    };
    let mut report = Vec::new();
    for (name, centre) in [("lumbridge", LUMBRIDGE), ("varrock", VARROCK)] {
        for lowmem in [true, false] {
            let mut c = client(content, centre, lowmem, false);
            c.set_draw(true);
            let mut samples = Vec::new();
            for _ in 0..20 {
                let started = Instant::now();
                c.set_render_world_wanted(true);
                samples.push(started.elapsed().as_secs_f64() * 1e3);
                c.set_render_world_wanted(false);
            }
            samples.sort_by(f64::total_cmp);
            let median = samples[samples.len() / 2];
            let p95 = samples[samples.len() * 95 / 100];
            report.push(format!(
                "{name} lowmem={lowmem} median_ms={median:.3} p95_ms={p95:.3}"
            ));
            assert!(
                median < 8.0,
                "{name} lowmem={lowmem}: hydration median {median:.3} ms"
            );
        }
    }
    for line in report {
        println!("HYDRATE {line}");
    }
}
