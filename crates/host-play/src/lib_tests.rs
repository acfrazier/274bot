use super::*;
use client::config::if_type::ComponentType;
use client::config::{IfType, IfTypeMut};
use nav_planner::bank_fetch::BankRows;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn test_cache_mut(client: &mut Client) -> &mut client::config::Cache {
    api::snapshot::clear_client_adapter_cache_for_tests(&client.cache);
    Arc::get_mut(&mut client.cache)
        .expect("test cache is unique after clearing its adapter weak ref")
}

fn test_route_scope(incarnation: u64) -> api::identity::Scope {
    api::identity::Scope::Slot(
        api::identity::SlotKey::from_incarnation(incarnation).expect("nonzero test incarnation"),
    )
}
fn next_test_incarnation() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn next_test_route_scope() -> api::identity::Scope {
    test_route_scope(next_test_incarnation())
}

fn bind_test_route_scope(navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>, name: &str) {
    navs.lock()
        .unwrap()
        .entry(name.to_owned())
        .or_default()
        .work_scope = Some(next_test_route_scope());
}

fn wait_for_route_work(
    navs: &Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    name: &str,
    mut ready: impl FnMut(&NavBot) -> bool,
) -> bool {
    wait_until(60_000, || {
        crate::script_runtime::pump_route_work(navs, name);
        navs.lock().unwrap().get(name).is_some_and(&mut ready)
    })
}

use std::thread;

use client::client::ClientConfig;
use client::config::Cache;
use client::io::{Packet, ServerProt};
use nav_planner::tile::Tile;
use nav_planner::transport::{
    TransportEdge, TransportGraphBuilder as TransportGraph, TransportKind,
};

// --- Task 5: per-uid compiled scripts ---

/// A client seeded for the shim interact dispatch: ingame with a ready
/// scene at base (3200, 3200), the player at scene (5, 5), a Bank
/// booth loc at scene (5, 6) whose def's second op is `Use-quickly`,
/// an open bank (main modal 600 wrapping withdraw component 601
/// holding Bones × 20 with a `Withdraw 1` op) and its deposit side
/// modal (700 wrapping 701 holding Bones × 3 with a `Deposit All` op).
fn bank_client() -> Client {
    use client::client::ClientPlayer;
    use client::config::{LocType, ObjType};
    // A real (loopback) stream so the snapshot passes `Interactions`'
    // attached precondition, like the nav-client fixture.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let stream = client::io::ClientStream::connect(&addr.ip().to_string(), addr.port()).unwrap();
    std::mem::forget(listener);
    let mut c = prepare_client(
        ClientConfig {
            host: "127.0.0.1".into(),
            port: 1,
            cache_dir: String::new(),
            members: true,
            lowmem: true,
        },
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    c.stream = Some(stream);
    c.ingame = true;
    c.scene_state = 2;
    c.map_build_base_x = 3200;
    c.map_build_base_z = 3200;
    c.minusedlevel = 0;
    c.local_player = Some(ClientPlayer::at(5, 5));
    {
        let cache = Arc::get_mut(&mut c.cache).expect("sole cache owner");
        cache.objs.resize(3, ObjType::default());
        cache.objs[1].id = 1;
        cache.objs[1].name = "Bones".into();
        cache.objs[2].id = 2;
        cache.objs[2].name = "Lobster".into();
        cache
            .locs
            .extend((0..(2214usize.saturating_sub(cache.locs.len()))).map(|_| LocType::default()));
        cache.locs[2213].id = 2213;
        cache.locs[2213].name = "Bank booth".into();
        cache.locs[2213].op = vec![None, Some("Use-quickly".into()), None, None, None];
    }
    // The booth: a wall at scene (5, 6) whose typecode encodes loc 2213.
    // typecode2 is the snapshot loc `info` byte: shape lives in the low
    // 5 bits. OpenBooth readiness (`loc_approach::can_operate_from`) only
    // models footprint shapes 10/11/22 — a 0 shape is not operable, so
    // the fixture must plant shape 10 (same contract as api interact booth
    // fixtures and script_snapshot_fb_projects_authoritative_bank_approach).
    let booth_typecode = 0x4000_0000 + (2213 << 14) + 1 + (2 << 7);
    c.world
        .set_wall(0, 5, 6, 0, 0, 0, booth_typecode, 10, 0, 0, 0, 0);
    // Bank: main modal 600 wrapping the withdraw component 601
    // (Bones × 20, ops `[Withdraw 1, ...]`).
    c.main_modal_id = 600;
    c.set_iface(
        600,
        IfType {
            id: 600,
            layer_id: 600,
            r#type: ComponentType::TYPE_LAYER,
            children: Some(vec![601]),
            ..Default::default()
        },
    );
    c.set_iface(
        601,
        IfType {
            id: 601,
            layer_id: 600,
            r#type: ComponentType::TYPE_INV,
            iop: [
                Some("Withdraw 1".into()),
                Some("Withdraw 5".into()),
                Some("Withdraw 10".into()),
                Some("Withdraw All".into()),
                Some("Withdraw X".into()),
            ],
            ..Default::default()
        },
    );
    c.set_iface_mut(
        601,
        IfTypeMut {
            link_obj_type: Some(vec![2, 0]),
            link_obj_number: Some(vec![20, 0]),
            ..Default::default()
        },
    );
    // Deposit side modal: 700 wrapping 701 (Bones × 3, `Deposit All`).
    c.side_modal_id = 700;
    c.set_iface(
        700,
        IfType {
            id: 700,
            layer_id: 700,
            r#type: ComponentType::TYPE_LAYER,
            children: Some(vec![701]),
            ..Default::default()
        },
    );
    c.set_iface(
        701,
        IfType {
            id: 701,
            layer_id: 700,
            r#type: ComponentType::TYPE_INV,
            iop: [Some("Deposit All".into()), None, None, None, None],
            ..Default::default()
        },
    );
    c.set_iface_mut(
        701,
        IfTypeMut {
            link_obj_type: Some(vec![2, 0]),
            link_obj_number: Some(vec![3, 0]),
            ..Default::default()
        },
    );
    for prot in [
        ServerProt::IF_OPENMAIN,
        ServerProt::IF_OPENCHAT,
        ServerProt::UPDATE_INV_FULL,
        ServerProt::REBUILD_NORMAL,
        ServerProt::PLAYER_INFO,
    ] {
        c.bump_gens(prot);
    }
    c
}

#[test]
fn dispatch_held_op_uses_exact_iop_position_and_refuses_holes() {
    let mut c = bank_fetch_client();
    Arc::get_mut(&mut c.cache)
        .expect("the fixture owns its cache")
        .objs[1]
        .iop = [Some("Bury".into()), Some("Study".into()), None, None, None];
    let mut snapshot = GameSnapshot::new();
    snapshot.rebuild(&c);
    let names = api::obj_names::ObjNames::from_objs(&c.cache.objs);
    let cached = Some(Arc::clone(&c.cache));
    let (navs, world) = empty_nav();

    let before = c.out.pos;
    assert!(crate::script_runtime::dispatch_script_interact_cached(
        &mut c,
        &snapshot,
        Some(&names),
        Some((3205, 3205, 0)),
        crate::script_runtime::CachedSlot {
            navs: &navs,
            world: &world,
            state: None,
            bank: None,
            name: "alice",
            cache: cached.clone(),
            obj_names_arc: None,
        },
        vec![script::interact::InteractReq::HeldOp {
            item_id: 1,
            slot: 0,
            operation: 2,
        }],
    ));
    let packet = &c.out.data()[before..c.out.pos];
    assert_eq!(packet.len(), 7);
    assert_eq!(packet[0], client::io::ClientProt::OPHELD2.id as u8);
    assert_eq!(u16::from_be_bytes([packet[1], packet[2]]), 1);
    assert_eq!(u16::from_be_bytes([packet[3], packet[4]]), 0);
    assert_eq!(u16::from_be_bytes([packet[5], packet[6]]), 500);

    let before = c.out.pos;
    for request in [
        script::interact::InteractReq::HeldOp {
            item_id: 1,
            slot: 0,
            operation: 3,
        },
        script::interact::InteractReq::HeldOp {
            item_id: 1,
            slot: 0,
            operation: 5,
        },
        script::interact::InteractReq::HeldOp {
            item_id: 1,
            slot: 0,
            operation: 6,
        },
        script::interact::InteractReq::HeldOp {
            item_id: 1,
            slot: 1,
            operation: 1,
        },
        script::interact::InteractReq::HeldOp {
            item_id: 2,
            slot: 0,
            operation: 1,
        },
    ] {
        assert!(!crate::script_runtime::dispatch_script_interact_cached(
            &mut c,
            &snapshot,
            Some(&names),
            Some((3205, 3205, 0)),
            crate::script_runtime::CachedSlot {
                navs: &navs,
                world: &world,
                state: None,
                bank: None,
                name: "alice",
                cache: cached.clone(),
                obj_names_arc: None,
            },
            vec![request],
        ));
    }
    assert!(!crate::script_runtime::dispatch_script_interact_cached(
        &mut c,
        &snapshot,
        Some(&names),
        Some((3205, 3205, 0)),
        crate::script_runtime::CachedSlot {
            navs: &navs,
            world: &world,
            state: None,
            bank: None,
            name: "alice",
            cache: None,
            obj_names_arc: None,
        },
        vec![script::interact::InteractReq::HeldOp {
            item_id: 1,
            slot: 0,
            operation: 1,
        }],
    ));
    assert_eq!(c.out.pos, before, "empty or stale slots send no packet");
}

/// The BankBudget session fixture: [`bank_client`] plus a junk
/// inventory (Bones × 3 on side tab 3), the bank's obj 2 renamed
/// "Knife", and the bank's withdraw component holding the knife
/// (stored 3 = obj 2) — the worn-req item the session must fetch.
fn bank_fetch_client() -> Client {
    let mut c = bank_client();
    {
        let cache = Arc::get_mut(&mut c.cache).expect("sole cache owner");
        cache.objs[2].name = "Knife".into();
    }
    c.side_icon[3] = 500;
    c.set_iface(
        500,
        IfType {
            id: 500,
            r#type: ComponentType::TYPE_INV,
            obj_ops: true,
            ..Default::default()
        },
    );
    c.set_iface_mut(
        500,
        IfTypeMut {
            link_obj_type: Some(vec![2, 0]), // stored 2 = obj 1 (Bones)
            link_obj_number: Some(vec![3, 0]),
            ..Default::default()
        },
    );
    // The bank's withdraw component (601) holds the knife, not Bones.
    c.set_iface_mut(
        601,
        IfTypeMut {
            link_obj_type: Some(vec![3, 0]), // stored 3 = obj 2 (Knife)
            link_obj_number: Some(vec![20, 0]),
            ..Default::default()
        },
    );
    c.bump_gens(ServerProt::IF_OPENMAIN);
    let mut full = Packet::new(vec![2, 89, 2, 0, 3, 20, 0, 0, 0]);
    c.handle_packet(ServerProt::UPDATE_INV_FULL, &mut full);
    c
}

/// A 5×5 world walled between x=1 and x=2, crossed only by a door
/// gated on wearing a knife (obj `knife_id`), with a bank booth
/// stand at (0, 4).
fn knife_nav_world_with_target(knife_id: i32, solid_target: bool) -> NavWorld {
    let mut flags = vec![0u32; 25];
    if solid_target {
        flags[4 * 5 + 4] |= client::dash3d::CollisionFlag::SQ_BLOCKED as u32;
    }
    for z in 0..5 {
        flags[z * 5 + 1] |= client::dash3d::CollisionFlag::W_E as u32;
        flags[z * 5 + 2] |= client::dash3d::CollisionFlag::W_W as u32;
    }
    let edge = TransportEdge {
        extra: None,
        takeoff: None,
        worn_all_req: Vec::new(),
        forbidden_held: Vec::new(),
        forbidden_worn: Vec::new(),
        kind: TransportKind::Door,
        player_delta: None,
        at: WorldTile {
            x: 1,
            z: 2,
            level: 0,
        },
        to: WorldTile {
            x: 2,
            z: 2,
            level: 0,
        },
        loc_id: 2882,
        option: 1,
        ticks: 2,
        dir: None,
        open_loc_id: None,
        skill_req: vec![],
        item_req: vec![],
        consumed_req: vec![],
        item_returns: vec![],
        quest_req: vec![],
        varp_req: vec![],
        worn_req: vec![knife_id],
        members_req: false,
        wildy_cap: None,
        quest_gates: None,
    };
    let mut graph = TransportGraph::default();
    graph.at.entry(edge.at).or_default().push(0);
    graph.edges.push(edge);
    let (walk, blocked) = nav_planner::collision::pack_walk(&flags);
    NavWorld::from_parts(
        nav_planner::collision::WorldCollision {
            origin: WorldTile {
                x: 0,
                z: 0,
                level: 0,
            },
            width: 5,
            height: 5,
            walk,
            blocked,
            flags: None,
        },
        graph.build(),
        vec![nav_planner::pack::BankStand {
            name: "Bank booth".into(),
            tile: WorldTile {
                x: 0,
                z: 4,
                level: 0,
            },
            access: nav_planner::pack::BankAccess::Booth { op: 2 },
        }],
    )
}

fn knife_nav_world(knife_id: i32) -> NavWorld {
    knife_nav_world_with_target(knife_id, false)
}

/// Empty nav rig for observe tests that never touch `ctx.walk`: no
/// nav bots and no nav world (the walk hook would refuse anyway).
type EmptyNav = (
    Arc<crate::SharedMutex<HashMap<String, NavBot>>>,
    Option<Arc<NavWorld>>,
);
fn empty_nav() -> EmptyNav {
    (Arc::new(crate::SharedMutex::new(HashMap::new())), None)
}

/// Poll `cond` for up to `ms` milliseconds, sleeping briefly between checks.
fn wait_until(ms: u64, mut cond: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < deadline {
        if cond() {
            return true;
        }
        thread::sleep(Duration::from_millis(1));
    }
    cond()
}

// --- Task 5: guardian hold + knock plumbing over `host::Guardian` ---

/// Minimal outbound sink: the recording driver never writes packets.
#[derive(Default)]
struct Sink;

impl api::prot::Out for Sink {
    fn p1_enc(&mut self, _opcode: i32) {}
    fn p1(&mut self, _value: i32) {}
    fn p2(&mut self, _value: i32) {}
    fn p4(&mut self, _value: i32) {}
    fn pjstr(&mut self, _s: &str) {}
}

/// A connected, ingame, scene-ready client on build base (0,0): world
/// tiles equal scene tiles, so `find`/`follow` and the pump's `here`
/// agree, and the snapshot passes `Interactions`' attached/ingame/
/// scene preconditions (the scenario runner's follow client does the
/// same).
pub(super) fn nav_client() -> Client {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let stream = client::io::ClientStream::connect(&addr.ip().to_string(), addr.port()).unwrap();
    // Keep the listener alive so the connect stays established.
    std::mem::forget(listener);
    let mut c = prepare_client(
        ClientConfig {
            host: "127.0.0.1".into(),
            port: 1,
            cache_dir: String::new(),
            members: true,
            lowmem: true,
        },
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    c.stream = Some(stream);
    c.ingame = true;
    c.scene_state = 2;
    c
}

/// Rebuild the slot's nav snapshot with the player at scene/world
/// `(x, z)` (the body has no level decode, so level stays 0).
pub(super) fn nav_snapshot_at(c: &mut Client, snap: &mut GameSnapshot, x: i32, z: i32) {
    c.local_player = Some(client::dash3d::ClientPlayer::at(x, z));
    c.bump_gens(client::io::ServerProt::PLAYER_INFO);
    c.bump_gens(client::io::ServerProt::REBUILD_NORMAL);
    snap.rebuild(c);
}

pub(super) fn plant_nav_footprint_loc(
    client: &mut Client,
    x: i32,
    z: i32,
    width: i32,
    length: i32,
) {
    use client::config::LocType;

    let cache = test_cache_mut(client);
    let id = cache.locs.len() as i32;
    cache.locs.push(LocType {
        id,
        name: "Bank booth".into(),
        width,
        length,
        op: vec![
            Some("Use".into()),
            Some("Use-quickly".into()),
            None,
            None,
            None,
        ],
        ..LocType::default()
    });
    let typecode = 0x4000_0000 + (id << 14) + x + (z << 7);
    client
        .world
        .set_wall(0, x, z, 0, 0, 0, typecode, 10, 0, 0, 0, 0);
}

#[path = "bank_fetch_memory_tests.rs"]
mod bank_fetch_memory;
#[path = "bank_memory_borrow_tests.rs"]
mod bank_memory_borrow;
