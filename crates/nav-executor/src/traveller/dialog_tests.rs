use super::*;

fn tile(x: i32, z: i32) -> WorldTile {
    WorldTile { x, z, level: 0 }
}

fn edge(kind: TransportKind) -> TransportEdge {
    TransportEdge {
        extra: None,
        takeoff: None,
        worn_all_req: Vec::new(),
        forbidden_held: Vec::new(),
        forbidden_worn: Vec::new(),
        kind,
        player_delta: None,
        at: tile(10, 10),
        to: tile(20, 20),
        loc_id: 1,
        option: 1,
        ticks: 1,
        dir: None,
        open_loc_id: None,
        skill_req: Vec::new(),
        item_req: Vec::new(),
        consumed_req: Vec::new(),
        item_returns: Vec::new(),
        quest_req: Vec::new(),
        varp_req: Vec::new(),
        worn_req: Vec::new(),
        members_req: false,
        wildy_cap: None,
        quest_gates: None,
    }
}

fn options(texts: &[&str]) -> Vec<api::snapshot::ChatOptionView> {
    texts
        .iter()
        .enumerate()
        .map(|(index, text)| api::snapshot::ChatOptionView {
            component_id: index as i32 + 1,
            text: (*text).to_string(),
        })
        .collect()
}

fn choice(kind: TransportKind, texts: &[&str]) -> Option<i32> {
    let leg = Leg::Transport {
        edge: Box::new(edge(kind)),
    };
    let chat_options = options(texts);
    hop_dialog_choice(&leg, None, None, &chat_options)
}

fn door_choice(loc_id: i32, texts: &[&str]) -> Option<i32> {
    let mut e = edge(TransportKind::Door);
    e.loc_id = loc_id;
    let leg = Leg::Transport { edge: Box::new(e) };
    hop_dialog_choice(&leg, None, None, &options(texts))
}

#[test]
fn npc_dialog_sailor_crandor_branch_selects_ride_option() {
    assert_eq!(
        choice(
            TransportKind::Boat,
            &[
                "I'd rather go to Crandor Isle.",
                "Yes please.",
                "No, thank you.",
            ],
        ),
        Some(2)
    );
}

#[test]
fn npc_dialog_sailor_without_crandor_selects_first_fare_option() {
    assert_eq!(
        choice(TransportKind::Boat, &["Yes please.", "No, thank you."]),
        Some(1)
    );
}

#[test]
fn npc_dialog_entrana_boats_select_ready_branch() {
    assert_eq!(
        choice(
            TransportKind::Boat,
            &["Yes, I'm ready to go.", "Not just yet."],
        ),
        Some(1)
    );
    assert_eq!(
        choice(
            TransportKind::Boat,
            &["No, not right now.", "Yes, okay, I'm ready to go."],
        ),
        Some(2)
    );
}

#[test]
fn npc_dialog_customs_selects_journey_search_and_fare_branches() {
    assert_eq!(
        choice(
            TransportKind::Boat,
            &[
                "Can I journey on this ship?",
                "Does Karamja have unusual customs then?",
            ],
        ),
        Some(1)
    );
    assert_eq!(
        choice(
            TransportKind::Boat,
            &[
                "Why?",
                "Search away, I have nothing to hide.",
                "You're not putting your hands on my things!",
            ],
        ),
        Some(2)
    );
    assert_eq!(
        choice(TransportKind::Boat, &["Ok.", "Oh, I'll not bother then."]),
        Some(1)
    );
    assert_eq!(
        choice(
            TransportKind::Boat,
            &[
                "Search away, I have nothing to hide.",
                "You're not putting your hands on my things!",
            ],
        ),
        Some(1)
    );
}

#[test]
fn npc_dialog_cart_and_elkoy_select_affirmative_branches() {
    assert_eq!(
        choice(
            TransportKind::Npc,
            &["Yes please, I'd like to go to Shilo Village.", "No thanks.",],
        ),
        Some(1)
    );
    assert_eq!(
        choice(
            TransportKind::Npc,
            &["Can you show me out of the village?", "Okay."],
        ),
        Some(1)
    );
}

#[test]
fn npc_dialog_glider_selects_ride_request() {
    assert_eq!(
        choice(
            TransportKind::Glider,
            &[
                "Can you take me on the glider?",
                "Why are gliders better than other transport?",
                "Sorry, I don't want anything now.",
            ],
        ),
        Some(1)
    );
}

#[test]
fn npc_dialog_unknown_destination_page_fails_closed() {
    assert_eq!(
        choice(
            TransportKind::Boat,
            &[
                "Khazard Port please.",
                "Port Sarim please.",
                "Nowhere just at the moment thanks.",
            ],
        ),
        None
    );
    assert_eq!(
        choice(
            TransportKind::Boat,
            &["Yes please.", "Yes please.", "No, thank you."],
        ),
        None
    );
    assert_eq!(
        choice(TransportKind::Boat, &["An unexpected route.", "No thanks."]),
        None
    );
}

#[test]
fn npc_dialog_shanks_uses_packed_destination_edge() {
    let khazard_to = WorldTile {
        x: 2680,
        z: 3150,
        level: 0,
    };
    let sarim_to = WorldTile {
        x: 3047,
        z: 3235,
        level: 0,
    };
    let mut khazard = edge(TransportKind::Boat);
    khazard.loc_id = 518;
    khazard.at = WorldTile {
        x: 2763,
        z: 2961,
        level: 1,
    };
    khazard.to = khazard_to;
    let mut sarim = khazard.clone();
    sarim.to = sarim_to;
    let packed = vec![khazard.clone(), sarim.clone()];
    let chat_options = options(&[
        "Khazard Port please.",
        "Port Sarim please.",
        "Nowhere just at the moment thanks.",
    ]);

    assert_eq!(
        hop_dialog_choice(
            &Leg::Transport {
                edge: Box::new(khazard.clone()),
            },
            None,
            Some(GraphView::owned(&packed)),
            &chat_options,
        ),
        Some(1)
    );
    assert_eq!(
        hop_dialog_choice(
            &Leg::Transport {
                edge: Box::new(sarim)
            },
            None,
            Some(GraphView::owned(&packed)),
            &chat_options,
        ),
        Some(2)
    );
    assert_eq!(
        hop_dialog_choice(
            &Leg::Transport {
                edge: Box::new(khazard)
            },
            None,
            Some(GraphView::owned(&packed)),
            &options(&[
                "Yes, I'll buy a ticket for the ship.",
                "No thanks, not just at the moment.",
            ]),
        ),
        Some(1)
    );
}

#[test]
fn hop_dialog_choice_preserves_jewellery_destination_index() {
    let first = edge(TransportKind::Teleport);
    let mut second = edge(TransportKind::Teleport);
    second.to = tile(30, 30);
    let leg = Leg::Transport {
        edge: Box::new(second.clone()),
    };
    let teleports = vec![first, second];
    let chat_options = options(&["Edgeville.", "Karamja."]);

    assert_eq!(
        hop_dialog_choice(
            &leg,
            Some(GraphView::owned(&teleports)),
            None,
            &chat_options
        ),
        Some(2)
    );
}

#[test]
fn hop_dialog_choice_preserves_spirit_tree_gate_choice() {
    let mut edge_to = edge(TransportKind::SpiritTree);
    edge_to.to = tile(30, 30);
    let mut other = edge(TransportKind::SpiritTree);
    other.to = tile(40, 40);
    let leg = Leg::Transport {
        edge: Box::new(edge_to),
    };
    let packed = vec![edge(TransportKind::SpiritTree), other];
    let chat_options = options(&["No thanks, old tree.", "Where can I go?"]);

    assert_eq!(
        hop_dialog_choice(&leg, None, Some(GraphView::owned(&packed)), &chat_options),
        Some(2)
    );
}

#[test]
fn hop_dialog_choice_rides_the_young_spirit_tree_single_destination() {
    // The young tree (loc 1317) has one destination, so its dialogue is a
    // yes/no page and the ride is choice 1, never "No thank you".
    let mut young = edge(TransportKind::SpiritTree);
    young.loc_id = 1317;
    let leg = Leg::Transport {
        edge: Box::new(young.clone()),
    };
    let packed = vec![young];
    let chat_options = options(&["Yes please.", "No thank you."]);

    assert_eq!(
        hop_dialog_choice(&leg, None, Some(GraphView::owned(&packed)), &chat_options),
        Some(1)
    );
}

#[test]
fn door_dialog_alkharid_pay_selects_yes_ok_not_the_refuse_branch() {
    assert_eq!(
        door_choice(
            AL_KHARID_TOLL_LEFT_LOC_ID,
            &[
                "No thank you, I'll walk around.",
                "Who does my money go to?",
                "Yes, ok.",
            ],
        ),
        Some(3)
    );
}

#[test]
fn door_dialog_shantay_disclaimer_selects_enter_regardless_of_order() {
    assert_eq!(
        door_choice(
            SHANTAY_HENGE_LOC_ID,
            &[
                "No, I'm having serious second thoughts now.",
                "Yeah, that poster doesn't scare me!",
            ],
        ),
        Some(2)
    );
}

#[test]
fn door_dialog_wilderness_lever_warning_selects_brave_without_the_permanent_varp() {
    assert_eq!(
        door_choice(
            ARDOUGNE_WILDERNESS_LEVER_LOC_ID,
            &[
                "Yes I'm brave.",
                "Eep! The wilderness... No thank you.",
                "Yes please, don't show this message again.",
            ],
        ),
        Some(1)
    );
    assert_eq!(
        door_choice(ARDOUGNE_WILDERNESS_LEVER_LOC_ID, &["Hello.", "Goodbye."]),
        None
    );
}

#[test]
fn door_dialog_unknown_or_duplicate_page_fails_closed() {
    assert_eq!(
        door_choice(AL_KHARID_TOLL_LEFT_LOC_ID, &["Hello.", "Goodbye."]),
        None
    );
    assert_eq!(
        door_choice(AL_KHARID_TOLL_LEFT_LOC_ID, &["Yes, ok.", "Yes, ok."]),
        None
    );
}

// The spell-teleport requirement check is the shared core's
// (`api::spell_requirements`) over a navigation snapshot.

const AIR: i32 = 556;
const STAFF_OF_AIR: i32 = 1381;
const AIR_BATTLESTAFF: i32 = 1397;

/// A free staff of air and a members air battlestaff.
struct AirStaves;

impl api::spell_requirements::StaffSupply for AirStaves {
    fn supply(&self, staff: i32, rune: i32) -> api::spell_requirements::Supply {
        use api::spell_requirements::Supply;
        match (staff, rune) {
            (STAFF_OF_AIR, AIR) => Supply::Free,
            (AIR_BATTLESTAFF, AIR) => Supply::MembersOnly,
            _ => Supply::None,
        }
    }
}

fn spell_edge() -> TransportEdge {
    TransportEdge {
        loc_id: 0,
        kind: TransportKind::Teleport,
        skill_req: vec![(MAGIC_SKILL, 25)],
        consumed_req: vec![(554, 1), (AIR, 3), (563, 1)],
        ..edge(TransportKind::Teleport)
    }
}

fn item_row(
    id: i32,
    slot: i32,
    count: i32,
    container: api::snapshot::ItemContainer,
) -> api::snapshot::ItemView {
    api::snapshot::ItemView {
        def: api::obj_names::ItemDefView {
            id,
            name: None,
            stackable: false,
            members: false,
            base_value: 1,
            noted: false,
            certificate_link: -1,
            certificate_template: -1,
        },
        container,
        action_family: api::snapshot::ItemActionFamily::Held,
        slot,
        count,
        actions: Vec::new(),
        component_id: 0,
    }
}

/// An account with the given Magic level (`None`: stats not posted), pack runes
/// and right-hand item.
fn caster(magic: Option<i32>, air: i32, right_hand: Option<i32>) -> GameSnapshot {
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_stats(
        magic
            .map(|level| api::snapshot::StatView {
                index: MAGIC_SKILL,
                name: "Magic".into(),
                effective: level,
                base: level,
                xp: 0,
                used: true,
            })
            .into_iter()
            .collect(),
    );
    let mut pack = vec![
        item_row(554, 0, 1, api::snapshot::ItemContainer::Inventory),
        item_row(563, 1, 1, api::snapshot::ItemContainer::Inventory),
    ];
    if air > 0 {
        pack.push(item_row(
            AIR,
            2,
            air,
            api::snapshot::ItemContainer::Inventory,
        ));
    }
    snapshot.seed_inventory(pack, 28);
    snapshot.seed_equipment(
        right_hand
            .map(|id| item_row(id, 3, 1, api::snapshot::ItemContainer::Equipment))
            .into_iter()
            .collect(),
    );
    snapshot
}

#[test]
fn a_spell_edge_with_its_level_and_runes_is_not_blocked() {
    assert_eq!(
        spell_requirement_blocked(&caster(Some(25), 3, None), &spell_edge(), &()),
        None
    );
}

#[test]
fn a_spell_edge_blocks_on_level_runes_and_unposted_stats() {
    assert_eq!(
        spell_requirement_blocked(&caster(Some(24), 3, None), &spell_edge(), &()),
        Some(BlockedWhy::TeleportSkillRequirementUnmet {
            skill: MAGIC_SKILL,
            level: 25,
            observed: Some(24),
        })
    );
    assert_eq!(
        spell_requirement_blocked(&caster(None, 3, None), &spell_edge(), &()),
        Some(BlockedWhy::TeleportSkillRequirementUnmet {
            skill: MAGIC_SKILL,
            level: 25,
            observed: None,
        })
    );
    assert_eq!(
        spell_requirement_blocked(&caster(Some(25), 2, None), &spell_edge(), &()),
        Some(BlockedWhy::TeleportItemRequirementUnmet {
            count: 3,
            item_id: AIR,
            carried: 2,
        })
    );
}

#[test]
fn a_wielded_free_staff_stands_in_for_its_rune_on_a_spell_edge() {
    let staved = caster(Some(25), 0, Some(STAFF_OF_AIR));
    // With the staff table, the staff pays the air runes.
    assert_eq!(
        spell_requirement_blocked(&staved, &spell_edge(), &AirStaves),
        None
    );
    // Without one (the traveller was given no table), no staff counts: the old rule.
    assert!(matches!(
        spell_requirement_blocked(&staved, &spell_edge(), &()),
        Some(BlockedWhy::TeleportItemRequirementUnmet { item_id: AIR, .. })
    ));
}

#[test]
fn a_members_staff_is_not_counted_when_the_world_type_is_unknown() {
    // `magic.rs2:63-65`: a members staff supplies nothing on a free world, and the
    // navigation snapshot does not know the world type, so the pack must pay.
    let members_staff = caster(Some(25), 0, Some(AIR_BATTLESTAFF));
    assert!(matches!(
        spell_requirement_blocked(&members_staff, &spell_edge(), &AirStaves),
        Some(BlockedWhy::TeleportItemRequirementUnmet {
            item_id: AIR,
            carried: 0,
            ..
        })
    ));
    // The pack holding the runes passes with the staff too.
    assert_eq!(
        spell_requirement_blocked(
            &caster(Some(25), 3, Some(AIR_BATTLESTAFF)),
            &spell_edge(),
            &AirStaves
        ),
        None
    );
}

#[test]
fn the_spell_requirement_check_allocates_nothing() {
    // A teleport press that waits for its button asks the check every tick.
    let edge = spell_edge();
    let met = caster(Some(25), 3, None);
    let short = caster(Some(25), 2, Some(AIR_BATTLESTAFF));
    let allocations = allocation_counter::measure(|| {
        for _ in 0..1000 {
            assert_eq!(spell_requirement_blocked(&met, &edge, &AirStaves), None);
            assert!(spell_requirement_blocked(&short, &edge, &AirStaves).is_some());
        }
    })
    .count_total;
    assert_eq!(allocations, 0);
}
