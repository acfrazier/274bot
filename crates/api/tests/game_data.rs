#![cfg(feature = "embedded-game-data")]
use std::sync::Arc;

use api::game_data::for_revision;
use api::test_support::local_asset_path;
use client::io::ClientRevision;

fn assets_available() -> bool {
    local_asset_path(
        "",
        concat!(env!("CARGO_MANIFEST_DIR"), "/data/game-data/274.json"),
        "revision 274 game data for API integration tests",
    )
    .is_some()
        && local_asset_path(
            "",
            concat!(env!("CARGO_MANIFEST_DIR"), "/data/game-data/289.json"),
            "revision 289 game data for API integration tests",
        )
        .is_some()
        && api::test_support::embedded_game_data_available()
}

#[test]
fn generated_revision_data_is_static_distinct_and_selected_by_revision() {
    if !assets_available() {
        return;
    }
    let first_274 = for_revision(ClientRevision::R274).expect("revision 274 data");
    let second_274 = for_revision(ClientRevision::R274).expect("revision 274 data again");
    let data_289 = for_revision(ClientRevision::R289).expect("revision 289 data");

    assert!(Arc::ptr_eq(&first_274, &second_274));
    assert!(!Arc::ptr_eq(&first_274, &data_289));
    assert_eq!(first_274.revision(), 274);
    assert_eq!(data_289.revision(), 289);
    assert!(first_274.item_by_alias("castlewars_armour_body").is_none());
    assert!(data_289.item_by_alias("castlewars_armour_body").is_some());
}

#[test]
fn generated_upass_stage_domain_excludes_ibanmulti_bits_for_each_revision() {
    if !assets_available() {
        return;
    }
    for revision in [ClientRevision::R274, ClientRevision::R289] {
        let data = for_revision(revision).expect("selected quest data");
        let upass = data
            .quest_identity()
            .expect("generated quest family")
            .rows
            .iter()
            .find(|row| row.id == "upass")
            .expect("Underground Pass row");
        assert_eq!(
            upass.stage_domain,
            Some(api::selected::InclusiveRange {
                min: Some(0),
                max: Some(10),
            }),
            "{}: ibanmulti bit indices are not Underground Pass stages",
            data.revision()
        );
    }
}

/// A strength-null attackable row publishes the engine default. A bespoke row
/// keeps the inputs that leave it unknown (`select.rs:91-93` returns before
/// strength) while still publishing that default. An explicit 0 stays 0.
/// `NpcType.ts:106`.
#[test]
fn strength_null_attackable_row_resolves_with_engine_default_strength() {
    if !assets_available() {
        return;
    }
    let data = for_revision(ClientRevision::R289).expect("revision 289 data");
    let crab = data
        .npc_by_config("horror_rockcrab")
        .expect("active rock crab");
    assert!(crab.ops.iter().any(|op| op == "Attack"));
    assert!(!crab.bespoke);
    assert_eq!(crab.attack_kind, None);
    assert_eq!(crab.strength, Some(1));
    assert_eq!(crab.ranged, Some(1));

    let man = data.npc_by_config("man").expect("man");
    assert!(man.ops.iter().any(|op| op == "Attack"));
    assert!(!man.bespoke);
    assert_eq!(man.strength, Some(1));
}

#[test]
fn bespoke_row_stays_bespoke_when_strength_takes_the_engine_default() {
    if !assets_available() {
        return;
    }
    let data = for_revision(ClientRevision::R289).expect("revision 289 data");
    let dormant = data
        .npc_by_config("horror_rockcrab_inactive")
        .expect("dormant rock crab");
    assert!(dormant.bespoke);
    assert!(dormant.ops.is_empty());
    assert_eq!(dormant.attack_kind, None);
    assert_eq!(dormant.forced_max_hit, None);
    assert_eq!(dormant.strength, Some(1));
    assert_eq!(dormant.ranged, Some(1));

    let zero = data
        .npc_by_config("death_archer1")
        .expect("explicit strength 0");
    assert_eq!(zero.strength, Some(0));
}

#[test]
fn generated_npc_headicons_come_from_selected_content() {
    if !assets_available() {
        return;
    }
    let data = for_revision(ClientRevision::R289).expect("revision 289 data");

    assert_eq!(
        data.npc_by_config("kalphite_queen")
            .and_then(|npc| npc.headicon),
        Some(8)
    );
    assert_eq!(
        data.npc_by_config("kalphite_flyingqueen")
            .and_then(|npc| npc.headicon),
        Some(3)
    );
    assert_eq!(
        data.npc_by_config("hans").and_then(|npc| npc.headicon),
        None
    );
}

#[test]
fn generated_items_food_and_pickpocket_facts_preserve_selected_content() {
    if !assets_available() {
        return;
    }
    for revision in [ClientRevision::R274, ClientRevision::R289] {
        let data = for_revision(revision).expect("selected data");
        let plate = data
            .item_by_alias("rune_platebody")
            .expect("rune platebody");
        let chain = data
            .item_by_alias("rune_chainbody")
            .expect("rune chainbody");
        assert_eq!(plate.name.as_deref(), Some("Rune platebody"));
        assert_eq!(chain.name.as_deref(), Some("Rune chainbody"));
        assert!(plate.cost > chain.cost);

        let dragonhide: Vec<_> = data
            .items()
            .iter()
            .filter(|item| item.name.as_deref() == Some("Dragonhide"))
            .collect();
        assert!(dragonhide.len() >= 8);
        assert_ne!(dragonhide[0].id, dragonhide[1].id);
        assert_ne!(dragonhide[0].alias, dragonhide[1].alias);

        assert_eq!(data.fixed_food_heal("Lobster"), Some(12));
        assert_eq!(data.fixed_food_heal("Bread"), Some(4));
        assert_eq!(data.fixed_food_heal("Anchovies"), Some(3));
        assert_eq!(
            data.fixed_food_heal("Cabbage"),
            None,
            "a display name shared with a conditional variant is ambiguous"
        );
        assert_eq!(
            data.fixed_food_heal("Ugthanki kebab"),
            None,
            "same display name with conflicting fixed heals is ambiguous"
        );
        assert_eq!(data.fixed_food_heal("Not a food"), None);
        assert_eq!(data.required_thieving("Guard"), Some(40));
        assert_eq!(data.required_thieving("Unknown target"), None);

        assert_eq!(data.herb_level_default(), Some(3));
        let herbs = data.herbs();
        assert!(
            herbs.len() >= 14,
            "revision {} herb row count",
            revision.as_i32()
        );
        let guam = data.herb_by_key("guam").expect("guam");
        assert_eq!(guam.name, "Guam leaf");
        assert_eq!(guam.level, 3);
        assert_eq!(guam.id, 249);
        assert_eq!(guam.unid_id, 199);
        let marrentill = data.herb_by_key("marrentill").expect("marrentill");
        assert_eq!(marrentill.level, 5);
        let snake = data.herb_by_key("snake weed").expect("snake weed");
        assert_eq!(snake.level, 3);
        assert_eq!(snake.unid_id, 1525);
        assert_eq!(snake.id, 1526);
    }
}

#[test]
fn generated_item_categories_preserve_content_assignments() {
    if !assets_available() {
        return;
    }
    let data = for_revision(ClientRevision::R289).expect("revision 289 data");
    // `Silver sickle` is `weapon_slash` (content/scripts/skill_crafting/configs/jewellery/silver.obj:29-44);
    // unstrung `Longbow` is `unstrung_bow` (content/scripts/skill_fletching/configs/stringing/bows.obj:1-15).
    assert_eq!(
        data.item_by_alias("silver_sickle")
            .expect("silver sickle")
            .category
            .as_deref(),
        Some("weapon_slash")
    );
    assert_eq!(
        data.item_by_alias("unstrung_longbow")
            .expect("unstrung longbow")
            .category
            .as_deref(),
        Some("unstrung_bow")
    );
}

#[test]
fn thieving_requirements_are_selected_by_exact_npc_id() {
    if !assets_available() {
        return;
    }
    let data = for_revision(ClientRevision::R289).expect("revision 289 data");

    let man = data.npc_by_config("man").expect("selected Man NPC");
    assert_eq!(data.required_thieving_npc(man.id), Some(1));

    for (config, level) in [
        ("digworkman1", 25),
        ("digworkman2", 25),
        ("troll_prison_guard1", 30),
        ("troll_prison_guard2", 30),
    ] {
        let npc = data.npc_by_config(config).expect("selected quest NPC");
        assert_eq!(data.required_thieving_npc(npc.id), Some(level), "{config}");
    }

    // Keep the existing display-name compatibility result despite the
    // quest-specific Troll NPCs having different exact requirements.
    assert_eq!(data.required_thieving("Guard"), Some(40));
}

#[test]
fn thieving_respawn_ticks_come_from_the_selected_npc_config() {
    if !assets_available() {
        return;
    }
    for revision in [ClientRevision::R274, ClientRevision::R289] {
        let data = for_revision(revision).expect("selected data");
        // 613 `digworkman1` declares no `respawnrate`
        // (`scripts/quests/quest_itexam/configs/quest_itexam.npc:1`), so the
        // engine default 100 applies (`NpcType.ts:105`).
        assert_eq!(data.thieving_npc_respawn_ticks(613), Some(100));
        // 66 `gnome` declares `respawnrate=120`
        // (`scripts/areas/area_gnome/configs/gnome.npc`).
        assert_eq!(data.thieving_npc_respawn_ticks(66), Some(120));
        assert_eq!(
            data.thieving_npc_respawn_ticks(-1),
            None,
            "an id outside the selected pickpocket rows is unknown"
        );
    }
}

#[test]
fn generated_spell_and_staff_facts_match_selected_content() {
    if !assets_available() {
        return;
    }
    for revision in [ClientRevision::R274, ClientRevision::R289] {
        let data = for_revision(revision).expect("selected data");
        let wind = data.spell("Wind Strike").expect("wind strike");
        assert_eq!(wind.ssb, 0);
        assert_eq!(wind.level, 1);
        assert_eq!(wind.runes[0].name, "Mind rune");
        assert_eq!(wind.runes[0].count, 1);
        assert_eq!(wind.runes[1].name, "Air rune");
        let remaining = data
            .runes_per_cast("Wind Strike", &["Staff of air"])
            .expect("known spell");
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].rune, "Mind rune");
        assert!(data.runes_per_cast("Not a spell", &[] as &[&str]).is_none());
        let fire_wave = data
            .runes_per_cast("Fire Wave", &["Mystic fire staff"])
            .expect("fire wave");
        assert_eq!(fire_wave[0].rune, "Blood rune");
        assert_eq!(fire_wave[1].rune, "Air rune");
        assert_eq!(data.spell_button_com("Wind Strike"), 1830);
        assert_eq!(data.spell_button_com("unknown"), -1);
        let autocast = data.autocast_controls().expect("autocast controls");
        assert_eq!(autocast.staff_tab_root, 328);
        assert_eq!(autocast.spell_text_component, 352);
        assert_eq!(autocast.choose_com, 353);
        assert_eq!(autocast.spell_panel_root, 1829);
        assert_eq!(autocast.toggle_com, 349);
        assert_eq!(autocast.spell_grid_base, 1830);
        assert_eq!(autocast.magic_varp, 108);
        assert_eq!(autocast.selected_value, 2);
        assert_eq!(autocast.armed_value, 3);
        let duel = data.duel_controls().expect("duel controls");
        assert_eq!(duel.select_modal, 6575);
        assert_eq!(duel.confirm_modal, 6412);
        assert_eq!(duel.win_modal, 6733);
        assert_eq!(duel.select_accept, 6674);
        assert_eq!(duel.confirm_accept, 6520);
        assert_eq!(duel.select_partner, 6671);
        assert_eq!(duel.select_status, 6684);
        assert_eq!(duel.confirm_status, 6571);
        let fire: Vec<_> = data
            .staves()
            .iter()
            .filter(|staff| staff.runes.iter().any(|rune| rune.name == "Fire rune"))
            .map(|staff| staff.name.as_str())
            .collect();
        for name in [
            "Staff of fire",
            "Fire battlestaff",
            "Lava battlestaff",
            "Mystic fire staff",
            "Mystic lava staff",
        ] {
            assert!(fire.contains(&name), "missing fire staff {name}");
        }
        assert!(!fire.contains(&"Staff of air"));
        let special = data.special_controls().expect("special controls");
        assert_eq!(special.energy_varp, 300);
        assert_eq!(special.armed_varp, 301);
        assert_eq!(special.max_energy, 1000);
        assert_eq!(data.special_cost("Dragon dagger"), Some(250));
        assert_eq!(data.special_cost("Magic shortbow"), Some(350));
        assert_eq!(data.special_cost("Rune scimitar"), None);
        assert_eq!(data.special_cost("Dragon battleaxe"), None);
        assert_eq!(data.special_bar(425), 7462);
        assert_eq!(data.special_bar(328), -1);
        let varrock = data.teleport("Varrock").expect("Varrock teleport");
        assert_eq!(varrock.component_id, 1164);
        assert_eq!(varrock.level, 25);
        assert_eq!(varrock.x, 3213);
        assert_eq!(varrock.z, 3424);
        assert!(data.teleport("wind strike").is_none());
        assert_eq!(data.teleports().len(), 7);
    }
}

#[test]
fn generated_utility_spells_join_the_selected_spellbook() {
    if !assets_available() {
        return;
    }
    use api::game_data::CastAim;
    for revision in [ClientRevision::R274, ClientRevision::R289] {
        let data = for_revision(revision).expect("selected data");
        // The four orb-charging spells, as `magic_spells.dbrow:125-163` and the
        // `magic.if` buttons (`buttontype=target`, `actiontarget=loc`) declare them.
        for (name, level, element) in [
            ("Charge air orb", 66, "Air rune"),
            ("Charge water orb", 56, "Water rune"),
            ("Charge earth orb", 60, "Earth rune"),
            ("Charge fire orb", 63, "Fire rune"),
        ] {
            let orb = data.cast_spell(name).unwrap_or_else(|| panic!("{name}"));
            assert_eq!(orb.level, level, "{name}");
            assert!(orb.members, "{name}");
            assert_eq!(orb.aims, [CastAim::Loc], "{name}");
            assert_eq!(orb.runes[0].name, element, "{name}");
            assert_eq!(orb.runes[0].count, 30, "{name}");
            assert_eq!(orb.runes[1].name, "Cosmic rune", "{name}");
            assert_eq!(orb.runes[1].count, 3, "{name}");
        }
        let water = data.cast_spell("water_orb").expect("water orb constant");
        assert_eq!(water.source_row, "magic_spell_charge_water_orb");
        assert_eq!(water.component_id, 1179);
        // Alchemy and Superheat Item take a pack item, Telekinetic Grab a ground item,
        // Bones to Bananas the player.
        assert_eq!(
            data.cast_spell("High level alchemy").unwrap().aims,
            [CastAim::HeldItem]
        );
        assert_eq!(
            data.cast_spell("Superheat Item").unwrap().aims,
            [CastAim::HeldItem]
        );
        assert_eq!(
            data.cast_spell("telekinetic_grab").unwrap().aims,
            [CastAim::GroundItem]
        );
        assert!(data.cast_spell("Bones to Bananas").unwrap().aims.is_empty());
        // A teleport and a combat spell resolve through the same call.
        let varrock = data.cast_spell("Varrock Teleport").expect("teleport");
        assert_eq!(varrock.component_id, 1164);
        assert_eq!(varrock.level, 25);
        assert!(varrock.aims.is_empty());
        assert_eq!(data.cast_spell("Wind Strike").unwrap().aims, [CastAim::Npc]);
    }
}

#[test]
fn generated_wearpos_maps_to_loadout_slots_without_guessing_names() {
    if !assets_available() {
        return;
    }
    use api::game_data::{loadout_slot_for_wearpos, WEARPOS_QUIVER, WEARPOS_RIGHTHAND};

    for revision in [ClientRevision::R274, ClientRevision::R289] {
        let data = for_revision(revision).expect("selected data");
        let scim = data.item_by_alias("rune_scimitar").expect("rune scimitar");
        let helm = data
            .item_by_alias("rune_full_helm")
            .expect("rune full helm");
        let twoh = data.item_by_alias("iron_2h_sword").expect("iron 2h");
        let arrow = data.item_by_alias("bronze_arrow").expect("bronze arrow");
        let cert = data
            .item_by_alias("cert_rune_scimitar")
            .expect("noted scimitar");
        assert_eq!(scim.wear_position, WEARPOS_RIGHTHAND);
        assert_eq!(scim.loadout_slot(), Some("righthand"));
        assert_eq!(helm.loadout_slot(), Some("hat"));
        assert_eq!(helm.wear_position_2, 8);
        assert_eq!(helm.wear_position_3, 11);
        assert_eq!(loadout_slot_for_wearpos(8), None, "head is appearance-only");
        assert_eq!(loadout_slot_for_wearpos(11), None, "jaw is appearance-only");
        assert!(twoh.is_two_handed());
        assert_eq!(arrow.wear_position, WEARPOS_QUIVER);
        assert_eq!(arrow.loadout_slot(), Some("quiver"));
        assert!(cert.is_certificate());
        assert_eq!(cert.loadout_slot(), None);
        let hits = data.search_slot_items("righthand", "rune scimitar", 8);
        assert!(hits
            .iter()
            .any(|hit| hit.id == 1333 && hit.alias == "rune_scimitar"));
        assert!(hits.iter().all(|hit| hit.id != cert.id));
    }
}

const GREEN_DISPLAY: &[&str] = &[
    "Adamant full helm",
    "Adamantite ore",
    "Bass",
    "Chaos talisman",
    "Coins",
    "Dragon bones",
    "Dragon spear",
    "Dragonhide",
    "Fire rune",
    "Half of a key",
    "Herb",
    "Law rune",
    "Mithril axe",
    "Mithril kiteshield",
    "Mithril spear",
    "Nature rune",
    "Nature talisman",
    "Rune dagger",
    "Rune javelin",
    "Rune spear",
    "Shield left half",
    "Steel battleaxe",
    "Steel platelegs",
    "Uncut diamond",
    "Uncut emerald",
    "Uncut ruby",
    "Uncut sapphire",
    "Water rune",
];

#[test]
fn generated_drop_tables_publish_five_combat_rows_with_alias_evidence() {
    if !assets_available() {
        return;
    }
    for revision in [ClientRevision::R274, ClientRevision::R289] {
        let data = for_revision(revision).expect("selected data");
        assert_eq!(
            data.drop_tables()
                .iter()
                .map(|row| row.name.as_str())
                .collect::<Vec<_>>(),
            [
                "Giant",
                "Moss giant",
                "Fire giant",
                "Green dragon",
                "Kalphite Queen"
            ]
        );
        assert!(data.drop_table("Hill Giant").is_none());

        let green = data.drop_table("Green dragon").expect("green dragon row");
        assert_eq!(green.npc_alias, "green_dragon");
        assert_eq!(green.npc_id, 941);
        assert_eq!(
            green
                .display_names
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            GREEN_DISPLAY
        );
        assert!(
            !green.display_names.iter().any(|name| name == "Bones"),
            "invented Green Bones must stay absent"
        );
        let hide = green
            .items
            .iter()
            .find(|item| item.name == "Dragonhide")
            .expect("Dragonhide alias/id evidence");
        assert_eq!(hide.alias, "dragonhide_green");
        assert_eq!(hide.id, 1753);

        let giant = data.drop_table("Giant").expect("giant row");
        assert!(giant
            .display_names
            .iter()
            .any(|name| name == "Limpwurt root"));
        assert!(giant.display_names.iter().any(|name| name == "Big bones"));
        let bones = giant
            .items
            .iter()
            .find(|item| item.alias == "big_bones")
            .expect("Giant big_bones join");
        assert_eq!(bones.id, 532);
        assert_eq!(bones.name, "Big bones");

        let moss = data.drop_table("Moss giant").expect("moss row");
        assert!(moss.display_names.iter().any(|name| name == "Spinach roll"));
        assert!(moss.display_names.iter().any(|name| name == "Big bones"));

        let fire = data.drop_table("Fire giant").expect("fire row");
        assert!(fire.display_names.iter().any(|name| name == "Big bones"));
        assert!(fire.display_names.iter().any(|name| name == "Lobster"));
        let queen = data
            .drop_table("Kalphite Queen")
            .expect("explicit flying-queen death-drop row");
        assert_eq!(queen.npc_alias, "kalphite_flyingqueen");
        assert_eq!(queen.npc_id, 1160);
        assert_eq!(queen.source_block, "ai_queue3:kalphite_flyingqueen");
        let noted_wine = queen
            .items
            .iter()
            .find(|item| item.alias == "cert_wine_of_zamorak")
            .expect("noted KQ wine keeps certificate identity");
        assert_eq!(noted_wine.id, 246);
        assert_eq!(noted_wine.name, "Wine of zamorak");
        assert!(data.drop_table("unknown").is_none());
    }
}

#[test]
fn generated_prayer_facts_join_fifteen_rows_on_both_revisions() {
    if !assets_available() {
        return;
    }
    for revision in [ClientRevision::R274, ClientRevision::R289] {
        let data = for_revision(revision).expect("selected data");
        let prayers = data.prayers();
        assert_eq!(prayers.len(), 15, "revision {}", revision.as_i32());
        assert_eq!(prayers[0].name, "Thick Skin");
        assert_eq!(prayers[0].level, 1);
        assert_eq!(prayers[0].button_com, 5609);
        assert_eq!(prayers[0].varp, 83);
        assert_eq!(prayers[0].varp_alias, "prayer0");
        assert_eq!(prayers[14].name, "Protect from Melee");
        assert_eq!(prayers[14].level, 43);
        assert_eq!(prayers[14].button_com, 5623);
        assert_eq!(prayers[14].varp, 97);
        assert_eq!(prayers[14].varp_alias, "prayer14");
        for (index, row) in prayers.iter().enumerate() {
            assert_eq!(row.button_com, 5609 + index as i32);
            assert_eq!(row.varp, 83 + index as i32);
        }
        let burst = data
            .prayer_by_name("Burst of Strength")
            .expect("burst of strength");
        assert_eq!(burst.button_com, 5610);
        assert_eq!(burst.varp, 84);
        assert_eq!(burst.level, 4);
        assert!(data.prayer_by_name("Not a prayer").is_none());
    }
}

#[test]
fn generated_nurmof_and_flour_facts_join_on_both_revisions() {
    if !assets_available() {
        return;
    }
    for revision in [ClientRevision::R274, ClientRevision::R289] {
        let data = for_revision(revision).expect("selected data");
        let nurmof = data.nurmof_essence().expect("nurmof essence facts");
        assert_eq!(nurmof.npc_id, 594);
        assert_eq!(nurmof.npc_alias, "nurmof");
        assert_eq!(nurmof.shop_inv, "pickaxeshop");
        assert_eq!(nurmof.pickaxes.len(), 6);
        let iron = nurmof
            .pickaxes
            .iter()
            .find(|row| row.alias == "iron_pickaxe")
            .expect("iron pickaxe");
        assert_eq!(iron.id, 1267);
        assert_eq!(iron.base_cost, 140);
        assert_eq!(nurmof.essence_region.mapsquare_mx, 45);
        assert_eq!(nurmof.essence_region.mapsquare_mz, 75);
        assert_eq!(data.in_essence_mine(2880, 4800), Some(true));
        assert_eq!(data.in_essence_mine(3253, 3402), Some(false));
        assert!(nurmof.aubury_travel.npc_id == 553);
        assert_eq!(nurmof.essence_region.mine_portal_loc_id, 2492);
        assert_eq!(nurmof.curated_vendor_tactics.label, "curated");
        assert!(nurmof.aubury_travel.already_packed);

        let flour = data.flour_six().expect("flour six facts");
        assert_eq!(flour.quest_name, "Murder Mystery");
        assert_eq!(flour.pot.id, 1931);
        assert_eq!(flour.pot_flour.id, 1933);
        assert_eq!(flour.flour_barrel.id, 2662);
        assert_eq!(flour.flour_barrel_object_tile.x, 2735);
        assert_eq!(flour.flour_barrel_object_tile.z, 3582);
        assert_eq!(flour.flour_barrel_approach_tile.z, 3581);
        assert_eq!(
            data.item_by_alias("pot_empty").expect("pot").id,
            flour.pot.id
        );
    }
}

#[test]
fn generated_talk_key_facts_pin_selected_steps_and_spawns() {
    if !assets_available() {
        return;
    }
    for revision in [ClientRevision::R274, ClientRevision::R289] {
        let data = for_revision(revision).expect("selected data");
        let facts = data.talk_key().expect("talk_key facts");
        let talk = &facts.talk;
        assert_eq!(talk.len(), 47, "revision {}", revision.as_i32());
        assert_eq!(talk.iter().filter(|row| row.spawn.is_some()).count(), 42);
        assert_eq!(facts.keys.len(), 7);
        assert_eq!(
            facts.keys.iter().filter(|row| row.spawn.is_some()).count(),
            2
        );
        assert_eq!(facts.coverage.len(), 10);

        // The exemplar: the talk step's NPC identity and its one jm2 spawn.
        let hazelmere = talk
            .iter()
            .find(|row| row.alias == "trail_clue_medium_anagram001")
            .expect("anagram001 step");
        assert_eq!(hazelmere.id, 2841);
        assert_eq!(hazelmere.npc.alias, "grandtree_hazelmere");
        assert_eq!(hazelmere.npc.id, 669);
        assert_eq!(hazelmere.npc.name, "Hazelmere");
        let spawn = hazelmere.spawn.as_ref().expect("one hazelmere spawn");
        assert_eq!((spawn.x, spawn.z, spawn.plane), (2678, 3086, 1));

        // Hans owns two membership clues: two rows, one npc, one spawn.
        let hans: Vec<_> = talk.iter().filter(|row| row.npc.alias == "hans").collect();
        assert_eq!(hans.len(), 2);
        assert!(hans
            .iter()
            .all(|row| row.npc.id == 0 && row.npc.name == "Hans"));
        for row in &hans {
            let spawn = row.spawn.as_ref().expect("one hans spawn");
            assert_eq!((spawn.x, spawn.z, spawn.plane), (3207, 3233, 0));
        }

        // A `_sailor` category trigger publishes the inner NPC, not the category.
        let sailor = talk
            .iter()
            .find(|row| row.alias == "trail_clue_easy_vague012")
            .expect("vague012 step");
        assert_eq!(sailor.npc.alias, "captain_tobias");
        assert_eq!(sailor.npc.id, 376);
        assert!(sailor.spawn.is_some());
        assert!(talk.iter().all(|row| row.npc.alias != "sailor"));

        // A multi-spawn identity keeps its row and omits the tile instead of picking one.
        for alias in [
            "trail_clue_easy_simple008",
            "trail_clue_hard_riddle019",
            "trail_clue_hard_riddle021",
            "trail_clue_hard_riddle026",
            "trail_clue_medium_anagram003",
        ] {
            let row = talk
                .iter()
                .find(|entry| entry.alias == alias)
                .expect("multi-spawn step");
            assert!(row.spawn.is_none(), "{alias} must omit the spawn");
        }

        // The keeper union: type joins one packed id, category and name never invent one.
        let black_heather = facts
            .keys
            .iter()
            .find(|row| row.alias == "trail_clue_medium_riddle001")
            .expect("riddle001 keeper");
        assert_eq!(black_heather.keeper.kind, "type");
        assert_eq!(black_heather.keeper.alias.as_deref(), Some("black_heather"));
        assert_eq!(black_heather.keeper.id, Some(202));
        assert_eq!(black_heather.keeper.name.as_deref(), Some("Black Heather"));
        assert_eq!(black_heather.key_alias, "trail_clue_medium_riddle001_key");
        assert_eq!(black_heather.key_id, 2832);
        let keeper_spawn = black_heather.spawn.as_ref().expect("one keeper spawn");
        assert_eq!(
            (keeper_spawn.x, keeper_spawn.z, keeper_spawn.plane),
            (3039, 3700, 0)
        );
        let penda = facts
            .keys
            .iter()
            .find(|row| row.alias == "trail_clue_medium_riddle008")
            .expect("riddle008 keeper");
        assert_eq!(penda.keeper.alias.as_deref(), Some("death_man_indoors2"));
        assert_eq!(penda.keeper.id, Some(1087));
        let penda_spawn = penda.spawn.as_ref().expect("one penda spawn");
        assert_eq!(
            (penda_spawn.x, penda_spawn.z, penda_spawn.plane),
            (2910, 3539, 0)
        );
        let chicken = facts
            .keys
            .iter()
            .find(|row| row.alias == "trail_clue_medium_riddle004")
            .expect("riddle004 keeper");
        assert_eq!(chicken.keeper.kind, "category");
        assert_eq!(chicken.keeper.category.as_deref(), Some("chicken"));
        assert_eq!(chicken.keeper.alias, None);
        assert_eq!(chicken.keeper.id, None);
        assert!(chicken.spawn.is_none());
        let man = facts
            .keys
            .iter()
            .find(|row| row.alias == "trail_clue_medium_riddle005")
            .expect("riddle005 keeper");
        assert_eq!(man.keeper.kind, "name");
        assert_eq!(man.keeper.name.as_deref(), Some("Man"));
        assert_eq!(man.keeper.alias, None);
        assert_eq!(man.keeper.id, None);
        assert_eq!(man.keeper.category, None);

        // Coverage is the steps that lack a unique spawn, never the unanchored membership clues.
        for record in &facts.coverage {
            assert_eq!(record.class, "unknown");
            assert!(!record.reason.is_empty());
            let published = match record.family.as_str() {
                "talk" => talk.iter().any(|row| row.alias == record.alias),
                "keys" => facts.keys.iter().any(|row| row.alias == record.alias),
                other => panic!("unexpected coverage family {other}"),
            };
            assert!(published, "coverage {} must belong to a step", record.alias);
        }
        assert!(talk
            .iter()
            .all(|row| !row.alias.ends_with("_puzzlebox") && !row.alias.ends_with("_challenge")));
        assert!(facts
            .keys
            .iter()
            .all(|row| !row.alias.ends_with("_puzzlebox") && !row.alias.ends_with("_challenge")));
    }
}

#[test]
fn generated_equipment_name_facts_join_curated_families_on_both_revisions() {
    if !assets_available() {
        return;
    }
    for revision in [ClientRevision::R274, ClientRevision::R289] {
        let data = for_revision(revision).expect("selected data");
        let equipment = data.equipment_names().expect("equipment names facts");
        assert_eq!(equipment.bows.len(), 12);
        assert_eq!(equipment.crossbows.len(), 10);
        assert_eq!(equipment.darts.len(), 7);
        assert_eq!(equipment.arrows.len(), 7);
        assert_eq!(equipment.bolts.len(), 9);
        assert_eq!(equipment.melee_weapons.len(), 33);
        assert_eq!(equipment.staffs.len(), 15);
        let resolved = equipment
            .bows
            .iter()
            .chain(&equipment.crossbows)
            .chain(&equipment.darts)
            .chain(&equipment.arrows)
            .chain(&equipment.bolts)
            .chain(&equipment.melee_weapons)
            .chain(&equipment.staffs)
            .filter(|row| row.disposition == "resolved")
            .count();
        let absent = equipment
            .bows
            .iter()
            .chain(&equipment.crossbows)
            .chain(&equipment.darts)
            .chain(&equipment.arrows)
            .chain(&equipment.bolts)
            .chain(&equipment.melee_weapons)
            .chain(&equipment.staffs)
            .filter(|row| row.disposition == "absent")
            .count();
        assert_eq!(resolved, 74, "count summary revision {}", revision.as_i32());
        assert_eq!(absent, 19, "count summary revision {}", revision.as_i32());
        let shortbow = data
            .equipment_name("bows", "Shortbow")
            .expect("shortbow row");
        assert_eq!(shortbow.disposition, "resolved");
        assert_eq!(shortbow.alias.as_deref(), Some("shortbow"));
        assert_eq!(shortbow.id, Some(841));
        assert_eq!(
            data.item_by_alias("shortbow").expect("shortbow item").id,
            841
        );
        let black_dagger = data
            .equipment_name("melee_weapons", "Black dagger")
            .expect("black dagger row");
        assert_eq!(black_dagger.alias.as_deref(), Some("black_dagger"));
        assert_eq!(black_dagger.id, Some(1217));
        assert_eq!(
            black_dagger.disambiguation.as_deref(),
            Some("prefer_standard_pack_alias_black_dagger")
        );
        let dragon_arrow = data
            .equipment_name("arrows", "Dragon arrow")
            .expect("dragon arrow row");
        assert_eq!(dragon_arrow.disposition, "absent");
        assert_eq!(
            dragon_arrow.absent_class.as_deref(),
            Some("no_exact_selected_match")
        );
        let bronze_bolts = data
            .equipment_name("bolts", "Bronze bolts")
            .expect("bronze bolts row");
        assert_eq!(bronze_bolts.disposition, "absent");
        assert_eq!(
            bronze_bolts.absent_class.as_deref(),
            Some("no_exact_selected_match")
        );
        let karil = data
            .equipment_name("crossbows", "Karil's crossbow")
            .expect("karil row");
        assert_eq!(karil.requested_name, "Karil's crossbow");
        assert_eq!(karil.disposition, "absent");
        assert_eq!(
            karil.absent_class.as_deref(),
            Some("no_exact_selected_match")
        );
        let join = equipment.exact_name_join.as_ref().expect("exact join note");
        assert_eq!(join.matching, "exact_display_name_only");
        assert!(!join.bolts.generic_is_substitute);
        assert_eq!(join.bolts.generic_display_name, "Bolts");
        assert!(equipment
            .bolts
            .iter()
            .all(|row| row.requested_name != "Bolts"));
        assert!(data
            .items()
            .iter()
            .any(|item| item.name.as_deref() == Some("Bolts")));
        assert!(data.equipment_name("bows", "Not a bow").is_none());
    }
}

#[test]
fn generated_trio_giver_facts_pin_the_closed_giver_set() {
    if !assets_available() {
        return;
    }
    for revision in [ClientRevision::R274, ClientRevision::R289] {
        let data = for_revision(revision).expect("selected data");
        let facts = data.trio_givers().expect("trio givers facts");
        assert!(facts.coverage.is_empty());

        let identities: Vec<(&str, i32, &str)> = facts
            .rows
            .iter()
            .map(|row| (row.alias.as_str(), row.id, row.name.as_str()))
            .collect();
        assert_eq!(
            identities,
            vec![
                ("observatory_professor", 488, "Observatory professor"),
                ("murphy", 463, "Murphy"),
                ("brother_kojo", 223, "Brother Kojo"),
            ]
        );

        // The selected jm2 tiles. No frozen tool-table coordinate is read here.
        let spawns: Vec<(i32, i32, i32)> = facts
            .rows
            .iter()
            .map(|row| {
                let spawn = row.spawn.as_ref().expect("one unique giver spawn");
                (spawn.x, spawn.z, spawn.plane)
            })
            .collect();
        assert_eq!(
            spawns,
            vec![(2438, 3186, 0), (2668, 3162, 0), (2569, 3249, 0)]
        );
    }
}

/// The generated lock facts are read from the content scripts, for both
/// revisions. No answer is typed here: the test checks that the facts hold
/// together (every riddle page names its own riddle and no other, every dial
/// value is a letter of the wheel) and that the two door shapes are present.
#[test]
fn generated_combination_lock_facts_hold_together_on_both_revisions() {
    if !assets_available() {
        return;
    }
    for revision in [ClientRevision::R274, ClientRevision::R289] {
        let data = for_revision(revision).expect("selected data");
        let facts = data.combination_locks().expect("combination lock facts");
        facts.validate().expect("the generated facts validate");

        let totem = facts.lock("tribal_door2").expect("the totem door's lock");
        assert!(totem.read_option.is_none() && totem.intro_page.is_none());
        assert_eq!(totem.answers.len(), 1);
        assert!(totem.answers[0].riddle.is_none());

        let seer = facts.lock("combolockdoor").expect("the Seer's door lock");
        assert!(seer.read_option.is_some() && seer.intro_page.is_some());
        assert!(seer.answers.len() > 1, "{revision:?}: more than one riddle");
        for lock in [totem, seer] {
            assert_eq!(lock.alphabet.len(), 26, "{revision:?}: {}", lock.interface);
            for answer in &lock.answers {
                // The word the dials spell is four letters of the wheel.
                let word: Option<Vec<&str>> =
                    answer.dials.iter().map(|v| lock.letter(*v)).collect();
                assert_eq!(word.expect("dial values are letters").len(), 4);
            }
        }
        let mut words = Vec::new();
        for answer in &seer.answers {
            let riddle = answer.riddle.expect("a riddle number");
            // Each page of a riddle, as the client shows it, names exactly that riddle.
            for page in &answer.pages {
                // The client shows the page's lines, then the pause button's label.
                let mut lines: Vec<String> = page.split('|').map(str::to_string).collect();
                lines.push(seer.continue_label.clone());
                assert_eq!(
                    seer.riddles_showing(&lines),
                    vec![riddle],
                    "{revision:?}: riddle {riddle} page {page:?}"
                );
            }
            words.push(answer.dials);
        }
        words.sort_unstable();
        words.dedup();
        assert_eq!(
            words.len(),
            seer.answers.len(),
            "{revision:?}: each riddle has its own combination"
        );
        // The page the door shows before its menu is not a riddle page.
        let intro = seer.intro_page.as_deref().unwrap();
        let shown = [intro.to_string(), seer.continue_label.clone()];
        assert!(seer.is_intro_page(&shown));
        assert!(seer.riddles_showing(&shown).is_empty());
        assert!(!seer.continue_label.is_empty());
    }
}
