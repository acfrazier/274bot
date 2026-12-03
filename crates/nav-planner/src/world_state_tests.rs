use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::*;
use crate::router::{find_with, FindOptions, Leg};
use crate::transport::{EdgeFacts, TransportEdge, TransportKind};
use api::snapshot::{GameSnapshot, WorldTile};
#[expect(
    clippy::disallowed_types,
    reason = "world-state snapshot tests need a cache-less client fixture, not a production action capability"
)]
use client::client::{Client, ClientConfig};
use client::config::if_type::{ComponentType, IfType, IfTypeMut};
use client::config::varp_type::VarpType;
use client::io::ServerProt;

/// A cache-less client: `Cache::default()`, no network, no ifaces.
/// Everything the snapshot families need is planted by hand. The
/// cache dir is a unique scratch dir — a real cache (e.g. stray
/// `config`/`interface` jags under `/tmp`) would seed real ifaces
/// and break the first-`TYPE_INV` reads.
#[expect(
    clippy::disallowed_types,
    clippy::disallowed_methods,
    reason = "world-state tests construct a real client; production nav must not use it"
)]
fn client() -> Client {
    let cache_dir = std::env::temp_dir().join(format!(
        "274bot-nav-worldstate-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    Client::new(ClientConfig {
        host: "127.0.0.1".into(),
        port: 43594,
        cache_dir: cache_dir.to_str().unwrap().into(),
        members: true,
        lowmem: false,
    })
}

/// A toll-shaped edge: an Al Kharid border-gate crossing that costs
/// 10 coins, plus one requirement of each other kind so the gating
/// test covers all five vectors.
fn gated_edge() -> TransportEdge {
    TransportEdge {
        extra: None,
        takeoff: None,
        worn_all_req: Vec::new(),
        forbidden_held: Vec::new(),
        forbidden_worn: Vec::new(),
        kind: TransportKind::Door,
        player_delta: None,
        at: WorldTile {
            x: 3268,
            z: 3227,
            level: 0,
        },
        to: WorldTile {
            x: 3269,
            z: 3227,
            level: 0,
        },
        loc_id: 2882,
        option: 1,
        ticks: 1,
        dir: None,
        open_loc_id: None,
        skill_req: vec![(6, 25)], // Magic 25 (spell teleports)
        item_req: vec![],
        consumed_req: vec![(995, 10)], // the 10-coin toll
        item_returns: vec![],
        quest_req: vec!["Rune Mysteries".to_string()],
        varp_req: vec![(150, 160)], // Grand Tree complete
        worn_req: vec![1712],       // a charged glory
        members_req: false,
        wildy_cap: None,
        quest_gates: None,
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "the cache-less client fixture supplies quest-journal data for snapshot conversion"
)]
#[test]
fn completed_prince_ali_rescue_waives_only_the_real_alkharid_toll() {
    let Some(world) = crate::world::NavWorld::load_default_pack_or_skip() else {
        return;
    };
    let at = WorldTile {
        x: 3268,
        z: 3227,
        level: 0,
    };
    let toll = world
        .graph
        .edges()
        .find(|e| {
            e.loc_id() == 2882 && e.at() == at && e.to() != at && e.consumed_req() == [(995, 10)]
        })
        .expect("real pack contains the paid Al Kharid toll crossing");
    let free = world
        .graph
        .edges()
        .find(|e| {
            e.loc_id() == 2882 && e.at() == at && e.to() == toll.to() && e.consumed_req().is_empty()
        })
        .expect("real pack contains the quest-waived crossing alongside the paid one");
    assert!(free.quest_req().iter().eq(["Prince Ali Rescue"]));
    assert!(
        free.varp_req().is_empty(),
        "princequest is not transmitted live"
    );
    let unpaid = WorldState::empty();
    assert!(!unpaid.allows(toll));
    assert!(!unpaid.allows(free), "an unknown quest still needs coins");
    let injected_varp = WorldState {
        varps: HashMap::from([(273, 110)]),
        ..WorldState::empty()
    };
    assert!(
        !injected_varp.allows(free),
        "a fabricated non-transmitted varp cannot waive the toll"
    );
    let short = WorldState {
        varps: HashMap::from([(273, 100)]),
        inv: HashMap::from([(995, 9)]),
        ..WorldState::empty()
    };
    assert!(!short.allows(free));
    assert!(!short.allows(toll));
    // The quest journal is the fact the live client carries: a green
    // quest-list component becomes a snapshot quest state without varps.
    let mut c = client();
    c.side_icon[2] = 700;
    c.set_iface(
        700,
        IfType {
            children: Some(vec![701]),
            ..Default::default()
        },
    );
    c.set_iface(
        701,
        IfType {
            r#type: ComponentType::TYPE_TEXT,
            ..Default::default()
        },
    );
    c.set_iface_mut(
        701,
        IfTypeMut {
            text: free.quest_req().iter().next().unwrap().to_owned(),
            colour: QUEST_COMPLETE_COLOUR,
            ..Default::default()
        },
    );
    c.bump_gens(ServerProt::IF_OPENMAIN);
    let mut snapshot = GameSnapshot::new();
    assert!(snapshot.rebuild(&c));
    let completed = WorldState::from_snapshot(&snapshot);
    assert!(completed.varps.is_empty());
    assert!(completed.quests.contains("Prince Ali Rescue"));
    assert!(
        !completed.allows(toll),
        "the paid edge always requires coins"
    );
    assert!(
        completed.allows(free),
        "the live journal fact enables the free alternative"
    );
    let paid = WorldState {
        inv: HashMap::from([(995, 10)]),
        ..WorldState::empty()
    };
    assert!(paid.allows(toll));
    assert!(!paid.allows(free));
    let south_gate = world
        .graph
        .edges()
        .find(|edge| {
            edge.loc_id() == 2883
                && edge.consumed_req().is_empty()
                && edge.quest_req().iter().eq(free.quest_req().iter())
        })
        .expect("other Al Kharid toll gate also has a quest-waived crossing");
    assert!(!unpaid.allows(south_gate));
    assert!(completed.allows(south_gate));
    // Isolate the real packed edge in a sealed two-side corridor so an
    // unrelated long-world detour cannot count as crossing this toll gate.
    let mut flags = vec![0u32; 4 * 5 * 5];
    for z in 0..5 {
        flags[z * 5 + 2] = crate::collision::SQ_BLOCKED;
    }
    let (walk, blocked) = crate::collision::pack_walk(&flags);
    let collision = crate::collision::WorldCollision {
        origin: WorldTile {
            x: 3266,
            z: 3225,
            level: 0,
        },
        width: 5,
        height: 5,
        walk,
        blocked,
        flags: None,
    };
    let graph = crate::transport::TransportGraphBuilder {
        edges: vec![free.to_owned(), toll.to_owned()],
        ..Default::default()
    }
    .build_indexed(&collision);
    let from = WorldTile {
        x: 2 * at.x - toll.to().x,
        z: 2 * at.z - toll.to().z,
        level: at.level,
    };
    let to = toll.to();
    let route = find_with(
        &collision,
        &graph,
        from,
        to,
        FindOptions::default(),
        &completed,
    )
    .expect("quest journal admits the toll route with no coins");
    assert!(route
        .legs
        .iter()
        .any(|leg| matches!(leg, Leg::Transport { edge } if edge.consumed_req().is_empty() && edge.quest_req().iter().eq(free.quest_req().iter()))));
    assert!(
        find_with(
            &collision,
            &graph,
            from,
            to,
            FindOptions::default(),
            &unpaid
        )
        .is_err(),
        "without quest and coins the gate cannot be crossed"
    );
    assert!(
        find_with(&collision, &graph, from, to, FindOptions::default(), &short).is_err(),
        "neither nine coins nor an untransmitted varp admits a crossing"
    );
    assert!(
        find_with(&collision, &graph, from, to, FindOptions::default(), &paid).is_ok(),
        "ten coins still admit the paid alternative"
    );
    assert_eq!(
        crate::router::find_missing_item_reqs(
            &collision,
            &graph,
            from,
            to,
            FindOptions::default(),
            &unpaid
        ),
        Some(vec![crate::router::MissingReq::Carry {
            id: 995,
            count: 10
        }])
    );
    assert_eq!(
        crate::router::find_missing_item_reqs(
            &collision,
            &graph,
            from,
            to,
            FindOptions::default(),
            &short
        ),
        Some(vec![crate::router::MissingReq::Carry {
            id: 995,
            count: 10
        }])
    );
    assert_eq!(
        crate::router::find_missing_item_reqs(
            &collision,
            &graph,
            from,
            to,
            FindOptions::default(),
            &completed
        ),
        Some(vec![]),
        "bank-fetch diagnosis must not request waived toll coins"
    );
    let mut other = toll.to_owned();
    other.loc_id = 4031;
    assert!(
        !completed.allows(&other),
        "quest must not waive another gate's coins"
    );
}

/// `allows` passes only when every requirement kind is satisfied;
/// each missing or short fact fails the edge on its own.
#[test]
fn allows_requires_every_req_kind() {
    let e = gated_edge();
    let mut s = WorldState {
        inv: HashMap::from([(995, 10)]),
        worn: HashSet::from([1712]),
        allow_fetchable_worn: false,
        inventory_ready: true,
        equipment_ready: true,
        stats: HashMap::from([(6, 25)]),
        varps: HashMap::from([(150, 160)]),
        quests: HashSet::from(["Rune Mysteries".to_string()]),
        map_members: false,
        quest_evidence: None,
        establishable: None,
        combat_level: None,
        loc_state: None,
    };
    assert!(s.allows(&e), "all facts present");
    // One missing fact at a time, each failing closed.
    s.inv.remove(&995);
    assert!(!s.allows(&e), "no coins -> toll edge refused");
    s.inv.insert(995, 9);
    assert!(!s.allows(&e), "9 coins < 10 -> still refused");
    s.inv.insert(995, 10);
    s.worn.clear();
    assert!(!s.allows(&e), "nothing worn -> refused");
    s.worn.insert(1712);
    s.stats.clear();
    assert!(!s.allows(&e), "no stats -> refused");
    s.stats.insert(6, 24);
    assert!(!s.allows(&e), "Magic 24 < 25 -> refused");
    s.stats.insert(6, 25);
    s.varps.clear();
    assert!(!s.allows(&e), "no varps -> refused");
    s.varps.insert(150, 159);
    assert!(!s.allows(&e), "varp 159 < 160 -> refused");
    s.varps.insert(150, 160);
    s.quests.clear();
    assert!(!s.allows(&e), "quest not done -> refused");
    s.quests.insert("Rune Mysteries".to_string());
    assert!(s.allows(&e), "all facts back -> passes");
}

/// A stage gate is decided by resolved evidence only: the snapshot's varp
/// sitting on the window's value, or a green quest row, never opens it,
/// and the carry/worn-relaxed gate keeps it strict. Proven evidence
/// opens it alongside every snapshot requirement the edge still has.
#[test]
fn stage_gates_open_on_evidence_never_on_snapshot_facts() {
    use crate::quest_gates::QuestGates;
    use crate::test_support::{range, tbwt_evidence, window};

    let mut e = gated_edge();
    e.quest_gates = Some(QuestGates::new([window("tbwt", "tbwt_main", Some(3), Some(3))]).unwrap());
    let snapshot_only = WorldState {
        inv: HashMap::from([(995, 10)]),
        worn: HashSet::from([1712]),
        stats: HashMap::from([(6, 25)]),
        varps: HashMap::from([(150, 160), (320, 3)]),
        quests: HashSet::from(["Rune Mysteries".to_string(), "Tribal Totem".to_string()]),
        ..WorldState::empty()
    };
    assert_eq!(snapshot_only.quest_gates(&e), api::selected::Truth::Unknown);
    assert!(!snapshot_only.allows(&e));
    assert!(!snapshot_only.allows_without_carry_worn(&e));

    let proven = snapshot_only.with_quest_evidence(tbwt_evidence(range(Some(3), Some(3))));
    assert!(proven.allows(&e));
    assert!(proven.allows_without_carry_worn(&e));
    let mut unpaid = proven;
    unpaid.inv.clear();
    assert!(!unpaid.allows(&e), "evidence waives no other requirement");
}

/// Prerequisite stage windows authorize diagnosis only when the API
/// implication proves the exact quest and signal interval. They never
/// override current `True` evidence or make the strict edge pass.
#[test]
fn establishable_windows_only_make_unproven_implied_gates_actionable() {
    use crate::test_support::{range, tbwt_evidence, window};
    use api::selected::{FactKey, StageWindow, Truth};

    let gate = window("tbwt", "tbwt_main", Some(3), Some(3));
    let established = StageWindow {
        quest: FactKey::new("tbwt"),
        signal: FactKey::new("tbwt_main"),
        values: range(Some(3), Some(3)),
    };
    let windows: Arc<[StageWindow]> = Arc::from([established]);

    let unknown = WorldState::empty().with_establishable(windows.clone());
    assert!(unknown.quest_evidence.is_none());
    assert!(unknown.gate_actionable(&gate));

    let false_gate = WorldState::empty()
        .with_quest_evidence(tbwt_evidence(range(Some(2), Some(2))))
        .with_establishable(windows.clone());
    assert_eq!(
        false_gate.quest_evidence.as_ref().unwrap().test(&gate),
        Truth::False
    );
    assert!(false_gate.gate_actionable(&gate));

    let true_gate = WorldState::empty()
        .with_quest_evidence(tbwt_evidence(range(Some(3), Some(3))))
        .with_establishable(windows);
    assert_eq!(
        true_gate.quest_evidence.as_ref().unwrap().test(&gate),
        Truth::True
    );
    assert!(!true_gate.gate_actionable(&gate));

    let unrelated = StageWindow {
        quest: FactKey::new("tbwt"),
        signal: FactKey::new("tbwt_druid"),
        values: range(Some(3), Some(3)),
    };
    let unrelated = WorldState::empty().with_establishable(Arc::from([unrelated]));
    assert!(!unrelated.gate_actionable(&gate));
}

/// `worn_req` is any-of: a slash-weapon web hop lists every blade
/// with a slash anim; wearing one of them is enough. Empty is no
/// worn gate. A single Dramen staff stays a one-id list.
#[test]
fn worn_req_passes_when_any_listed_obj_is_worn() {
    let mut e = gated_edge();
    e.skill_req.clear();
    e.item_req.clear();
    e.consumed_req.clear();
    e.quest_req.clear();
    e.varp_req.clear();
    e.worn_req = vec![1277, 1321]; // bronze sword, bronze scimitar
    let mut s = WorldState::empty();
    assert!(!s.allows(&e), "nothing worn");
    s.worn.insert(1321);
    assert!(s.allows(&e), "one of the listed blades is enough");
    s.worn.clear();
    s.worn.insert(946);
    assert!(!s.allows(&e), "an unlisted obj does not count");
    e.worn_req.clear();
    assert!(
        WorldState::empty().allows(&e),
        "empty worn_req is not a gate"
    );
}

/// `worn_all_req` is conjunctive and observes only currently equipped gear.
#[test]
fn worn_all_req_requires_every_item_to_be_equipped() {
    let mut edge = gated_edge();
    edge.skill_req.clear();
    edge.item_req.clear();
    edge.consumed_req.clear();
    edge.quest_req.clear();
    edge.varp_req.clear();
    edge.worn_req.clear();
    edge.worn_all_req = vec![1277, 1321];

    let mut state = WorldState {
        inv: HashMap::from([(1277, 1), (1321, 1)]),
        allow_fetchable_worn: true,
        ..WorldState::empty()
    };
    assert!(
        !state.allows(&edge),
        "carried or bank-fetchable items are not equipped"
    );
    assert!(
        !state.allows_without_carry_worn(&edge),
        "carry/wear diagnosis keeps worn_all_req strict"
    );

    state.worn.insert(1277);
    assert!(!state.allows(&edge), "one equipped piece is not enough");
    state.worn.insert(1321);
    assert!(state.allows(&edge), "every listed piece is now equipped");
}

#[test]
fn exclusions_require_observed_absence_and_name_the_actual_item_and_entrance() {
    let mut edge = gated_edge();
    edge.skill_req.clear();
    edge.item_req.clear();
    edge.consumed_req.clear();
    edge.quest_req.clear();
    edge.varp_req.clear();
    edge.worn_req.clear();
    let mut state = WorldState::empty();
    assert!(state.allows(&edge), "an ungated edge needs no observation");

    edge.forbidden_held = vec![42, 1842, 9999];
    assert_eq!(
        state.exclusion_failure(&edge),
        Some(EntranceRequirement::InventoryNotObserved { at: edge.at })
    );
    state.inventory_ready = true;
    assert!(
        state.allows(&edge),
        "observed empty inventory proves absence"
    );
    state.inv.insert(1842, 0);
    assert!(state.allows(&edge), "zero is not a held item");
    state.inv.insert(1842, 1);
    assert_eq!(
        state.exclusion_failure(&edge),
        Some(EntranceRequirement::ForbiddenHeld {
            id: 1842,
            at: edge.at
        })
    );
    assert!(!state.allows(&edge));
    assert!(
        !state.allows_without_carry_worn(&edge),
        "BankBudget cannot remove an exclusion"
    );
    state.inv.clear();

    edge.forbidden_worn = vec![1101, 1277, 2000];
    assert_eq!(
        state.exclusion_failure(&edge),
        Some(EntranceRequirement::EquipmentNotObserved { at: edge.at })
    );
    state.equipment_ready = true;
    state.inv.insert(1277, 1);
    assert!(state.allows(&edge), "carried gear is not worn gear");
    state.worn.insert(1277);
    assert_eq!(
        state.exclusion_failure(&edge),
        Some(EntranceRequirement::ForbiddenWorn {
            id: 1277,
            at: edge.at
        })
    );
    assert!(!state.allows(&edge));
    state.worn.clear();
    assert!(state.allows(&edge));
}

#[test]
fn item_packet_readiness_requires_received_packets() {
    let mut snapshot = GameSnapshot::default();
    let mut edge = gated_edge();
    edge.forbidden_held.push(4242);
    edge.forbidden_worn.push(4343);
    let unknown = WorldState::from_snapshot(&snapshot);
    assert!(!unknown.inventory_ready);
    assert!(!unknown.equipment_ready);
    assert_eq!(
        WorldState::snapshot_exclusion_failure(&edge, &snapshot),
        Some(EntranceRequirement::InventoryNotObserved { at: edge.at })
    );

    // Loaded tab geometry and allocated empty rows are not evidence that the
    // server has sent either item packet.
    snapshot.seed_inventory(Vec::new(), 28);
    snapshot.seed_equipment(Vec::new());
    let loaded_without_packets = WorldState::from_snapshot(&snapshot);
    assert!(!loaded_without_packets.inventory_ready);
    assert_eq!(
        WorldState::snapshot_exclusion_failure(&edge, &snapshot),
        Some(EntranceRequirement::InventoryNotObserved { at: edge.at })
    );
    assert!(!loaded_without_packets.equipment_ready);
    snapshot.seed_inventory_packet_generations(Some(1), None);
    assert_eq!(
        WorldState::snapshot_exclusion_failure(&edge, &snapshot),
        Some(EntranceRequirement::EquipmentNotObserved { at: edge.at })
    );

    // Empty packet generations prove the observed absence of held and worn items.
    snapshot.seed_equipment_packet_generation(Some(1));
    assert_eq!(
        WorldState::snapshot_exclusion_failure(&edge, &snapshot),
        None,
        "received empty packets prove forbidden-item absence"
    );
    let observed = WorldState::from_snapshot(&snapshot);
    assert!(observed.inventory_ready);
    assert!(observed.equipment_ready);
    assert!(observed.inv.is_empty());
    assert!(observed.worn.is_empty());
}

#[test]
fn fetchable_worn_capability_uses_only_positive_available_counts() {
    let mut edge = gated_edge();
    edge.skill_req.clear();
    edge.item_req.clear();
    edge.consumed_req.clear();
    edge.quest_req.clear();
    edge.varp_req.clear();
    edge.worn_all_req.clear();
    edge.worn_req = vec![1277, 1321];
    let mut state = WorldState {
        inv: HashMap::from([(1321, 1)]),
        ..WorldState::empty()
    };
    assert!(
        !state.allows(&edge),
        "ordinary carried gear is not equipped"
    );
    state.allow_fetchable_worn = true;
    assert!(
        state.allows(&edge),
        "BankBudget can supply a positive stack"
    );
    for count in [0, -1] {
        state.inv.insert(1321, count);
        assert!(!state.allows(&edge), "unavailable counts cannot be worn");
    }
    state.inv = HashMap::from([(946, 1)]);
    assert!(
        !state.allows(&edge),
        "unlisted gear cannot satisfy the gate"
    );
    edge.worn_all_req = vec![946];
    edge.worn_req.clear();
    assert!(
        !state.allows(&edge),
        "strict worn gates ignore the capability"
    );
}

/// An empty state proves nothing: even a req-free edge passes, every
/// gated edge is refused.
#[test]
fn empty_state_allows_nothing_gated() {
    let e = gated_edge();
    assert!(!WorldState::empty().allows(&e));
    let free = TransportEdge {
        takeoff: None,
        skill_req: vec![],
        item_req: vec![],
        consumed_req: vec![],
        quest_req: vec![],
        varp_req: vec![],
        worn_req: vec![],
        members_req: false,
        ..gated_edge()
    };
    assert!(
        WorldState::empty().allows(&free),
        "req-free edges stay usable"
    );
}

/// `from_snapshot` maps the snapshot's inv, equipment, stats, varps,
/// and quest-status views into the gating facts; an in-progress quest
/// (red journal text) is not complete.
#[expect(
    clippy::disallowed_methods,
    reason = "the cache-less client fixture supplies each snapshot family for conversion"
)]
#[test]
fn from_snapshot_builds_inv_worn_stats_varps_and_quests() {
    let mut c = client();

    // Inventory: a TYPE_INV iface carrying 10 coins (obj 995 →
    // stored 996, the +1 convention).
    let inv_id = c.push_iface(IfType {
        r#type: ComponentType::TYPE_INV,
        ..Default::default()
    });
    c.set_iface_mut(
        inv_id,
        IfTypeMut {
            link_obj_type: Some(vec![996, 0]),
            link_obj_number: Some(vec![10, 0]),
            ..Default::default()
        },
    );
    // Worn: the equipment tab (side 4) root with a TYPE_INV child
    // carrying a charged glory (obj 1712 → stored 1713).
    c.side_icon[4] = 500;
    c.set_iface(
        500,
        IfType {
            children: Some(vec![501]),
            ..Default::default()
        },
    );
    c.set_iface(
        501,
        IfType {
            r#type: ComponentType::TYPE_INV,
            ..Default::default()
        },
    );
    c.set_iface_mut(
        501,
        IfTypeMut {
            link_obj_type: Some(vec![1713]),
            link_obj_number: Some(vec![1]),
            ..Default::default()
        },
    );
    // Stats: Magic (6) effective 25.
    c.stat_effective_level[6] = 25;
    // Varps: 150 → 160 (Grand Tree complete), with the defs the
    // snapshot's varp view walks.
    c.var = vec![0; 400];
    c.var[150] = 160;
    {
        let cache = Arc::get_mut(&mut c.cache).expect("sole cache owner");
        cache.varps = (0..400).map(|_| VarpType::default()).collect();
    }
    // Quests: the quest tab (side 2) root with two TYPE_TEXT entries —
    // "Rune Mysteries" still red (not started, stored `0xF80000`),
    // "Lost City" green (stored `0xF800`, the client's if_setcolour
    // decoding of the journal's 15-bit green).
    c.side_icon[2] = 700;
    c.set_iface(
        700,
        IfType {
            children: Some(vec![701, 702]),
            ..Default::default()
        },
    );
    c.set_iface(
        701,
        IfType {
            r#type: ComponentType::TYPE_TEXT,
            ..Default::default()
        },
    );
    c.set_iface_mut(
        701,
        IfTypeMut {
            text: "Rune Mysteries".into(),
            colour: 0xF80000,
            ..Default::default()
        },
    );
    c.set_iface(
        702,
        IfType {
            r#type: ComponentType::TYPE_TEXT,
            ..Default::default()
        },
    );
    c.set_iface_mut(
        702,
        IfTypeMut {
            text: "Lost City".into(),
            colour: QUEST_COMPLETE_COLOUR,
            ..Default::default()
        },
    );

    c.bump_gens(ServerProt::UPDATE_INV_FULL); // inv gen
    c.bump_gens(ServerProt::VARP_SMALL); // varp gen
    c.bump_gens(ServerProt::UPDATE_RUNENERGY); // stat gen
    c.bump_gens(ServerProt::IF_OPENMAIN); // iface gen (quest + equipment)

    let mut snap = GameSnapshot::new();
    assert!(snap.rebuild(&c), "every planted family rebuilds");
    let s = WorldState::from_snapshot(&snap);

    assert_eq!(s.inv.get(&995), Some(&10));
    assert!(s.worn.contains(&1712), "glory worn");
    assert_eq!(s.stats.get(&6), Some(&25));
    assert_eq!(s.varps.get(&150), Some(&160));
    assert!(s.quests.contains("Lost City"), "green quest done");
    assert!(!s.quests.contains("Rune Mysteries"), "red quest not done");

    // Gating through the built state: an edge the state proves (the
    // completed "Lost City", not the in-progress "Rune Mysteries")
    // passes; the same edge with a missing coin does not.
    let e = TransportEdge {
        takeoff: None,
        quest_req: vec!["Lost City".to_string()],
        ..gated_edge()
    };
    assert!(s.allows(&e));
    let poor = WorldState {
        inv: HashMap::new(),
        ..s.clone()
    };
    assert!(!poor.allows(&e));
    assert!(
        !s.map_members,
        "from_snapshot must not invent WORLD membership"
    );
}

/// A `members_req` edge is refused until `map_members` is true.
/// BankBudget's relaxed carry/wear arm still cannot fetch membership.
#[test]
fn members_req_refuses_until_map_members_is_true() {
    let mut e = gated_edge();
    e.skill_req.clear();
    e.item_req.clear();
    e.consumed_req.clear();
    e.quest_req.clear();
    e.varp_req.clear();
    e.worn_req.clear();
    e.members_req = true;
    assert!(
        !WorldState::empty().allows(&e),
        "empty state is not a members world"
    );
    assert!(
        !WorldState::empty().allows_without_carry_worn(&e),
        "BankBudget cannot fetch membership"
    );
    let open = WorldState::empty().with_map_members(true);
    assert!(open.allows(&e));
    assert!(open.allows_without_carry_worn(&e));
    e.members_req = false;
    assert!(
        WorldState::empty().allows(&e),
        "existing edges stay ungated"
    );
}

#[expect(
    clippy::disallowed_methods,
    reason = "the cache-less client fixture supplies stat updates for snapshot conversion"
)]
#[test]
fn combat_level_uses_ready_base_rows_not_boosts() {
    let mut c = client();
    let mut snapshot = GameSnapshot::new();
    snapshot.rebuild(&c);
    assert_eq!(WorldState::from_snapshot(&snapshot).combat_level, None);

    // Fresh account: attack/defence/strength/ranged/prayer/magic 1, HP 10.
    c.stat_base_level[..7].copy_from_slice(&[1, 1, 1, 10, 1, 1, 1]);
    c.stat_effective_level[..7].fill(99);
    c.bump_gens(ServerProt::UPDATE_STAT);
    snapshot.rebuild(&c);
    assert_eq!(WorldState::from_snapshot(&snapshot).combat_level, Some(3));

    for missing in 0..7 {
        let saved = c.stat_base_level[missing];
        c.stat_base_level[missing] = 0;
        c.bump_gens(ServerProt::UPDATE_STAT);
        snapshot.rebuild(&c);
        assert_eq!(WorldState::from_snapshot(&snapshot).combat_level, None);
        c.stat_base_level[missing] = saved;
    }
    for levels in [[99; 7], [1, 1, 1, 10, 99, 1, 1], [1, 1, 1, 10, 1, 1, 99]] {
        c.stat_base_level[..7].copy_from_slice(&levels);
        c.bump_gens(ServerProt::UPDATE_STAT);
        snapshot.rebuild(&c);
        let expected = if levels[0] == 99 { 126 } else { 50 };
        assert_eq!(
            WorldState::from_snapshot(&snapshot).combat_level,
            Some(expected)
        );
    }
}

#[test]
fn world_state_growth_bound_accounts_current_and_rehash_capacity() {
    let mut state = WorldState::empty();
    state.inv.insert(995, 10);
    state.worn.insert(1712);
    let inventory_additions = state.inv.capacity() - state.inv.len() + 1;
    let worn_additions = state.worn.capacity() - state.worn.len() + 1;
    let bound = state
        .growth_bound(inventory_additions, worn_additions)
        .unwrap();

    assert_eq!(
        bound.inventory_old_bytes,
        map_storage_bound(
            state.inv.capacity(),
            std::mem::size_of::<(i32, i32)>(),
            std::mem::align_of::<(i32, i32)>()
        )
        .unwrap()
    );
    assert_eq!(
        bound.worn_old_bytes,
        map_storage_bound(
            state.worn.capacity(),
            std::mem::size_of::<i32>(),
            std::mem::align_of::<i32>()
        )
        .unwrap()
    );
    assert!(bound.inventory_new_bytes > 0);
    assert!(bound.worn_new_bytes > 0);
    assert_eq!(state.inv.len(), 1);
    assert_eq!(state.worn.len(), 1);
    assert!(state.growth_bound(usize::MAX, 0).is_none());
}

#[test]
fn world_state_growth_bound_has_no_new_charge_without_growth() {
    let mut state = WorldState::empty();
    state.inv.reserve(8);
    state.worn.reserve(8);
    state.inv.insert(995, 10);
    state.worn.insert(1712);
    let bound = state.growth_bound(0, 0).unwrap();
    assert_eq!(bound.inventory_new_bytes, 0);
    assert_eq!(bound.worn_new_bytes, 0);
}

#[test]
fn world_state_growth_bound_covers_small_table_allocations() {
    let mut state = WorldState::empty();
    let empty_bound = state.growth_bound(1, 1).unwrap();

    let inventory_initial = allocation_counter::measure(|| {
        state.inv.insert(995, 10);
    });
    let worn_initial = allocation_counter::measure(|| {
        state.worn.insert(1712);
    });
    let inventory_initial_bytes = usize::try_from(inventory_initial.bytes_total)
        .expect("inventory allocation bytes fit usize");
    let worn_initial_bytes =
        usize::try_from(worn_initial.bytes_total).expect("worn allocation bytes fit usize");
    assert!(inventory_initial.bytes_total > 0);
    assert!(worn_initial.bytes_total > 0);
    assert!(
        inventory_initial_bytes <= empty_bound.inventory_new_bytes,
        "inventory first allocation {} exceeds {}",
        inventory_initial_bytes,
        empty_bound.inventory_new_bytes
    );
    assert!(
        worn_initial_bytes <= empty_bound.worn_new_bytes,
        "worn first allocation {} exceeds {}",
        worn_initial_bytes,
        empty_bound.worn_new_bytes
    );

    let inventory_additions = state.inv.capacity() - state.inv.len() + 1;
    let worn_additions = state.worn.capacity() - state.worn.len() + 1;
    assert!(inventory_additions <= 64);
    assert!(worn_additions <= 64);
    let growth_bound = state
        .growth_bound(inventory_additions, worn_additions)
        .unwrap();
    assert!(growth_bound.inventory_old_bytes >= inventory_initial_bytes);
    assert!(growth_bound.worn_old_bytes >= worn_initial_bytes);

    let inventory_growth = allocation_counter::measure(|| {
        for offset in 0..inventory_additions {
            state.inv.insert(1_000 + offset as i32, 1);
        }
    });
    let worn_growth = allocation_counter::measure(|| {
        for offset in 0..worn_additions {
            state.worn.insert(2_000 + offset as i32);
        }
    });
    let inventory_growth_bytes =
        usize::try_from(inventory_growth.bytes_total).expect("inventory growth bytes fit usize");
    let worn_growth_bytes =
        usize::try_from(worn_growth.bytes_total).expect("worn growth bytes fit usize");
    assert!(inventory_growth.bytes_total > 0);
    assert!(worn_growth.bytes_total > 0);
    assert!(
        inventory_growth_bytes <= growth_bound.inventory_new_bytes,
        "inventory growth {} exceeds {}",
        inventory_growth_bytes,
        growth_bound.inventory_new_bytes
    );
    assert!(
        worn_growth_bytes <= growth_bound.worn_new_bytes,
        "worn growth {} exceeds {}",
        worn_growth_bytes,
        growth_bound.worn_new_bytes
    );
}
#[test]
fn world_state_shared_retained_bytes_counts_one_arc_and_owned_buffers() {
    let mut state = WorldState::empty();
    state.inv.reserve(4);
    state.worn.reserve(4);
    state.stats.reserve(4);
    state.varps.reserve(4);
    state.quests.reserve(2);
    state.quests.insert(String::with_capacity(24));

    let (arc_layout, _) = std::alloc::Layout::new::<[std::sync::atomic::AtomicUsize; 2]>()
        .extend(std::alloc::Layout::new::<WorldState>())
        .unwrap();
    let expected = [
        Some(arc_layout.pad_to_align().size()),
        map_storage_bound(
            state.inv.capacity(),
            std::mem::size_of::<(i32, i32)>(),
            std::mem::align_of::<(i32, i32)>(),
        ),
        map_storage_bound(
            state.worn.capacity(),
            std::mem::size_of::<i32>(),
            std::mem::align_of::<i32>(),
        ),
        map_storage_bound(
            state.stats.capacity(),
            std::mem::size_of::<(i32, i32)>(),
            std::mem::align_of::<(i32, i32)>(),
        ),
        map_storage_bound(
            state.varps.capacity(),
            std::mem::size_of::<(i32, i32)>(),
            std::mem::align_of::<(i32, i32)>(),
        ),
        map_storage_bound(
            state.quests.capacity(),
            std::mem::size_of::<String>(),
            std::mem::align_of::<String>(),
        ),
        state
            .quests
            .iter()
            .map(String::capacity)
            .sum::<usize>()
            .into(),
    ]
    .into_iter()
    .try_fold(0usize, |total, part| total.checked_add(part?))
    .unwrap();

    assert_eq!(state.try_shared_retained_bytes(), Some(expected));
}

fn bare_edge() -> TransportEdge {
    TransportEdge {
        extra: None,
        takeoff: None,
        worn_all_req: Vec::new(),
        forbidden_held: Vec::new(),
        forbidden_worn: Vec::new(),
        kind: TransportKind::Door,
        player_delta: None,
        at: WorldTile {
            x: 1,
            z: 1,
            level: 0,
        },
        to: WorldTile {
            x: 2,
            z: 1,
            level: 0,
        },
        loc_id: 1,
        option: 1,
        ticks: 1,
        dir: None,
        open_loc_id: None,
        skill_req: vec![],
        item_req: vec![],
        consumed_req: vec![],
        item_returns: vec![],
        quest_req: vec![],
        varp_req: vec![],
        worn_req: vec![],
        members_req: false,
        wildy_cap: None,
        quest_gates: None,
    }
}

#[test]
fn admission_keeps_unknown_inventory_distinct_from_denied() {
    let mut edge = bare_edge();
    edge.item_req = vec![(995, 1)];
    let unknown = WorldState::default();
    assert_eq!(
        unknown.admission(&edge),
        EdgeAdmission::Unknown(MissingRequirement::InventoryObservation)
    );
    assert!(!unknown.allows(&edge));
    let mut observed = WorldState {
        inventory_ready: true,
        ..WorldState::default()
    };
    assert_eq!(observed.admission(&edge), EdgeAdmission::Denied);
    observed.inv.insert(995, 1);
    assert_eq!(observed.admission(&edge), EdgeAdmission::Allowed);
}
