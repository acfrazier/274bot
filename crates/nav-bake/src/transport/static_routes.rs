use super::*;

// ---------------------------------------------------------------------------
// Boats: the 2004 dock-NPC journeys (explicit route table). Teleports are
// the any-tile layer (see `teleport_edges` in `teleports`).
// ---------------------------------------------------------------------------

/// Destination-ship disembark: `oploc1` `Cross` on the `_gangplank_disembark`
/// loc (`gangplank.rs2`), landing on the dock. Live Port Sarim → Musa
/// stalls on the Musa deck if this hop is folded into the Boat edge —
/// `set_sail` only telejumps onto the ship.
#[derive(Debug, Clone, Copy)]
pub(super) struct DisembarkPlank {
    loc_id: i32,
    at: WorldTile,
    to: WorldTile,
}

/// One of the two Entrana board crossings modeled in this slice.
#[derive(Debug, Clone, Copy)]
struct BoardPlank {
    loc_id: i32,
    at: WorldTile,
    to: WorldTile,
}

/// One 2004 boat journey: talk to the dock NPC at `at`, sail onto the
/// destination ship (`to` = the `set_sail` deck tile). `plank` is the
/// boat-side gangplank off that ship; Shanks `set_sail_cairn` lands on
/// the dock with `plank: None`. `at` is the NPC spawn, never the origin
/// gangplank.
#[derive(Debug, Clone, Copy)]
pub(super) struct BoatRoute {
    /// npc.pack id of the dock NPC who starts the journey.
    npc: i32,
    at: WorldTile,
    to: WorldTile,
    plank: Option<DisembarkPlank>,
    /// `set_sail` / `set_sail_cairn` `p_delay` only (gangplank ticks are on
    /// their loc edges).
    ticks: i32,
    /// `(obj id, count)` fare the journey charges, if any.
    fare: Option<(i32, i32)>,
    /// Raw `(varp id, min value)` quest gate. The pack binder replaces
    /// non-transmitted varps with proven completed journal names.
    varp_req: Option<(i32, i32)>,
}

/// The legacy 274/289 boat journeys: `~set_sail(` landings from area scripts,
/// NPC tiles from jm2, and disembark locs from `gangplank.loc` / loc.pack.
/// The two Entrana board planks are included below; the other four board
/// planks are intentionally out of scope, not treated as movement refusals.
pub(super) const GANGPLANK_TICKS: i32 = 2;

/// Entrana `*_on` crossings are the only board planks without a loc-level
/// `board_message` or quest gate. At the map's north-facing loc angle,
/// `p_teleport` shifts one tile south before `p_telejump` shifts two more
/// south and one level up.
const UNGUARDED_BOARD_PLANKS: &[BoardPlank] = &[
    BoardPlank {
        loc_id: 2412, // ship_to_entrana_on
        at: WorldTile {
            x: 3048,
            z: 3233,
            level: 0,
        },
        to: WorldTile {
            x: 3048,
            z: 3230,
            level: 1,
        },
    },
    BoardPlank {
        loc_id: 2414, // ship_from_entrana_on
        at: WorldTile {
            x: 2834,
            z: 3334,
            level: 0,
        },
        to: WorldTile {
            x: 2834,
            z: 3331,
            level: 1,
        },
    },
];

/// Store each gangplank's script displacement relative to the player's
/// `coord`: `p_teleport` shifts one tile, then `p_telejump` shifts two more
/// from the updated coordinate. `to` is the canonical landing from the loc
/// anchor.
fn gangplank_edge(loc_id: i32, at: WorldTile, to: WorldTile) -> TransportEdge {
    TransportEdge {
        extra: None,
        takeoff: None,
        worn_all_req: Vec::new(),
        forbidden_held: Vec::new(),
        forbidden_worn: Vec::new(),
        kind: TransportKind::Ladder,
        player_delta: Some(WorldTile {
            x: (to.x - at.x).signum() * 3,
            z: (to.z - at.z).signum() * 3,
            level: to.level - at.level,
        }),
        at,
        to,
        loc_id,
        option: 1,
        ticks: GANGPLANK_TICKS,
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

pub(super) const BOAT_ROUTES: &[BoatRoute] = &[
    // Port Sarim → Musa: Talk-to lands on the Karamja ship (2956,3143,1);
    // loc 2082 at (2956,3144,1) has canonical landing (2956,3147,0).
    BoatRoute {
        npc: 378,
        at: WorldTile {
            x: 3026,
            z: 3217,
            level: 0,
        },
        to: WorldTile {
            x: 2956,
            z: 3143,
            level: 1,
        },
        plank: Some(DisembarkPlank {
            loc_id: 2082,
            at: WorldTile {
                x: 2956,
                z: 3144,
                level: 1,
            },
            to: WorldTile {
                x: 2956,
                z: 3147,
                level: 0,
            },
        }),
        ticks: 7,
        fare: Some((995, 30)),
        varp_req: None,
    },
    // Musa → Port Sarim: Talk-to lands on the Port Sarim ship; loc 2084 at
    // (3031,3217,1) has canonical anchor landing (3028,3217,0).
    BoatRoute {
        npc: 380,
        at: WorldTile {
            x: 2955,
            z: 3146,
            level: 0,
        },
        to: WorldTile {
            x: 3032,
            z: 3217,
            level: 1,
        },
        plank: Some(DisembarkPlank {
            loc_id: 2084,
            at: WorldTile {
                x: 3031,
                z: 3217,
                level: 1,
            },
            to: WorldTile {
                x: 3028,
                z: 3217,
                level: 0,
            },
        }),
        ticks: 7,
        fare: Some((995, 30)),
        varp_req: None,
    },
    // Brimhaven → Ardougne: Talk-to lands on the Ardougne ship; loc 2086 at
    // (2683,3269,1) has canonical anchor landing (2683,3272,0).
    BoatRoute {
        npc: 380,
        at: WorldTile {
            x: 2772,
            z: 3231,
            level: 0,
        },
        to: WorldTile {
            x: 2683,
            z: 3268,
            level: 1,
        },
        plank: Some(DisembarkPlank {
            loc_id: 2086,
            at: WorldTile {
                x: 2683,
                z: 3269,
                level: 1,
            },
            to: WorldTile {
                x: 2683,
                z: 3272,
                level: 0,
            },
        }),
        ticks: 7,
        fare: Some((995, 30)),
        varp_req: None,
    },
    // Ardougne → Brimhaven: Talk-to lands on the Brimhaven ship; loc 2088 at
    // (2774,3234,1) has canonical anchor landing (2771,3234,0).
    BoatRoute {
        npc: 381,
        at: WorldTile {
            x: 2679,
            z: 3275,
            level: 0,
        },
        to: WorldTile {
            x: 2775,
            z: 3234,
            level: 1,
        },
        plank: Some(DisembarkPlank {
            loc_id: 2088,
            at: WorldTile {
                x: 2774,
                z: 3234,
                level: 1,
            },
            to: WorldTile {
                x: 2771,
                z: 3234,
                level: 0,
            },
        }),
        ticks: 7,
        fare: Some((995, 30)),
        varp_req: None,
    },
    // Port Sarim → Entrana: Talk-to lands on the Entrana ship; loc 2415 at
    // (2834,3333,1) has canonical anchor landing (2834,3336,0). Delay 13.
    BoatRoute {
        npc: 657,
        at: WorldTile {
            x: 3049,
            z: 3235,
            level: 0,
        },
        to: WorldTile {
            x: 2834,
            z: 3331,
            level: 1,
        },
        plank: Some(DisembarkPlank {
            loc_id: 2415,
            at: WorldTile {
                x: 2834,
                z: 3333,
                level: 1,
            },
            to: WorldTile {
                x: 2834,
                z: 3336,
                level: 0,
            },
        }),
        ticks: 13,
        fare: None,
        varp_req: None,
    },
    // Entrana → Port Sarim: Talk-to lands on the Port Sarim ship; loc 2413 at
    // (3048,3232,1) has canonical anchor landing (3048,3235,0). Delay 14.
    BoatRoute {
        npc: 658,
        at: WorldTile {
            x: 2835,
            z: 3336,
            level: 0,
        },
        to: WorldTile {
            x: 3048,
            z: 3231,
            level: 1,
        },
        plank: Some(DisembarkPlank {
            loc_id: 2413,
            at: WorldTile {
                x: 3048,
                z: 3232,
                level: 1,
            },
            to: WorldTile {
                x: 3048,
                z: 3235,
                level: 0,
            },
        }),
        ticks: 14,
        fare: None,
        varp_req: None,
    },
    // Captain Shanks (npc 518) on the deck of the Lady of the Waves (m43_46):
    // `set_sail_cairn` lands directly on the Khazard dock
    // (`0_41_49_56_14`), no destination gangplank. Delay 9. Gated on Shilo
    // Village complete (`%zombiequeen >= ^zombiequeen_complete`).
    BoatRoute {
        npc: 518,
        at: WorldTile {
            x: 2763,
            z: 2961,
            level: 1,
        },
        to: WorldTile {
            x: 2680,
            z: 3150,
            level: 0,
        },
        plank: None,
        ticks: 9,
        fare: None,
        varp_req: Some((116, 15)),
    },
    // Captain Shanks (npc 518) → Port Sarim (`0_47_50_39_35`). Delay 15.
    BoatRoute {
        npc: 518,
        at: WorldTile {
            x: 2763,
            z: 2961,
            level: 1,
        },
        to: WorldTile {
            x: 3047,
            z: 3235,
            level: 0,
        },
        plank: None,
        ticks: 15,
        fare: None,
        varp_req: Some((116, 15)),
    },
];

// Content: `monk_of_entrana.rs2:26-50` rejects every listed category from
// inventory and worn gear, except `cannon_parts`, which it checks in inventory.
const ENTRANA_RESTRICTED_CATEGORIES: &[&str] = &[
    "armour_hands",
    "weapon_staff",
    "armour_helmet",
    "armour_body",
    "armour_legs",
    "armour_shield",
    "armour_cape",
    "armour_godcape",
    "weapon_slash",
    "weapon_blunt",
    "weapon_stab",
    "weapon_crossbow",
    "weapon_axe",
    "weapon_pickaxe",
    "weapon_javelin",
    "weapon_2h_sword",
    "weapon_spear",
    "weapon_spiked",
    "weapon_thrown",
    "weapon_scythe",
    "weapon_bow",
    "weapon_claws",
    "weapon_polearm",
    "cannon_parts",
];

fn entrana_restrictions(data: &api::game_data::SelectedGameData) -> (Vec<i32>, Vec<i32>) {
    let mut forbidden_held = Vec::new();
    let mut forbidden_worn = Vec::new();
    for item in data.items() {
        let Some(category) = item.category.as_deref() else {
            continue;
        };
        if ENTRANA_RESTRICTED_CATEGORIES.contains(&category) {
            forbidden_held.push(item.id);
            if category != "cannon_parts" {
                forbidden_worn.push(item.id);
            }
        }
    }
    forbidden_held.sort_unstable();
    forbidden_held.dedup();
    forbidden_worn.sort_unstable();
    forbidden_worn.dedup();
    (forbidden_held, forbidden_worn)
}

const ENTRANA_SAIL_NPC: i32 = 657;

/// Revision 377 resolves each dock NPC from the selected maps. The legacy
/// origin identifies only the dock's mapsquare and plane, never a fallback.
/// All candidates must select this journey under the script's spawn rule;
/// choose the lexicographically first proven spawn, independent of map order.
/// Legacy revisions retain their exact route table.
fn boat_start_377(
    route: &BoatRoute,
    positions: &HashMap<i32, Vec<NpcPlacement>>,
) -> Option<WorldTile> {
    let candidates = positions.get(&route.npc)?.iter().filter(|spawn| {
        spawn.level == route.at.level
            && spawn.x.div_euclid(64) == route.at.x.div_euclid(64)
            && spawn.z.div_euclid(64) == route.at.z.div_euclid(64)
    });
    let mut selected = None;
    for spawn in candidates {
        // customs_officer.rs2:82 selects Ardougne iff coordx(npc_coord)
        // < 2815; fare and delay are identical on both branches. The other
        // curated handlers do not branch on the NPC's spawn coordinate.
        let matches_trip = match route.npc {
            380 => match (route.to.x, route.to.z, route.to.level) {
                (2683, 3268, 1) => spawn.x < 2815,
                (3032, 3217, 1) => spawn.x >= 2815,
                _ => false,
            },
            378 | 381 | 518 | 657 | 658 => true,
            _ => false,
        };
        if !matches_trip {
            return None;
        }
        let tile = (spawn.x, spawn.z, spawn.level);
        selected = Some(selected.map_or(tile, |previous| std::cmp::min(previous, tile)));
    }
    selected.map(|(x, z, level)| WorldTile { x, z, level })
}

/// One `Talk-to` edge per admitted journey, plus loc-backed gangplanks.
pub(super) fn boat_edges(
    content_root: &Path,
    graph: &mut TransportGraph,
    gates: &ObservableGates,
    audit: &mut VarpGateAudit,
    game_data: Option<&api::game_data::SelectedGameData>,
    skipped: &mut HashMap<&'static str, usize>,
) {
    let positions = game_data
        .filter(|data| data.revision() == 377)
        .map(|_| npc_positions(content_root));
    for r in BOAT_ROUTES {
        let at = if let Some(positions) = &positions {
            let Some(at) = boat_start_377(r, positions) else {
                bump(skipped, "boat_missing_or_ambiguous_npc_spawn", 1);
                continue;
            };
            at
        } else {
            r.at
        };
        let (forbidden_held, forbidden_worn) = if r.npc == ENTRANA_SAIL_NPC {
            game_data.map(entrana_restrictions).unwrap_or_default()
        } else {
            (Vec::new(), Vec::new())
        };
        gates.admit_edge(
            graph,
            TransportEdge {
                extra: None,
                takeoff: None,
                worn_all_req: Vec::new(),
                forbidden_held,
                forbidden_worn,
                kind: TransportKind::Boat,
                player_delta: None,
                at,
                to: r.to,
                loc_id: r.npc,
                option: 1,
                ticks: r.ticks,
                dir: None,
                open_loc_id: None,
                skill_req: vec![],
                item_req: vec![],
                consumed_req: r.fare.map(|(id, n)| vec![(id, n)]).unwrap_or_default(),
                item_returns: vec![],
                quest_req: vec![],
                varp_req: r.varp_req.map(|v| vec![v]).unwrap_or_default(),
                worn_req: vec![],
                members_req: false,
                wildy_cap: None,
                quest_gates: None,
            },
            audit,
        );
        if let Some(p) = r.plank {
            graph.edges.push(gangplank_edge(p.loc_id, p.at, p.to));
        }
    }

    // Locs 2081, 2083, 2085, and 2087 are intentionally omitted from this
    // slice: their handler moves the player before printing `board_message`.
    for p in UNGUARDED_BOARD_PLANKS {
        graph.edges.push(gangplank_edge(p.loc_id, p.at, p.to));
    }
}

// ---------------------------------------------------------------------------
// Shilo↔Brimhaven cart: the 2004 route pair (`TransportKind::Npc`).
// ---------------------------------------------------------------------------

/// Read the selected content, rather than assigning a gate by client revision:
/// 274 Vigroy starts with the fare (`vigroy.rs2:15-30`); 289 first refuses an
/// incomplete Shilo Village account (`vigroy.rs2:16-20`). Hajedy's dialogue has
/// that refusal in both content trees (`hajedy.rs2:25-29`).
fn cart_completion_gate(content_root: &Path, npc: i32) -> Option<bool> {
    let (file, label) = match npc {
        510 => (
            "scripts/areas/area_brimhaven/scripts/hajedy.rs2",
            "brimhavencartdriver_dialogue",
        ),
        511 => (
            "scripts/areas/area_shilo/scripts/vigroy.rs2",
            "shilocartdriver_dialogue",
        ),
        _ => return None,
    };
    let source = std::fs::read_to_string(content_root.join(file)).ok()?;
    let mut blocks = script_blocks(&source)
        .into_iter()
        .filter(|(kind, name, _)| kind == "label" && name == label);
    let body = blocks.next()?.2;
    if blocks.next().is_some() {
        return None;
    }
    let statements = top_level_statements(&body);
    let mut path = statements.iter();
    let first = path.next()?;
    let gated = if let Some((head, arm)) = if_head_and_arm(first) {
        if !compact_eq(&head, "%zombiequeen<^zombiequeen_complete") {
            return None;
        }
        cart_refusal_arm_is_chat_only(&arm)?;
        true
    } else {
        false
    };
    let fare = if gated { path.next()? } else { first };
    if !compact_eq(fare, "def_int$amount=~calc_shilocart_cost();")
        || path.any(|statement| statement.contains('%'))
    {
        return None;
    }
    Some(gated)
}

/// Whether `text`, with all whitespace removed, equals `expected`.
fn compact_eq(text: &str, expected: &str) -> bool {
    text.chars()
        .filter(|c| !c.is_whitespace())
        .eq(expected.chars())
}

/// The gated refusal arm `{ ~chatnpc("…"); …; return; }`, which may hold chat
/// lines only before its `return;`.
fn cart_refusal_arm_is_chat_only(arm: &str) -> Option<()> {
    let inner = arm.trim().strip_prefix('{')?.strip_suffix('}')?;
    let mut refusal = top_level_statements(inner);
    if !compact_eq(&refusal.pop()?, "return;")
        || refusal.is_empty()
        || refusal
            .iter()
            .any(|statement| !statement.starts_with("~chatnpc(\"") || !statement.ends_with("\");"))
    {
        return None;
    }
    Some(())
}

/// Keep each cart's content gate and resolve its completed journal name.
pub(super) fn cart_edges(
    content_root: &Path,
    graph: &mut TransportGraph,
    shilo_village_name: Option<&str>,
    skipped: &mut HashMap<&'static str, usize>,
) {
    for r in SHILO_CART_ROUTES {
        let Some(gated) = cart_completion_gate(content_root, r.npc_id()) else {
            bump(skipped, SKIP_SHILO_CART_HANDLER, 1);
            continue;
        };
        let quest_req = if gated {
            let Some(name) = shilo_village_name else {
                bump(skipped, SKIP_SHILO_CART_JOURNAL_NAME, 1);
                continue;
            };
            vec![name.to_string()]
        } else {
            Vec::new()
        };
        graph.edges.push(TransportEdge {
            extra: None,
            takeoff: None,
            worn_all_req: Vec::new(),
            forbidden_held: Vec::new(),
            forbidden_worn: Vec::new(),
            kind: TransportKind::Npc,
            player_delta: None,
            at: r.origin(),
            to: r.destination(),
            loc_id: r.npc_id(),
            option: 1,
            ticks: 1,
            dir: None,
            open_loc_id: None,
            skill_req: vec![],
            item_req: vec![],
            consumed_req: vec![r.minimum_fare()],
            item_returns: vec![],
            quest_req,
            varp_req: vec![],
            worn_req: vec![],
            members_req: false,
            wildy_cap: None,
            quest_gates: None,
        });
    }
}
