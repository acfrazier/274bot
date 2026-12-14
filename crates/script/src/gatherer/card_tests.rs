use super::*;
use crate::native::{PrepareContext, RetainedMemory, SettingsBag, StartError};
use api::game_data::{decode_game_data, SelectedGameData, NPC_COMBAT_FACTS_VERSION};
use api::named_banks::{NamedBank, NamedBankFacts};
use api::selected::{ClientRevision, FamilyPreparation, RunKey};
use api::snapshot::WorldTile;
use serde_json::json;

fn desert_north_fixture() -> (Arc<SelectedGameData>, Arc<NamedBankFacts>) {
    let payload = json!({
        "schema_version": 5,
        "revision": 289,
        "items": [
            {
                "alias": "bronze_pickaxe", "id": 1265, "name": "Bronze pickaxe", "cost": 1,
                "stackable": false, "members": false, "certificate_link": -1, "certificate_template": -1,
                "wear_position": 3, "wear_position_2": -1, "wear_position_3": -1,
                "worn_model": true, "tradeable": true, "stack_variant": false
            },
            {
                "alias": "mithril_ore", "id": 447, "name": "Mithril ore", "cost": 162,
                "stackable": false, "members": false, "certificate_link": -1, "certificate_template": -1,
                "wear_position": -1, "wear_position_2": -1, "wear_position_3": -1,
                "worn_model": false, "tradeable": true, "stack_variant": false
            }
        ],
        "consumption": [],
        "pickpocket": [],
        "npc_names": {
            "combat_facts_version": NPC_COMBAT_FACTS_VERSION,
            "rows": [{
                "id": 1, "config": "man", "display": "Man", "ops": ["Talk-to"],
                "size": 1, "wanderrange": 2, "maxrange": 4, "attackrange": 0,
                "huntrange": 0, "vislevel": 2, "hitpoints": 7, "attack": 1,
                "defence": 1, "magic": 1, "attackbonus": 0, "rangeattack": 0,
                "magicattack": 0, "stabdefence": 0, "slashdefence": 0,
                "crushdefence": 0, "magicdefence": 0, "rangedefence": 0,
                "max_dealt": 1000
            }]
        },
        "loc_names": {
            "rows": [
                { "id": 2102, "config": "mithrilrock1", "display": "Rocks", "ops": ["Mine", "Prospect"] }
            ]
        },
        "gather_resources": [
            {
                "skill": "mining",
                "method": "mining.mithril",
                "methods": ["mining.mithril"],
                "aliases": [],
                "key": "mithril",
                "resources": ["mithril"],
                "label": "Mithril ore",
                "level": 55,
                "selectable": true
            }
        ],
        "gather_sites": [
            {
                "id": "mining.desert_mining_camp.underground.n",
                "skill": "mining",
                "label": "Desert Mining Camp (northern mine) (Slave shirt, Slave robe, Slave boots, The Tourist Trap) · Mithril ore 6",
                "region": { "min_x": 3288, "min_z": 9462, "max_x": 3324, "max_z": 9469, "level": 0 },
                "keys": [{ "key": "mithril", "count": 6 }],
                "requires": [
                    { "kind": "worn", "item": 1844, "name": "Slave shirt" },
                    { "kind": "worn", "item": 1845, "name": "Slave robe" },
                    { "kind": "worn", "item": 1846, "name": "Slave boots" },
                    { "kind": "quest", "name": "The Tourist Trap" }
                ],
                "banking_unavailable": "No bank route returns from the northern mine. The mine requires the slave kit, but the camp exit rejects worn kit pieces."
            }
        ]
    });
    let mut selected = decode_game_data(
        payload.to_string().as_bytes(),
        ClientRevision::R289,
        std::path::Path::new("fixture"),
    )
    .expect("fixture game data");
    let recipes = api::recipes::decode_fixture(
        json!({
            "schema": 1,
            "facts": { "recipes": [], "harvests": [], "shops": [], "free_zones": [] }
        })
        .to_string()
        .as_bytes(),
    )
    .expect("fixture recipes");
    let gather = api::gather_methods::decode_fixture(
        json!({
            "schema": 4,
            "facts": {
                "entities": ["loc 2102 mithrilrock1 1 1", "obj 447 mithril_ore", "obj 1265 bronze_pickaxe"],
                "hazard_npcs": [],
                "incidental_gem_ids": [],
                "methods": [{
                    "id": "mining.mithril",
                    "skill": "mining",
                    "resources": ["mithril"],
                    "op": { "slot": 1, "label": "Mine" },
                    "targets": {
                        "state": "known",
                        "value": [{
                            "kind": "loc", "id": 2102, "op": 1, "class": "resource",
                            "respawn": {
                                "state": "known",
                                "value": {
                                    "raw": 200,
                                    "scale": { "state": "known", "value": { "rule": "fixed", "min_ticks": 100, "max_ticks": 200, "sources": ["scripts/mining.rs2:1-1"] } },
                                    "source": "scripts/mine.dbrow:1-1"
                                }
                            }
                        }]
                    },
                    "products": { "state": "known", "value": [{ "item": 447, "level": 55 }] },
                    "tools": { "state": "known", "value": [{ "item": 1265, "use_gate": { "skill": 14, "level": 0 }, "wield_gate": { "skill": 0, "level": 1 } }] },
                    "tick_arm": {
                        "kind": "continuing", "roll_signal": "always", "delay_drop": false, "depletes": true,
                        "native_arm": null, "act_min_d": 0, "act_silent": false, "no_gain": null,
                        "skill_anim": null, "roll_anim": null, "cast_anim": null, "fletch_anim": 1248,
                        "tool_facts": [{ "item": 1265, "native_arm": 7, "no_gain": false, "skill_anim": 625 }]
                    },
                    "consumes": { "state": "known", "value": [] },
                    "requirements": { "state": "known", "value": [{ "id": "mining.mithril.lvl", "source": "scripts/mine.dbrow:1-1", "kind": "skill", "skill": 14, "level": 55 }] },
                    "spots": { "state": "known", "value": null },
                    "forbidden_states": [],
                    "sources": ["scripts/mine.dbrow:1-1"]
                }],
                "loose": [],
                "zones": [],
                "movements": [],
                "placements": [{ "file": "maps/m51_147.jm2", "rows": ["1 0 54 61 l2102 0"] }]
            }
        })
        .to_string()
        .as_bytes(),
    )
    .expect("fixture gather");
    Arc::get_mut(&mut selected)
        .expect("unique fixture SelectedGameData")
        .bind_test_catalogs(Arc::new(recipes), Some(Arc::new(gather)));
    let banks = Arc::new(NamedBankFacts::from_banks(vec![NamedBank::new(
        "Al Kharid",
        WorldTile::new(3269, 3167, 0),
    )]));
    (selected, banks)
}

fn desert_north_bag(disposition: &str) -> Arc<SettingsBag> {
    let mut bag = SettingsBag::new();
    bag.insert("skill".to_owned(), json!("Mining"));
    bag.insert("miningResources".to_owned(), json!(["mithril"]));
    bag.insert("location".to_owned(), json!("Site"));
    bag.insert(
        "site".to_owned(),
        json!("mining.desert_mining_camp.underground.n"),
    );
    bag.insert("disposition".to_owned(), json!(disposition));
    Arc::new(bag)
}

pub(crate) fn desert_north_prepared_for_test() -> (Arc<crate::native::PreparedConfig>, Arc<Prepared>)
{
    let (selected, banks) = desert_north_fixture();
    let cfg = FamilyPreparation::run(move |families| {
        let mut cx = PrepareContext {
            selected,
            revision: ClientRevision::R289,
            banks,
            families,
            zones: None,
        };
        prepare(&mut cx, 1, desert_north_bag("Power")).expect("prepare power")
    })
    .expect("spawn prepare thread")
    .join()
    .expect("join prepare thread");
    let prepared = Arc::clone(cfg.get::<Arc<Prepared>>().expect("prepared"));
    (cfg, prepared)
}

#[test]
fn gatherer_accepts_desert_mining_camp_northern_mine_in_power_and_rejects_bank() {
    let (selected, banks) = desert_north_fixture();
    let run_key = RunKey {
        slot: 1,
        run: 1,
        session: 1,
    };
    let (power_cfg, bank_cfg) = FamilyPreparation::run(move |families| {
        let mut cx = PrepareContext {
            selected,
            revision: ClientRevision::R289,
            banks,
            families,
            zones: None,
        };
        let power_cfg = prepare(&mut cx, 1, desert_north_bag("Power")).expect("prepare power");
        let bank_cfg = prepare(&mut cx, 2, desert_north_bag("Bank")).expect("prepare bank");
        (power_cfg, bank_cfg)
    })
    .expect("spawn prepare thread")
    .join()
    .expect("join prepare thread");
    let power_prepared = power_cfg.get::<Arc<Prepared>>().expect("prepared");
    assert!(power_prepared.site_error.is_none());
    let site = power_prepared.site().expect("resolved northern mine site");
    assert_eq!(site.id, "mining.desert_mining_camp.underground.n");
    assert_eq!(site.requires.len(), 4);
    let mut retained = RetainedMemory::default();
    assert!(create(run_key, power_cfg, &mut retained).is_ok());

    let bank_err = create(run_key, bank_cfg, &mut retained)
        .err()
        .expect("bank mode must fail on northern mine");
    match bank_err {
        StartError::Config(err) => {
            assert_eq!(err.code.as_ref(), "invalid-site");
            assert!(
                err.message
                    .contains("No bank route returns from the northern mine"),
                "unexpected bank error: {}",
                err.message
            );
        }
        other => panic!("expected Config error, got {other:?}"),
    }
}

#[test]
fn embedded_289_data_publishes_desert_mining_camp_northern_mine_when_local_data_present() {
    let Ok(selected) = api::game_data::for_revision(ClientRevision::R289) else {
        return;
    };
    let site = selected
        .gather_sites_for("mining")
        .find(|row| row.id == "mining.desert_mining_camp.underground.n")
        .expect("Desert Mining Camp (northern mine) must be published in 289 gather_sites");
    assert!(site.label.starts_with("Desert Mining Camp (northern mine)"));
    assert!(site.banking_unavailable.is_some());
    let rows = selected
        .crossing_dialogues()
        .expect("289 crossing_dialogues present");
    let cart = rows
        .iter()
        .find(|row| row.loc_id == 2684 && row.op == 2)
        .expect("touristtrap_minecart op2 crossing dialogue must be published");
    assert!(
        cart.answers.len() == 1 && cart.answers[0].retry.is_some(),
        "minecart crossing dialogue must carry its chance retry facts"
    );
}
